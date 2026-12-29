use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use boa_engine::context::ContextBuilder;
use boa_engine::gc::{Finalize, Trace};
use boa_engine::job::{Job, JobExecutor};
use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::JsArray;
use boa_engine::property::{Attribute, PropertyKey};
use boa_engine::{
    Context, JsArgs, JsError, JsNativeError, JsObject, JsResult, JsValue, JsVariant,
    NativeFunction, Source, js_string,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::net::{
    FetchOptions, MAX_HEADER_NAME_LEN, MAX_HEADER_VALUE_LEN, MAX_REQUEST_BODY_BYTES,
    MAX_REQUEST_HEADERS, NetClient,
};
use crate::protocol::{
    ActionLocation, SCRIPT_API_VERSION, ScriptActionSpec, ScriptAudioLevels, ScriptCommand,
    ScriptEvent, ScriptManagerUiSnapshot, ScriptManifest, ScriptPermission, ScriptRuntimeInfo,
    ScriptSettingKind, ScriptSettingSpec, ScriptSettingValue, ScriptStateSnapshot, ScriptStatsInfo,
    is_valid_soundcloud_resolve_url, parse_manifest, sanitize_script_id, validate_script_shortcut,
};
use crate::spec::EXAMPLE_SCRIPTS;
use crate::storage::{MAX_SCRIPT_ID_LEN, MAX_STORE_BYTES, ScriptStorage};

pub const MAX_SCRIPT_FILE_BYTES: usize = 512 * 1024;
pub const MAX_LOGS_PER_SCRIPT: usize = 50;
pub const MAX_TIMERS_PER_SCRIPT: usize = 16;
pub const MIN_TIMER_INTERVAL_MS: u64 = 100;
pub const MAX_CMDS_PER_SEC: usize = 60;

const MAX_TIMER_DELAY_MS: u64 = i32::MAX as u64;
const MAX_PENDING_COMMANDS: usize = 1024;
const MAX_ACTIONS_PER_SCRIPT: usize = 32;
const MAX_SETTINGS_PER_SCRIPT: usize = 64;
const MAX_SELECT_OPTIONS: usize = 128;
const MAX_QUEUE_ORDER_LEN: usize = 10_000;
const MAX_ADD_TRACKS_LEN: usize = 500;
const MAX_CLIPBOARD_BYTES: usize = 16 * 1024;
const MAX_PENDING_SEARCH_CALLBACKS: usize = 64;
const MAX_LISTENERS_PER_EVENT: usize = 64;
const MAX_STORAGE_JSON_DEPTH: usize = 64;
const MAX_STORAGE_ARRAY_LEN: u64 = 10_000;
const MAX_STORAGE_OBJECT_KEYS: usize = 10_000;
const MAX_STORAGE_TOTAL_NODES: usize = 20_000;
const MAX_JOBS_PER_TURN: usize = 1_000;
const MAX_QUEUED_JOBS: usize = 2_000;
const MAX_LOG_LINE_CHARS: usize = 512;
const MAX_SETTING_TEXT_CHARS: usize = 1_024;
const MAX_SELECT_OPTION_CHARS: usize = 128;
const MAX_VM_INBOX_EVENTS: usize = 256;
const VM_GC_EXTERNAL_BYTES_THRESHOLD: usize = 4 * 1024 * 1024;
const VM_GC_PERIODIC_INTERVAL: Duration = Duration::from_secs(60);
const VM_TICK_INTERVAL: Duration = Duration::from_millis(50);
const SETTING_STORAGE_PREFIX: &str = "__setting:";

const KNOWN_SCRIPT_EVENTS: &[&str] = &[
    "track_changed",
    "track_ended",
    "playback_state_changed",
    "track_progress",
    "queue_changed",
    "volume_changed",
    "audio_settings_changed",
    "audio_levels",
    "dj_spoke",
    "search_results",
    "track_info",
    "url_resolved",
    "track_enrichment",
    "theme_changed",
    "action_triggered",
    "hotkey_triggered",
    "setting_changed",
];

fn is_known_script_event(name: &str) -> bool {
    KNOWN_SCRIPT_EVENTS.contains(&name)
}

struct BoundedJobExecutor {
    queue: RefCell<VecDeque<Job>>,
    overflowed: Cell<bool>,
}

impl BoundedJobExecutor {
    fn new() -> Self {
        Self {
            queue: RefCell::new(VecDeque::new()),
            overflowed: Cell::new(false),
        }
    }
}

impl JobExecutor for BoundedJobExecutor {
    fn enqueue_job(self: Rc<Self>, job: Job, _context: &mut Context) {
        match job {
            Job::PromiseJob(_) | Job::GenericJob(_) => {
                let mut q = self.queue.borrow_mut();
                if q.len() >= MAX_QUEUED_JOBS {
                    self.overflowed.set(true);
                    return;
                }
                q.push_back(job);
            }
            // Drop FinalizationRegistry cleanup and unmanaged host async/timer jobs.
            _ => {}
        }
    }

    fn run_jobs(self: Rc<Self>, context: &mut Context) -> JsResult<()> {
        if self.overflowed.replace(false) {
            self.queue.borrow_mut().clear();
            context.clear_kept_objects();
            return Err(JsNativeError::error()
                .with_message("microtask job limit exceeded")
                .into());
        }
        let mut ran = 0usize;
        loop {
            let next = self.queue.borrow_mut().pop_front();
            let Some(job) = next else {
                break;
            };
            if ran >= MAX_JOBS_PER_TURN || self.overflowed.get() {
                self.overflowed.set(false);
                self.queue.borrow_mut().clear();
                context.clear_kept_objects();
                return Err(JsNativeError::error()
                    .with_message("microtask job limit exceeded")
                    .into());
            }
            ran += 1;
            let res = match job {
                Job::PromiseJob(p) => p.call(context),
                Job::GenericJob(g) => g.call(context),
                _ => Ok(JsValue::undefined()),
            };
            if let Err(err) = res {
                self.overflowed.set(false);
                self.queue.borrow_mut().clear();
                context.clear_kept_objects();
                return Err(err);
            }
        }
        context.clear_kept_objects();
        Ok(())
    }
}

fn new_sandbox_context() -> JsResult<Context> {
    ContextBuilder::new()
        .job_executor(Rc::new(BoundedJobExecutor::new()))
        .module_loader(Rc::new(boa_engine::module::IdleModuleLoader))
        .build()
}

fn read_script_file_bounded(path: &Path) -> Result<String, String> {
    let file = File::open(path).map_err(|e| format!("Failed to read script: {e}"))?;
    let mut buf = Vec::new();
    file.take(MAX_SCRIPT_FILE_BYTES as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("Failed to read script: {e}"))?;
    if buf.len() > MAX_SCRIPT_FILE_BYTES {
        return Err("Script file exceeds 512 KB limit".to_string());
    }
    String::from_utf8(buf).map_err(|_| "Script file is not valid UTF-8".to_string())
}

fn truncate_chars(raw: &str, max_chars: usize) -> String {
    if raw.chars().count() <= max_chars {
        raw.to_string()
    } else {
        raw.chars().take(max_chars).collect()
    }
}

fn truncate_utf8_bytes(raw: &str, max_bytes: usize) -> String {
    if raw.len() <= max_bytes {
        return raw.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    raw[..end].to_string()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn setting_storage_key(key: &str) -> String {
    format!("{SETTING_STORAGE_PREFIX}{key}")
}

/// Discovers `*.js` scripts directly inside `scripts_dir` (skipping dotfiles, subdirectories,
/// non-UTF-8 files, and files exceeding `MAX_SCRIPT_FILE_BYTES`), returning parsed manifests sorted
/// by display name and ID.
pub fn discover_scripts(scripts_dir: &Path) -> Vec<ScriptManifest> {
    let Ok(entries) = fs::read_dir(scripts_dir) else {
        return Vec::new();
    };

    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let file_name = entry.file_name();
        let Some(name_str) = file_name.to_str() else {
            continue;
        };
        if name_str.starts_with('.') {
            continue;
        }
        let is_js = Path::new(name_str)
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("js"));
        if !is_js {
            continue;
        }
        files.push((name_str.to_string(), entry.path()));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut seen_ids = HashSet::new();
    let mut manifests = Vec::new();
    for (name_str, path) in files {
        let Ok(source) = read_script_file_bounded(&path) else {
            continue;
        };
        let stem = Path::new(&name_str)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("script");
        let mut id = sanitize_script_id(stem);
        if id.len() > MAX_SCRIPT_ID_LEN {
            id.truncate(MAX_SCRIPT_ID_LEN);
            id = id.trim_end_matches(['-', '_']).to_string();
            if id.is_empty() {
                id = "script".to_string();
            }
        }
        if !seen_ids.insert(id.clone()) {
            continue;
        }
        manifests.push(parse_manifest(&id, &source, path));
    }

    manifests.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    manifests
}

/// Installs bundled example scripts into `scripts_dir` without overwriting existing files.
/// Returns the number of newly created files.
pub fn install_example_scripts(scripts_dir: &Path) -> Result<usize, String> {
    fs::create_dir_all(scripts_dir)
        .map_err(|e| format!("Failed to create scripts directory: {e}"))?;

    let mut written = 0usize;
    for (file_name, body) in EXAMPLE_SCRIPTS {
        let path = scripts_dir.join(file_name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                file.write_all(body.as_bytes())
                    .map_err(|e| format!("Failed to write example script '{file_name}': {e}"))?;
                written += 1;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => {
                return Err(format!("Failed to create example script '{file_name}': {e}"));
            }
        }
    }
    Ok(written)
}

#[derive(Default)]
struct SharedBridge {
    latest_snapshot: ScriptStateSnapshot,
    command_queue: VecDeque<(String, ScriptCommand)>,
    ui_snapshot: ScriptManagerUiSnapshot,
}

enum VmMsg {
    SyncConfig {
        enabled_scripts: HashMap<String, String>,
        force_reload: bool,
        cancel_rx: watch::Receiver<bool>,
    },
    SetRtHandle(tokio::runtime::Handle),
    Event(ScriptEvent),
    TriggerAction {
        script_id: String,
        action_id: String,
        track_id: Option<u64>,
    },
    UpdateSetting {
        script_id: String,
        key: String,
        value: ScriptSettingValue,
    },
    Shutdown,
}

#[derive(Default)]
struct VmInbox {
    control: VecDeque<VmMsg>,
    events: VecDeque<ScriptEvent>,
    latest_progress: Option<ScriptEvent>,
    latest_audio_levels: Option<ScriptEvent>,
    shutdown: bool,
}

#[derive(Clone)]
struct VmMailbox(Arc<(Mutex<VmInbox>, Condvar)>);

impl VmMailbox {
    fn new() -> Self {
        Self(Arc::new((Mutex::new(VmInbox::default()), Condvar::new())))
    }

    fn send(&self, msg: VmMsg) {
        let (lock, cv) = &*self.0;
        let mut inbox = lock.lock().unwrap_or_else(|e| e.into_inner());
        match msg {
            VmMsg::Shutdown => {
                inbox.shutdown = true;
                inbox.events.clear();
                inbox.latest_progress = None;
                inbox.latest_audio_levels = None;
            }
            VmMsg::Event(ev @ ScriptEvent::TrackProgress { .. }) => {
                inbox.latest_progress = Some(ev);
            }
            VmMsg::Event(ev @ ScriptEvent::AudioLevels { .. }) => {
                inbox.latest_audio_levels = Some(ev);
            }
            VmMsg::Event(ev) => {
                if inbox.events.len() >= MAX_VM_INBOX_EVENTS {
                    inbox.events.pop_front();
                }
                inbox.events.push_back(ev);
            }
            ctrl => inbox.control.push_back(ctrl),
        }
        cv.notify_one();
    }

    fn recv_timeout(&self, timeout: Duration) -> Option<VmMsg> {
        let (lock, cv) = &*self.0;
        let mut inbox = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(msg) = Self::pop_next(&mut inbox) {
            return Some(msg);
        }
        let (mut inbox, _) = cv
            .wait_timeout(inbox, timeout)
            .unwrap_or_else(|e| e.into_inner());
        Self::pop_next(&mut inbox)
    }

    fn pop_next(inbox: &mut VmInbox) -> Option<VmMsg> {
        if inbox.shutdown {
            inbox.shutdown = false;
            return Some(VmMsg::Shutdown);
        }
        if let Some(ctrl) = inbox.control.pop_front() {
            return Some(ctrl);
        }
        if let Some(ev) = inbox.events.pop_front() {
            return Some(VmMsg::Event(ev));
        }
        if let Some(ev) = inbox.latest_progress.take() {
            return Some(VmMsg::Event(ev));
        }
        inbox.latest_audio_levels.take().map(VmMsg::Event)
    }
}

struct WorkerHandle {
    tx: VmMailbox,
    cancel_tx: watch::Sender<bool>,
    join: Option<JoinHandle<()>>,
}

/// Host handle for managing the lazily spawned `sc-scripts-vm` background runtime thread.
///
/// Spawns zero OS threads and zero `boa_engine::Context` instances while `scripts_enabled == false`.
pub struct ScriptManagerHandle {
    scripts_dir: PathBuf,
    rt_handle: Option<tokio::runtime::Handle>,
    shared: Arc<Mutex<SharedBridge>>,
    worker: Option<WorkerHandle>,
}

impl ScriptManagerHandle {
    pub fn new(scripts_dir: PathBuf, rt_handle: Option<tokio::runtime::Handle>) -> Self {
        Self {
            scripts_dir,
            rt_handle,
            shared: Arc::new(Mutex::new(SharedBridge::default())),
            worker: None,
        }
    }

    pub fn set_rt_handle(&mut self, rt_handle: tokio::runtime::Handle) {
        self.rt_handle = Some(rt_handle.clone());
        if let Some(worker) = &self.worker {
            worker.tx.send(VmMsg::SetRtHandle(rt_handle));
        }
    }

    pub fn scripts_dir(&self) -> &Path {
        &self.scripts_dir
    }

    pub fn sync_config(
        &mut self,
        scripts_enabled: bool,
        enabled_scripts: &HashMap<String, String>,
    ) {
        self.sync_inner(scripts_enabled, enabled_scripts, false);
    }

    pub fn force_reload(
        &mut self,
        scripts_enabled: bool,
        enabled_scripts: &HashMap<String, String>,
    ) {
        self.sync_inner(scripts_enabled, enabled_scripts, true);
    }

    fn sync_inner(
        &mut self,
        scripts_enabled: bool,
        enabled_scripts: &HashMap<String, String>,
        force_reload: bool,
    ) {
        if !scripts_enabled {
            self.shutdown();
            let discovered = discover_scripts(&self.scripts_dir);
            let scripts = discovered
                .into_iter()
                .map(|manifest| {
                    let needs_reapproval = enabled_scripts
                        .get(&manifest.id)
                        .is_some_and(|fp| fp != &manifest.permissions_fingerprint);
                    ScriptRuntimeInfo {
                        manifest,
                        enabled: false,
                        needs_reapproval,
                        running: false,
                        error: None,
                        logs: Vec::new(),
                        actions: Vec::new(),
                        settings: Vec::new(),
                        status_badge: None,
                    }
                })
                .collect();
            let mut bridge = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            bridge.command_queue.clear();
            bridge.ui_snapshot = ScriptManagerUiSnapshot {
                scripts,
                actions: Vec::new(),
                status_badge: None,
            };
            return;
        }

        if self.worker.is_none() {
            let mailbox = VmMailbox::new();
            let rx = mailbox.clone();
            let (cancel_tx, cancel_rx) = watch::channel(false);
            let scripts_dir = self.scripts_dir.clone();
            let rt_handle = self.rt_handle.clone();
            let shared = Arc::clone(&self.shared);
            let join = thread::Builder::new()
                .name("sc-scripts-vm".to_string())
                .spawn(move || run_vm_thread(scripts_dir, rt_handle, shared, rx))
                .ok();
            if let Some(join) = join {
                self.worker = Some(WorkerHandle {
                    tx: mailbox,
                    cancel_tx,
                    join: Some(join),
                });
                if let Some(worker) = &self.worker {
                    worker.tx.send(VmMsg::SyncConfig {
                        enabled_scripts: enabled_scripts.clone(),
                        force_reload,
                        cancel_rx,
                    });
                }
            }
            return;
        }

        if let Some(worker) = &mut self.worker {
            // Cancel any in-flight sc.net.fetch from the previous generation and issue a fresh token.
            let _ = worker.cancel_tx.send(true);
            let (next_cancel_tx, next_cancel_rx) = watch::channel(false);
            worker.cancel_tx = next_cancel_tx;
            worker.tx.send(VmMsg::SyncConfig {
                enabled_scripts: enabled_scripts.clone(),
                force_reload,
                cancel_rx: next_cancel_rx,
            });
        }
    }

    pub fn push_snapshot(&self, snapshot: ScriptStateSnapshot) {
        let mut bridge = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        bridge.latest_snapshot = snapshot;
    }

    pub fn update_audio_levels(&self, levels: ScriptAudioLevels) {
        let mut bridge = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        bridge.latest_snapshot.audio_levels = levels;
    }

    pub fn emit_event(&self, event: ScriptEvent) {
        if let Some(worker) = &self.worker {
            worker.tx.send(VmMsg::Event(event));
        }
    }

    pub fn drain_commands(&self) -> Vec<(String, ScriptCommand)> {
        let mut bridge = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        bridge.command_queue.drain(..).collect()
    }

    pub fn ui_snapshot(&self) -> ScriptManagerUiSnapshot {
        self.shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ui_snapshot
            .clone()
    }

    pub fn trigger_action(&self, script_id: String, action_id: String, track_id: Option<u64>) {
        if let Some(worker) = &self.worker {
            worker.tx.send(VmMsg::TriggerAction {
                script_id,
                action_id,
                track_id,
            });
        }
    }

    pub fn update_setting(&self, script_id: String, key: String, value: ScriptSettingValue) {
        if let Some(worker) = &self.worker {
            worker.tx.send(VmMsg::UpdateSetting {
                script_id,
                key,
                value,
            });
        }
    }

    pub fn shutdown(&mut self) {
        if let Some(mut worker) = self.worker.take() {
            let _ = worker.cancel_tx.send(true);
            worker.tx.send(VmMsg::Shutdown);
            if let Some(join) = worker.join.take() {
                let _ = join.join();
            }
        }
    }
}

impl Drop for ScriptManagerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[derive(Clone, Copy)]
struct TimerMeta {
    next_fire: Instant,
    interval: Option<Duration>,
}

struct ScriptHostState {
    manifest: ScriptManifest,
    permissions: HashSet<ScriptPermission>,
    shared: Arc<Mutex<SharedBridge>>,
    storage: Rc<RefCell<ScriptStorage>>,
    net: Rc<NetClient>,
    rt_handle: Rc<RefCell<Option<tokio::runtime::Handle>>>,
    cancel_rx: watch::Receiver<bool>,
    logs: VecDeque<String>,
    actions: Vec<ScriptActionSpec>,
    settings: Vec<ScriptSettingSpec>,
    status_badge: Option<String>,
    error: Option<String>,
    cmd_window: VecDeque<Instant>,
    timers: BTreeMap<u64, TimerMeta>,
    next_timer_id: u64,
    next_search_id: u64,
    pending_search_ids: VecDeque<String>,
    ui_dirty: bool,
    external_bytes_allocated: Rc<Cell<usize>>,
}

impl ScriptHostState {
    fn has_permission(&self, perm: ScriptPermission) -> bool {
        self.permissions.contains(&perm)
    }

    fn push_log(&mut self, prefix: &str, message: &str) {
        let line = truncate_chars(&format!("{prefix}{message}"), MAX_LOG_LINE_CHARS);
        if self.logs.len() >= MAX_LOGS_PER_SCRIPT {
            self.logs.pop_front();
        }
        self.logs.push_back(line);
        self.ui_dirty = true;
    }

    fn push_error(&mut self, message: impl Into<String>) {
        let msg = truncate_chars(&message.into(), MAX_LOG_LINE_CHARS);
        self.push_log("[ERROR] ", &msg);
        self.error = Some(msg);
        self.ui_dirty = true;
    }

    fn require_permission(&mut self, perm: ScriptPermission, api: &str) -> JsResult<()> {
        if self.has_permission(perm) {
            return Ok(());
        }
        let msg = format!("Missing permission '{}' for {api}", perm.as_key());
        self.push_log("[DENY] ", &msg);
        Err(JsNativeError::error().with_message(msg).into())
    }

    fn enqueue_command(&mut self, cmd: ScriptCommand) -> JsResult<()> {
        let perm = cmd.required_permission();
        self.require_permission(perm, "command")?;

        let now = Instant::now();
        while self
            .cmd_window
            .front()
            .is_some_and(|ts| now.saturating_duration_since(*ts) >= Duration::from_secs(1))
        {
            self.cmd_window.pop_front();
        }
        if self.cmd_window.len() >= MAX_CMDS_PER_SEC {
            let msg = format!("Command rate limit exceeded (max {MAX_CMDS_PER_SEC}/sec)");
            self.push_log("[RATE] ", &msg);
            return Err(JsNativeError::error().with_message(msg).into());
        }
        self.cmd_window.push_back(now);

        let mut bridge = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        if bridge.command_queue.len() >= MAX_PENDING_COMMANDS {
            bridge.command_queue.pop_front();
        }
        bridge.command_queue.push_back((self.manifest.id.clone(), cmd));
        Ok(())
    }

    fn snapshot_copy(&self) -> ScriptStateSnapshot {
        self.shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .latest_snapshot
            .clone()
    }

    fn read_snapshot<R>(&self, f: impl FnOnce(&ScriptStateSnapshot) -> R) -> R {
        let bridge = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        f(&bridge.latest_snapshot)
    }

    fn audio_levels_copy(&self) -> ScriptAudioLevels {
        self.read_snapshot(|s| s.audio_levels.clone())
    }
}

#[derive(Clone)]
struct HostHandle(Rc<RefCell<ScriptHostState>>);

impl Finalize for HostHandle {}

// SAFETY: ScriptHostState holds only pure Rust data with zero GC-managed boa_gc objects.
unsafe impl Trace for HostHandle {
    boa_engine::gc::custom_trace!(this, _mark, {
        let _ = this;
    });
}

#[derive(Clone)]
struct CallbackRegistry {
    host: HostHandle,
    handlers: JsObject,
    timers: JsObject,
    search_callbacks: JsObject,
}

impl Finalize for CallbackRegistry {}

// SAFETY: Every field is traced directly; HostHandle contains zero GC-managed boa_gc objects.
unsafe impl Trace for CallbackRegistry {
    boa_engine::gc::custom_trace!(this, mark, {
        mark(&this.handlers);
        mark(&this.timers);
        mark(&this.search_callbacks);
    });
}

struct ActiveScript {
    context: Context,
    host: HostHandle,
    handlers_obj: JsObject,
    timers_obj: JsObject,
    search_callbacks_obj: JsObject,
    source_hash: String,
    init_succeeded: bool,
}

impl ActiveScript {
    fn runtime_info(&self, enabled: bool, needs_reapproval: bool) -> ScriptRuntimeInfo {
        let h = self.host.0.borrow();
        ScriptRuntimeInfo {
            manifest: h.manifest.clone(),
            enabled,
            needs_reapproval,
            running: self.init_succeeded,
            error: h.error.clone(),
            logs: h.logs.iter().cloned().collect(),
            actions: h.actions.clone(),
            settings: h.settings.clone(),
            status_badge: h.status_badge.clone(),
        }
    }

    fn dispatch_event(&mut self, event: &ScriptEvent) {
        if !self.init_succeeded {
            return;
        }
        let event_name = event.event_name();
        let required_perm = match event {
            ScriptEvent::TrackChanged { .. }
            | ScriptEvent::TrackEnded { .. }
            | ScriptEvent::PlaybackStateChanged { .. }
            | ScriptEvent::TrackProgress { .. }
            | ScriptEvent::VolumeChanged { .. }
            | ScriptEvent::AudioSettingsChanged { .. }
            | ScriptEvent::AudioLevels { .. }
            | ScriptEvent::DjSpoke { .. }
            | ScriptEvent::ThemeChanged { .. } => ScriptPermission::PlaybackRead,
            ScriptEvent::QueueChanged { .. } => ScriptPermission::QueueRead,
            ScriptEvent::SearchResults { .. }
            | ScriptEvent::TrackInfo { .. }
            | ScriptEvent::UrlResolved { .. } => ScriptPermission::LibraryRead,
            ScriptEvent::TrackEnrichment { .. } => ScriptPermission::NetFetch,
            ScriptEvent::ActionTriggered { .. }
            | ScriptEvent::HotkeyTriggered { .. }
            | ScriptEvent::SettingChanged { .. } => ScriptPermission::UiActions,
        };
        if !self.host.0.borrow().has_permission(required_perm) {
            return;
        }
        if matches!(event, ScriptEvent::TrackEnrichment { .. })
            && !self
                .host
                .0
                .borrow()
                .has_permission(ScriptPermission::LibraryRead)
        {
            return;
        }

        let search_callback = match event {
            ScriptEvent::SearchResults { request_id, .. }
            | ScriptEvent::TrackInfo { request_id, .. }
            | ScriptEvent::UrlResolved { request_id, .. }
            | ScriptEvent::TrackEnrichment { request_id, .. } => {
                self.take_search_callback(request_id)
            }
            _ => None,
        };
        let handlers = self.collect_handlers_and_prune_once(event_name);
        if search_callback.is_none() && handlers.is_empty() {
            return;
        }

        let payload_json = match serde_json::to_value(event) {
            Ok(Value::Object(mut map)) => map.remove("data").unwrap_or(Value::Null),
            Ok(other) => other,
            Err(e) => {
                self.host
                    .0
                    .borrow_mut()
                    .push_error(format!("Failed to serialize event '{event_name}': {e}"));
                return;
            }
        };

        let payload = match JsValue::from_json(&payload_json, &mut self.context) {
            Ok(v) => v,
            Err(e) => {
                self.host
                    .0
                    .borrow_mut()
                    .push_error(format!("Failed to build event payload '{event_name}': {e}"));
                return;
            }
        };

        if let Some(cb) = search_callback
            && let Err(err) = cb.call(&JsValue::undefined(), &[payload.clone()], &mut self.context)
        {
            self.record_js_error("search callback", &err);
        }

        for handler in handlers {
            if let Err(err) = handler.call(&JsValue::undefined(), &[payload.clone()], &mut self.context)
            {
                self.record_js_error(&format!("event '{event_name}'"), &err);
            }
        }
        self.flush_jobs();
    }

    fn take_search_callback(&mut self, request_id: &str) -> Option<JsObject> {
        let key = js_string!(request_id);
        let cb = self
            .search_callbacks_obj
            .get(key.clone(), &mut self.context)
            .ok()
            .and_then(|v| v.as_object())
            .filter(JsObject::is_callable);
        if cb.is_some() {
            let _ = self
                .search_callbacks_obj
                .delete_property_or_throw(key, &mut self.context);
            self.host
                .0
                .borrow_mut()
                .pending_search_ids
                .retain(|id| id != request_id);
        }
        cb
    }

    fn collect_handlers_and_prune_once(&mut self, event_name: &str) -> Vec<JsObject> {
        let key = js_string!(event_name);
        let Ok(val) = self.handlers_obj.get(key.clone(), &mut self.context) else {
            return Vec::new();
        };
        let Some(list) = val.as_object() else {
            return Vec::new();
        };
        let len = read_listener_list_len(&list, &mut self.context);
        let mut out = Vec::with_capacity(len);
        let mut remaining = Vec::with_capacity(len);
        let mut pruned_any = false;

        for i in 0..len {
            let Ok(item) = list.get(i as u32, &mut self.context) else {
                continue;
            };
            let Some(entry) = item.as_object() else {
                continue;
            };
            let Ok(fn_val) = entry.get(js_string!("fn"), &mut self.context) else {
                continue;
            };
            let Some(func) = fn_val.as_object() else {
                continue;
            };
            if !func.is_callable() {
                continue;
            }
            let is_once = entry
                .get(js_string!("once"), &mut self.context)
                .map(|v| v.to_boolean())
                .unwrap_or(false);
            out.push(func.clone());
            if is_once {
                pruned_any = true;
            } else {
                remaining.push(entry.clone());
            }
        }

        if pruned_any {
            if remaining.is_empty() {
                let _ = self.handlers_obj.delete_property_or_throw(key, &mut self.context);
            } else if let Ok(next_list) = new_listener_list(&mut self.context) {
                let next_len = remaining.len().min(MAX_LISTENERS_PER_EVENT);
                for (idx, entry) in remaining.into_iter().take(next_len).enumerate() {
                    let _ = next_list.create_data_property_or_throw(
                        idx as u32,
                        entry,
                        &mut self.context,
                    );
                }
                let _ = next_list.create_data_property_or_throw(
                    js_string!("len"),
                    JsValue::from(next_len as u32),
                    &mut self.context,
                );
                let _ = self.handlers_obj.create_data_property_or_throw(
                    key,
                    next_list,
                    &mut self.context,
                );
            }
        }
        out
    }

    fn fire_due_timers(&mut self, now: Instant) -> bool {
        if !self.init_succeeded {
            return false;
        }
        let due: Vec<(u64, Option<Duration>)> = {
            let mut host = self.host.0.borrow_mut();
            let mut due_list = Vec::new();
            let ids: Vec<u64> = host.timers.keys().copied().collect();
            for id in ids {
                if let Some(meta) = host.timers.get(&id).copied()
                    && now >= meta.next_fire
                {
                    if let Some(interval) = meta.interval {
                        host.timers.insert(
                            id,
                            TimerMeta {
                                next_fire: now + interval,
                                interval: Some(interval),
                            },
                        );
                    } else {
                        host.timers.remove(&id);
                    }
                    due_list.push((id, meta.interval));
                }
            }
            due_list
        };

        if due.is_empty() {
            return false;
        }

        for (id, interval) in due {
            let key = js_string!(id.to_string());
            let callback = self
                .timers_obj
                .get(key.clone(), &mut self.context)
                .ok()
                .and_then(|v| v.as_object())
                .filter(JsObject::is_callable);
            if interval.is_none() {
                let _ = self.timers_obj.delete_property_or_throw(key, &mut self.context);
            }
            if let Some(cb) = callback
                && let Err(err) = cb.call(&JsValue::undefined(), &[], &mut self.context)
            {
                self.record_js_error(&format!("timer #{id}"), &err);
            }
        }
        self.flush_jobs();
        true
    }

    fn flush_jobs(&mut self) {
        if let Err(err) = self.context.run_jobs() {
            self.record_js_error("microtask", &err);
        }
        self.context.clear_kept_objects();
    }

    fn record_js_error(&mut self, phase: &str, err: &JsError) {
        let msg = err
            .try_native(&mut self.context)
            .map(|native| format!("{phase}: {}", native.message()))
            .unwrap_or_else(|_| format!("{phase}: {err}"));
        self.host.0.borrow_mut().push_error(msg);
    }
}

struct ScriptRecord {
    manifest: ScriptManifest,
    enabled: bool,
    needs_reapproval: bool,
    active: Option<ActiveScript>,
}

fn run_vm_thread(
    scripts_dir: PathBuf,
    rt_handle: Option<tokio::runtime::Handle>,
    shared: Arc<Mutex<SharedBridge>>,
    rx: VmMailbox,
) {
    let storage = Rc::new(RefCell::new(ScriptStorage::new(&scripts_dir)));
    let net = Rc::new(NetClient::new());
    let rt_cell = Rc::new(RefCell::new(rt_handle));
    let external_bytes = Rc::new(Cell::new(0usize));

    let mut records: BTreeMap<String, ScriptRecord> = BTreeMap::new();
    let mut next_timer_tick = Instant::now() + VM_TICK_INTERVAL;
    let mut next_gc_tick = Instant::now() + VM_GC_PERIODIC_INTERVAL;

    loop {
        let wait = next_timer_tick.saturating_duration_since(Instant::now());
        match rx.recv_timeout(wait) {
            Some(VmMsg::Shutdown) => break,
            Some(VmMsg::SetRtHandle(handle)) => {
                *rt_cell.borrow_mut() = Some(handle);
            }
            Some(VmMsg::SyncConfig {
                enabled_scripts,
                force_reload,
                cancel_rx,
            }) => {
                let unloaded = sync_scripts(
                    &scripts_dir,
                    &enabled_scripts,
                    force_reload,
                    &mut records,
                    &shared,
                    &storage,
                    &net,
                    &rt_cell,
                    &cancel_rx,
                    &external_bytes,
                );
                if unloaded {
                    boa_engine::gc::force_collect();
                    external_bytes.set(0);
                    next_gc_tick = Instant::now() + VM_GC_PERIODIC_INTERVAL;
                }
                flush_ui_snapshot(&shared, &records);
            }
            Some(VmMsg::Event(event)) => {
                match &event {
                    ScriptEvent::ActionTriggered { script_id, .. }
                    | ScriptEvent::HotkeyTriggered { script_id, .. }
                    | ScriptEvent::SettingChanged { script_id, .. } => {
                        if let Some(rec) = records.get_mut(script_id)
                            && let Some(active) = rec.active.as_mut()
                        {
                            active.dispatch_event(&event);
                        }
                    }
                    _ => {
                        for rec in records.values_mut() {
                            if let Some(active) = rec.active.as_mut() {
                                active.dispatch_event(&event);
                            }
                        }
                    }
                }
                if take_any_ui_dirty(&records) {
                    flush_ui_snapshot(&shared, &records);
                }
            }
            Some(VmMsg::TriggerAction {
                script_id,
                action_id,
                track_id,
            }) => {
                let event = ScriptEvent::ActionTriggered {
                    script_id: script_id.clone(),
                    action_id,
                    track_id,
                };
                if let Some(rec) = records.get_mut(&script_id)
                    && let Some(active) = rec.active.as_mut()
                {
                    active.dispatch_event(&event);
                }
                if take_any_ui_dirty(&records) {
                    flush_ui_snapshot(&shared, &records);
                }
            }
            Some(VmMsg::UpdateSetting {
                script_id,
                key,
                value,
            }) => {
                if let Some(rec) = records.get_mut(&script_id)
                    && let Some(active) = rec.active.as_mut()
                {
                    let updated = {
                        let mut host = active.host.0.borrow_mut();
                        let next_val = if let Some(spec) =
                            host.settings.iter_mut().find(|s| s.key == key)
                        {
                            if !setting_value_matches_kind(&spec.kind, &value) {
                                let msg = format!("Setting '{key}' received mismatched value type");
                                host.push_log("[SETTINGS] ", &msg);
                                None
                            } else {
                                let v = coerce_setting_value(&spec.kind, value);
                                spec.value = v.clone();
                                host.ui_dirty = true;
                                Some(v)
                            }
                        } else {
                            let msg = format!("Ignored update for unregistered setting '{key}'");
                            host.push_log("[SETTINGS] ", &msg);
                            None
                        };
                        if let Some(v) = &next_val
                            && !matches!(v, ScriptSettingValue::Trigger)
                            && let Ok(json_val) = serde_json::to_value(v)
                        {
                            let res = host.storage.borrow_mut().set(
                                &script_id,
                                &setting_storage_key(&key),
                                json_val,
                            );
                            if let Err(err) = res {
                                host.push_log("[STORAGE] ", &err);
                            }
                        }
                        next_val
                    };
                    if let Some(coerced) = updated {
                        let event = ScriptEvent::SettingChanged {
                            script_id: script_id.clone(),
                            key,
                            value: coerced,
                        };
                        active.dispatch_event(&event);
                    }
                }
                if take_any_ui_dirty(&records) {
                    flush_ui_snapshot(&shared, &records);
                }
            }
            None => {}
        }

        let now = Instant::now();
        if now >= next_timer_tick {
            let mut any_changed = false;
            for rec in records.values_mut() {
                if let Some(active) = rec.active.as_mut()
                    && active.fire_due_timers(now)
                {
                    any_changed = true;
                }
            }
            if any_changed || take_any_ui_dirty(&records) {
                flush_ui_snapshot(&shared, &records);
            }
            next_timer_tick = now + VM_TICK_INTERVAL;
        }
        if !records.is_empty()
            && (external_bytes.get() >= VM_GC_EXTERNAL_BYTES_THRESHOLD || now >= next_gc_tick)
        {
            boa_engine::gc::force_collect();
            external_bytes.set(0);
            next_gc_tick = now + VM_GC_PERIODIC_INTERVAL;
        }
    }

    records.clear();
    boa_engine::gc::force_collect();
}

fn take_any_ui_dirty(records: &BTreeMap<String, ScriptRecord>) -> bool {
    let mut dirty = false;
    for rec in records.values() {
        if let Some(active) = &rec.active {
            let mut h = active.host.0.borrow_mut();
            if h.ui_dirty {
                h.ui_dirty = false;
                dirty = true;
            }
        }
    }
    dirty
}

#[allow(clippy::too_many_arguments)]
fn sync_scripts(
    scripts_dir: &Path,
    enabled_scripts: &HashMap<String, String>,
    force_reload: bool,
    records: &mut BTreeMap<String, ScriptRecord>,
    shared: &Arc<Mutex<SharedBridge>>,
    storage: &Rc<RefCell<ScriptStorage>>,
    net: &Rc<NetClient>,
    rt_handle: &Rc<RefCell<Option<tokio::runtime::Handle>>>,
    cancel_rx: &watch::Receiver<bool>,
    external_bytes: &Rc<Cell<usize>>,
) -> bool {
    let discovered = discover_scripts(scripts_dir);
    let mut unloaded_any = false;

    // Pre-drop disabled/replaced ActiveScript contexts BEFORE building replacements to avoid 2× GC peak.
    let mut pending_sources: Vec<(ScriptManifest, bool, bool, Option<(String, String)>)> =
        Vec::with_capacity(discovered.len());
    let mut keep_ids: HashSet<String> = HashSet::new();

    for manifest in discovered {
        let approved_fp = enabled_scripts.get(&manifest.id);
        let (enabled, needs_reapproval) = match approved_fp {
            Some(fp) if fp == &manifest.permissions_fingerprint => (true, false),
            Some(_) => (false, true),
            None => (false, false),
        };
        if !enabled {
            if records.remove(&manifest.id).is_some() {
                unloaded_any = true;
            }
            pending_sources.push((manifest, false, needs_reapproval, None));
            continue;
        }
        let source_opt = read_script_file_bounded(&manifest.file_path).ok();
        let source_hash = source_opt.as_deref().map(|s| sha256_hex(s.as_bytes()));
        let reusable = !force_reload
            && source_hash.as_deref().is_some_and(|h| {
                records.get(&manifest.id).is_some_and(|existing| {
                    existing.enabled
                        && existing.manifest.permissions_fingerprint
                            == manifest.permissions_fingerprint
                        && existing.active.as_ref().is_some_and(|a| a.source_hash == h)
                })
            });
        if reusable {
            keep_ids.insert(manifest.id.clone());
            pending_sources.push((manifest, true, false, None));
        } else {
            if records.remove(&manifest.id).is_some() {
                unloaded_any = true;
            }
            pending_sources.push((
                manifest,
                true,
                false,
                source_opt.zip(source_hash),
            ));
        }
    }
    let old_keys: Vec<String> = records.keys().cloned().collect();
    for k in old_keys {
        if !keep_ids.contains(&k) {
            records.remove(&k);
            unloaded_any = true;
        }
    }
    if unloaded_any {
        boa_engine::gc::force_collect();
    }

    let mut next_records: BTreeMap<String, ScriptRecord> = BTreeMap::new();
    for (manifest, enabled, needs_reapproval, source_pair) in pending_sources {
        if !enabled {
            next_records.insert(
                manifest.id.clone(),
                ScriptRecord {
                    manifest,
                    enabled: false,
                    needs_reapproval,
                    active: None,
                },
            );
            continue;
        }
        if keep_ids.contains(&manifest.id)
            && let Some(existing) = records.remove(&manifest.id)
        {
            if let Some(active) = &existing.active {
                active.host.0.borrow_mut().cancel_rx = cancel_rx.clone();
            }
            next_records.insert(manifest.id.clone(), existing);
            continue;
        }
        let (source, source_hash) = match source_pair {
            Some(pair) => pair,
            None => {
                let err_msg = match read_script_file_bounded(&manifest.file_path) {
                    Ok(_) => "Failed to read script source".to_string(),
                    Err(e) => e,
                };
                let failed = build_failed_script(
                    manifest.clone(),
                    shared,
                    storage,
                    net,
                    rt_handle,
                    cancel_rx,
                    external_bytes,
                    &err_msg,
                );
                next_records.insert(
                    manifest.id.clone(),
                    ScriptRecord {
                        manifest,
                        enabled: true,
                        needs_reapproval: false,
                        active: Some(failed),
                    },
                );
                continue;
            }
        };
        let active = load_active_script(
            manifest.clone(),
            &source,
            source_hash,
            shared,
            storage,
            net,
            rt_handle,
            cancel_rx,
            external_bytes,
        );
        next_records.insert(
            manifest.id.clone(),
            ScriptRecord {
                manifest,
                enabled: true,
                needs_reapproval: false,
                active: Some(active),
            },
        );
    }

    *records = next_records;
    let active_ids: HashSet<&str> = records
        .iter()
        .filter(|(_, r)| r.enabled)
        .map(|(k, _)| k.as_str())
        .collect();
    storage.borrow_mut().retain_scripts(&active_ids);
    net.prune_inactive(&active_ids);
    unloaded_any
}

fn flush_ui_snapshot(shared: &Arc<Mutex<SharedBridge>>, records: &BTreeMap<String, ScriptRecord>) {
    let mut scripts: Vec<ScriptRuntimeInfo> = Vec::with_capacity(records.len());
    let mut actions: Vec<ScriptActionSpec> = Vec::new();
    let mut status_badge: Option<String> = None;

    for rec in records.values() {
        let info = match &rec.active {
            Some(active) => active.runtime_info(rec.enabled, rec.needs_reapproval),
            None => ScriptRuntimeInfo {
                manifest: rec.manifest.clone(),
                enabled: rec.enabled,
                needs_reapproval: rec.needs_reapproval,
                running: false,
                error: None,
                logs: Vec::new(),
                actions: Vec::new(),
                settings: Vec::new(),
                status_badge: None,
            },
        };
        if info.running {
            actions.extend(info.actions.iter().cloned());
            if status_badge.is_none()
                && let Some(badge) = &info.status_badge
                && !badge.is_empty()
            {
                status_badge = Some(badge.clone());
            }
        }
        scripts.push(info);
    }

    scripts.sort_by(|a, b| {
        a.manifest
            .name
            .to_ascii_lowercase()
            .cmp(&b.manifest.name.to_ascii_lowercase())
            .then_with(|| a.manifest.id.cmp(&b.manifest.id))
    });

    let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
    bridge.ui_snapshot = ScriptManagerUiSnapshot {
        scripts,
        actions,
        status_badge,
    };
}

#[allow(clippy::too_many_arguments)]
fn build_failed_script(
    manifest: ScriptManifest,
    shared: &Arc<Mutex<SharedBridge>>,
    storage: &Rc<RefCell<ScriptStorage>>,
    net: &Rc<NetClient>,
    rt_handle: &Rc<RefCell<Option<tokio::runtime::Handle>>>,
    cancel_rx: &watch::Receiver<bool>,
    external_bytes: &Rc<Cell<usize>>,
    error_message: &str,
) -> ActiveScript {
    let mut context = new_sandbox_context().unwrap_or_default();
    apply_runtime_limits(&mut context);
    let handlers_obj = JsObject::with_null_proto();
    let timers_obj = JsObject::with_null_proto();
    let search_callbacks_obj = JsObject::with_null_proto();
    let permissions = manifest.permissions.iter().copied().collect();
    let host = HostHandle(Rc::new(RefCell::new(ScriptHostState {
        manifest,
        permissions,
        shared: Arc::clone(shared),
        storage: Rc::clone(storage),
        net: Rc::clone(net),
        rt_handle: Rc::clone(rt_handle),
        cancel_rx: cancel_rx.clone(),
        logs: VecDeque::new(),
        actions: Vec::new(),
        settings: Vec::new(),
        status_badge: None,
        error: None,
        cmd_window: VecDeque::new(),
        timers: BTreeMap::new(),
        next_timer_id: 1,
        next_search_id: 1,
        pending_search_ids: VecDeque::new(),
        ui_dirty: true,
        external_bytes_allocated: Rc::clone(external_bytes),
    })));
    host.0.borrow_mut().push_error(error_message);
    ActiveScript {
        context,
        host,
        handlers_obj,
        timers_obj,
        search_callbacks_obj,
        source_hash: String::new(),
        init_succeeded: false,
    }
}

fn apply_runtime_limits(context: &mut Context) {
    let limits = context.runtime_limits_mut();
    limits.set_loop_iteration_limit(200_000);
    limits.set_recursion_limit(128);
    limits.set_stack_size_limit(10_000);
}

#[allow(clippy::too_many_arguments)]
fn load_active_script(
    manifest: ScriptManifest,
    source: &str,
    source_hash: String,
    shared: &Arc<Mutex<SharedBridge>>,
    storage: &Rc<RefCell<ScriptStorage>>,
    net: &Rc<NetClient>,
    rt_handle: &Rc<RefCell<Option<tokio::runtime::Handle>>>,
    cancel_rx: &watch::Receiver<bool>,
    external_bytes: &Rc<Cell<usize>>,
) -> ActiveScript {
    let storage_load_err = storage.borrow_mut().load_script_store(&manifest.id).err();

    let mut context = match new_sandbox_context() {
        Ok(ctx) => ctx,
        Err(err) => {
            return build_failed_script(
                manifest,
                shared,
                storage,
                net,
                rt_handle,
                cancel_rx,
                external_bytes,
                &format!("Failed to initialize JS context: {err}"),
            );
        }
    };
    apply_runtime_limits(&mut context);

    let permissions = manifest.permissions.iter().copied().collect();
    let host = HostHandle(Rc::new(RefCell::new(ScriptHostState {
        manifest,
        permissions,
        shared: Arc::clone(shared),
        storage: Rc::clone(storage),
        net: Rc::clone(net),
        rt_handle: Rc::clone(rt_handle),
        cancel_rx: cancel_rx.clone(),
        logs: VecDeque::new(),
        actions: Vec::new(),
        settings: Vec::new(),
        status_badge: None,
        error: None,
        cmd_window: VecDeque::new(),
        timers: BTreeMap::new(),
        next_timer_id: 1,
        next_search_id: 1,
        pending_search_ids: VecDeque::new(),
        ui_dirty: true,
        external_bytes_allocated: Rc::clone(external_bytes),
    })));
    if let Some(err) = storage_load_err {
        host.0
            .borrow_mut()
            .push_error(format!("Failed to load script storage: {err}"));
    }

    let handlers_obj = JsObject::with_null_proto();
    let timers_obj = JsObject::with_null_proto();
    let search_callbacks_obj = JsObject::with_null_proto();
    let registry = CallbackRegistry {
        host: host.clone(),
        handlers: handlers_obj.clone(),
        timers: timers_obj.clone(),
        search_callbacks: search_callbacks_obj.clone(),
    };

    if let Err(err) = install_script_globals(&mut context, &host, &registry) {
        let mut active = ActiveScript {
            context,
            host,
            handlers_obj,
            timers_obj,
            search_callbacks_obj,
            source_hash,
            init_succeeded: false,
        };
        active.record_js_error("setup", &err);
        return active;
    }

    let mut active = ActiveScript {
        context,
        host,
        handlers_obj,
        timers_obj,
        search_callbacks_obj,
        source_hash,
        init_succeeded: true,
    };

    match active.context.eval(Source::from_bytes(source)) {
        Ok(_) => {
            if let Err(err) = active.context.run_jobs() {
                active.record_js_error("init microtask", &err);
                active.init_succeeded = false;
            }
        }
        Err(err) => {
            active.record_js_error("init", &err);
            active.init_succeeded = false;
        }
    }
    active
}

fn format_js_args(args: &[JsValue], ctx: &mut Context) -> String {
    let mut parts = Vec::with_capacity(args.len());
    for arg in args {
        let s = match arg.to_string(ctx) {
            Ok(js_str) => js_str.to_std_string_escaped(),
            Err(_) => "[unprintable]".to_string(),
        };
        parts.push(s);
    }
    parts.join(" ")
}

fn json_to_js(val: Value, ctx: &mut Context) -> JsResult<JsValue> {
    JsValue::from_json(&val, ctx)
}

struct StorageJsonBudget {
    bytes: usize,
    nodes: usize,
}

impl StorageJsonBudget {
    fn new() -> Self {
        Self { bytes: 0, nodes: 0 }
    }

    fn add_bytes(&mut self, n: usize) -> JsResult<()> {
        let next = self.bytes.checked_add(n).ok_or_else(|| {
            JsNativeError::range()
                .with_message(format!("Storage value exceeds {MAX_STORE_BYTES} byte limit"))
        })?;
        if next > MAX_STORE_BYTES {
            return Err(JsNativeError::range()
                .with_message(format!("Storage value exceeds {MAX_STORE_BYTES} byte limit"))
                .into());
        }
        self.bytes = next;
        Ok(())
    }

    fn add_node(&mut self) -> JsResult<()> {
        let next = self.nodes.checked_add(1).ok_or_else(|| {
            JsNativeError::range().with_message("Storage value has too many entries")
        })?;
        if next > MAX_STORAGE_TOTAL_NODES {
            return Err(JsNativeError::range()
                .with_message(format!(
                    "Storage value exceeds max {MAX_STORAGE_TOTAL_NODES} entries"
                ))
                .into());
        }
        self.nodes = next;
        Ok(())
    }
}

fn add_json_escaped_str_bytes(s: &str, budget: &mut StorageJsonBudget) -> JsResult<()> {
    budget.add_bytes(2)?;
    for ch in s.chars() {
        let len = match ch {
            '"' | '\\' | '\u{08}' | '\u{0c}' | '\n' | '\r' | '\t' => 2,
            c if (c as u32) < 0x20 => 6,
            c => c.len_utf8(),
        };
        budget.add_bytes(len)?;
    }
    Ok(())
}

fn js_to_bounded_json(val: &JsValue, ctx: &mut Context) -> JsResult<Option<Value>> {
    let mut budget = StorageJsonBudget::new();
    let mut seen = Vec::new();
    js_value_to_bounded_json(val, 0, &mut budget, &mut seen, ctx)
}

fn js_value_to_bounded_json(
    val: &JsValue,
    depth: usize,
    budget: &mut StorageJsonBudget,
    seen: &mut Vec<JsObject>,
    ctx: &mut Context,
) -> JsResult<Option<Value>> {
    match val.variant() {
        JsVariant::Undefined | JsVariant::Symbol(_) => Ok(None),
        JsVariant::Null => {
            budget.add_bytes(4)?;
            Ok(Some(Value::Null))
        }
        JsVariant::Boolean(b) => {
            budget.add_bytes(if b { 4 } else { 5 })?;
            Ok(Some(Value::Bool(b)))
        }
        JsVariant::Integer32(i) => {
            let num = serde_json::Number::from(i);
            budget.add_bytes(num.to_string().len())?;
            Ok(Some(Value::Number(num)))
        }
        JsVariant::Float64(f) => {
            if !f.is_finite() {
                budget.add_bytes(4)?;
                return Ok(Some(Value::Null));
            }
            let num = if f == 0.0 {
                serde_json::Number::from(0)
            } else if f.fract() == 0.0
                && (-9_007_199_254_740_991.0..=9_007_199_254_740_991.0).contains(&f)
            {
                serde_json::Number::from(f as i64)
            } else {
                serde_json::Number::from_f64(f).ok_or_else(|| {
                    JsNativeError::typ().with_message("Storage number is not JSON-serializable")
                })?
            };
            budget.add_bytes(num.to_string().len())?;
            Ok(Some(Value::Number(num)))
        }
        JsVariant::BigInt(_) => Err(JsNativeError::typ()
            .with_message("BigInt values are not JSON-serializable")
            .into()),
        JsVariant::String(s) => {
            if s.len() > MAX_STORE_BYTES {
                return Err(JsNativeError::range()
                    .with_message(format!("Storage value exceeds {MAX_STORE_BYTES} byte limit"))
                    .into());
            }
            let text = s.to_std_string_escaped();
            add_json_escaped_str_bytes(&text, budget)?;
            Ok(Some(Value::String(text)))
        }
        JsVariant::Object(obj) => {
            if obj.is_callable() {
                return Ok(None);
            }
            if depth >= MAX_STORAGE_JSON_DEPTH {
                return Err(JsNativeError::range()
                    .with_message(format!(
                        "Storage value exceeds max nesting depth of {MAX_STORAGE_JSON_DEPTH}"
                    ))
                    .into());
            }
            if seen.iter().any(|prev| JsObject::equals(prev, &obj)) {
                return Err(JsNativeError::typ()
                    .with_message("Circular reference in storage value")
                    .into());
            }
            seen.push(obj.clone());
            let result = (|| -> JsResult<Option<Value>> {
                if obj.is_array() {
                    let arr = JsArray::from_object(obj.clone())?;
                    let len = arr.length(ctx)?;
                    if len > MAX_STORAGE_ARRAY_LEN {
                        return Err(JsNativeError::range()
                            .with_message(format!(
                                "Storage array exceeds max length of {MAX_STORAGE_ARRAY_LEN}"
                            ))
                            .into());
                    }
                    budget.add_bytes(2)?;
                    let mut out = Vec::with_capacity((len as usize).min(256));
                    for i in 0..len {
                        budget.add_node()?;
                        if i > 0 {
                            budget.add_bytes(1)?;
                        }
                        if !obj.has_own_property(i, ctx)? {
                            return Err(JsNativeError::typ()
                                .with_message("Sparse arrays are not supported in sc.storage.set")
                                .into());
                        }
                        let elem = obj.get(i, ctx)?;
                        match js_value_to_bounded_json(&elem, depth + 1, budget, seen, ctx)? {
                            Some(v) => out.push(v),
                            None => {
                                budget.add_bytes(4)?;
                                out.push(Value::Null);
                            }
                        }
                    }
                    Ok(Some(Value::Array(out)))
                } else {
                    let keys = obj.own_property_keys(ctx)?;
                    if keys.len() > MAX_STORAGE_OBJECT_KEYS {
                        return Err(JsNativeError::range()
                            .with_message(format!(
                                "Storage object exceeds max {MAX_STORAGE_OBJECT_KEYS} keys"
                            ))
                            .into());
                    }
                    budget.add_bytes(2)?;
                    let mut map = serde_json::Map::new();
                    for key in keys {
                        if matches!(key, PropertyKey::Symbol(_)) {
                            continue;
                        }
                        let desc = {
                            let borrowed = obj.borrow();
                            borrowed.properties().get(&key)
                        };
                        let Some(desc) = desc else {
                            continue;
                        };
                        if desc.enumerable() != Some(true) {
                            continue;
                        }
                        let key_str = match &key {
                            PropertyKey::String(s) => {
                                if s.len() > MAX_STORE_BYTES {
                                    return Err(JsNativeError::range()
                                        .with_message(format!(
                                            "Storage value exceeds {MAX_STORE_BYTES} byte limit"
                                        ))
                                        .into());
                                }
                                s.to_std_string_escaped()
                            }
                            PropertyKey::Index(idx) => idx.get().to_string(),
                            PropertyKey::Symbol(_) => continue,
                        };
                        budget.add_node()?;
                        let saved_bytes = budget.bytes;
                        if !map.is_empty() {
                            budget.add_bytes(1)?;
                        }
                        add_json_escaped_str_bytes(&key_str, budget)?;
                        budget.add_bytes(1)?;
                        let prop_val = match desc.value() {
                            Some(v) => v.clone(),
                            None => obj.get(key, ctx)?,
                        };
                        match js_value_to_bounded_json(&prop_val, depth + 1, budget, seen, ctx)? {
                            Some(v) => {
                                map.insert(key_str, v);
                            }
                            None => {
                                budget.bytes = saved_bytes;
                            }
                        }
                    }
                    Ok(Some(Value::Object(map)))
                }
            })();
            seen.pop();
            result
        }
    }
}

fn struct_to_js<T: serde::Serialize>(val: &T, ctx: &mut Context) -> JsResult<JsValue> {
    let json = serde_json::to_value(val)
        .map_err(|e| JsNativeError::error().with_message(format!("Serialize error: {e}")))?;
    json_to_js(json, ctx)
}

fn required_string(args: &[JsValue], idx: usize, name: &str, ctx: &mut Context) -> JsResult<String> {
    let val = args.get_or_undefined(idx);
    if val.is_null_or_undefined() {
        return Err(JsNativeError::typ()
            .with_message(format!("Argument '{name}' must be a string"))
            .into());
    }
    Ok(val.to_string(ctx)?.to_std_string_escaped())
}

fn optional_string(args: &[JsValue], idx: usize, ctx: &mut Context) -> JsResult<Option<String>> {
    let val = args.get_or_undefined(idx);
    if val.is_null_or_undefined() {
        return Ok(None);
    }
    Ok(Some(val.to_string(ctx)?.to_std_string_escaped()))
}

fn required_f64(args: &[JsValue], idx: usize, name: &str, ctx: &mut Context) -> JsResult<f64> {
    let n = args.get_or_undefined(idx).to_number(ctx)?;
    if !n.is_finite() {
        return Err(JsNativeError::typ()
            .with_message(format!("Argument '{name}' must be a finite number"))
            .into());
    }
    Ok(n)
}

fn required_u64(args: &[JsValue], idx: usize, name: &str, ctx: &mut Context) -> JsResult<u64> {
    let n = required_f64(args, idx, name, ctx)?;
    if n < 0.0 || n > u64::MAX as f64 {
        return Err(JsNativeError::range()
            .with_message(format!("Argument '{name}' is out of range"))
            .into());
    }
    Ok(n as u64)
}

fn required_usize(args: &[JsValue], idx: usize, name: &str, ctx: &mut Context) -> JsResult<usize> {
    let n = required_f64(args, idx, name, ctx)?;
    if n < 0.0 || n > usize::MAX as f64 {
        return Err(JsNativeError::range()
            .with_message(format!("Argument '{name}' is out of range"))
            .into());
    }
    Ok(n as usize)
}

fn parse_u64_array(
    val: &JsValue,
    max_len: usize,
    label: &str,
    ctx: &mut Context,
) -> JsResult<Vec<u64>> {
    let Some(obj) = val.as_object() else {
        return Err(JsNativeError::typ()
            .with_message("Expected an array of numbers")
            .into());
    };
    let arr = JsArray::from_object(obj.clone())?;
    let len = arr.length(ctx)?;
    if len > max_len as u64 {
        return Err(JsNativeError::range()
            .with_message(format!("{label} exceeds max {max_len} items"))
            .into());
    }
    let mut out = Vec::with_capacity(len as usize);
    for i in 0..len {
        let n = arr.get(i, ctx)?.to_number(ctx)?;
        if !n.is_finite() || n < 0.0 {
            return Err(JsNativeError::typ()
                .with_message("Array elements must be non-negative finite numbers")
                .into());
        }
        out.push(n as u64);
    }
    Ok(out)
}

fn parse_eq_bands(val: &JsValue, api: &str, ctx: &mut Context) -> JsResult<[f32; 5]> {
    let Some(obj) = val.as_object() else {
        return Err(JsNativeError::typ()
            .with_message(format!("{api} requires a 5-element number array"))
            .into());
    };
    let arr = JsArray::from_object(obj.clone())?;
    if arr.length(ctx)? != 5 {
        return Err(JsNativeError::range()
            .with_message(format!("{api} requires exactly 5 bands"))
            .into());
    }
    let mut bands_db = [0.0f32; 5];
    for (i, slot) in bands_db.iter_mut().enumerate() {
        let n = arr.get(i as u64, ctx)?.to_number(ctx)?;
        if !n.is_finite() {
            return Err(JsNativeError::typ()
                .with_message("EQ band values must be finite numbers")
                .into());
        }
        *slot = n.clamp(-12.0, 12.0) as f32;
    }
    Ok(bands_db)
}

fn new_listener_list(ctx: &mut Context) -> JsResult<JsObject> {
    let list = JsObject::with_null_proto();
    list.create_data_property_or_throw(js_string!("len"), JsValue::from(0u32), ctx)?;
    Ok(list)
}

fn read_listener_list_len(list: &JsObject, ctx: &mut Context) -> usize {
    let Ok(val) = list.get(js_string!("len"), ctx) else {
        return 0;
    };
    let raw = match val.variant() {
        JsVariant::Integer32(i) if i > 0 => i as usize,
        JsVariant::Float64(f) if f.is_finite() && f > 0.0 => f as usize,
        _ => return 0,
    };
    raw.min(MAX_LISTENERS_PER_EVENT)
}

fn register_event_listener(
    args: &[JsValue],
    registry: &CallbackRegistry,
    ctx: &mut Context,
    once: bool,
) -> JsResult<JsValue> {
    let event_name = required_string(args, 0, "event", ctx)?;
    if !is_known_script_event(&event_name) {
        return Err(JsNativeError::range()
            .with_message(format!("Unknown script event: '{event_name}'"))
            .into());
    }
    let cb_val = args.get_or_undefined(1);
    let Some(cb_obj) = cb_val.as_object() else {
        return Err(JsNativeError::typ()
            .with_message("Event handler must be a function")
            .into());
    };
    if !cb_obj.is_callable() {
        return Err(JsNativeError::typ()
            .with_message("Event handler must be a function")
            .into());
    }
    let key = js_string!(event_name);
    let existing = registry.handlers.get(key.clone(), ctx)?;
    let list = if let Some(obj) = existing.as_object() {
        obj.clone()
    } else {
        let list = new_listener_list(ctx)?;
        registry
            .handlers
            .create_data_property_or_throw(key, list.clone(), ctx)?;
        list
    };
    let len = read_listener_list_len(&list, ctx);
    if len >= MAX_LISTENERS_PER_EVENT {
        return Err(JsNativeError::range()
            .with_message(format!(
                "Event listener limit exceeded (max {MAX_LISTENERS_PER_EVENT} per event)"
            ))
            .into());
    }
    let entry = JsObject::with_null_proto();
    entry.create_data_property_or_throw(js_string!("fn"), cb_obj.clone(), ctx)?;
    entry.create_data_property_or_throw(js_string!("once"), JsValue::from(once), ctx)?;
    list.create_data_property_or_throw(len as u32, entry, ctx)?;
    list.create_data_property_or_throw(js_string!("len"), JsValue::from((len + 1) as u32), ctx)?;
    Ok(JsValue::undefined())
}

fn remove_event_listener(
    args: &[JsValue],
    registry: &CallbackRegistry,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let event_name = required_string(args, 0, "event", ctx)?;
    let cb_val = args.get_or_undefined(1);
    let Some(cb_obj) = cb_val.as_object() else {
        return Err(JsNativeError::typ()
            .with_message("Event handler must be a function")
            .into());
    };
    if !cb_obj.is_callable() {
        return Err(JsNativeError::typ()
            .with_message("Event handler must be a function")
            .into());
    }
    let key = js_string!(event_name);
    let existing = registry.handlers.get(key.clone(), ctx)?;
    let Some(list) = existing.as_object() else {
        return Ok(JsValue::undefined());
    };
    let len = read_listener_list_len(&list, ctx);
    let mut kept = 0usize;
    let next_list = new_listener_list(ctx)?;
    for i in 0..len {
        let item = list.get(i as u32, ctx)?;
        let keep = if let Some(entry) = item.as_object() {
            let fn_val = entry.get(js_string!("fn"), ctx)?;
            !fn_val
                .as_object()
                .is_some_and(|stored| JsObject::equals(&stored, &cb_obj))
        } else {
            false
        };
        if keep && kept < MAX_LISTENERS_PER_EVENT {
            next_list.create_data_property_or_throw(kept as u32, item, ctx)?;
            kept += 1;
        }
    }
    if kept == 0 {
        let _ = registry.handlers.delete_property_or_throw(key, ctx);
    } else {
        next_list.create_data_property_or_throw(js_string!("len"), JsValue::from(kept as u32), ctx)?;
        registry
            .handlers
            .create_data_property_or_throw(key, next_list, ctx)?;
    }
    Ok(JsValue::undefined())
}

fn parse_setting_kind(val: &JsValue, ctx: &mut Context) -> JsResult<ScriptSettingKind> {
    let Some(obj) = val.as_object() else {
        return Err(JsNativeError::typ()
            .with_message("Setting kind must be an object")
            .into());
    };
    let kind_type = obj
        .get(js_string!("type"), ctx)?
        .to_string(ctx)?
        .to_std_string_escaped()
        .to_ascii_lowercase();
    match kind_type.as_str() {
        "toggle" => Ok(ScriptSettingKind::Toggle),
        "text" => Ok(ScriptSettingKind::Text),
        "button" => Ok(ScriptSettingKind::Button),
        "slider" => {
            let min = obj.get(js_string!("min"), ctx)?.to_number(ctx)? as f32;
            let max = obj.get(js_string!("max"), ctx)?.to_number(ctx)? as f32;
            let step = obj.get(js_string!("step"), ctx)?.to_number(ctx)? as f32;
            if !min.is_finite() || !max.is_finite() || !step.is_finite() || max < min || step <= 0.0
            {
                return Err(JsNativeError::range()
                    .with_message("Invalid slider bounds or step")
                    .into());
            }
            Ok(ScriptSettingKind::Slider { min, max, step })
        }
        "select" => {
            let raw_opts = obj.get(js_string!("options"), ctx)?;
            let Some(arr_obj) = raw_opts.as_object() else {
                return Err(JsNativeError::typ()
                    .with_message("Select setting requires an 'options' array")
                    .into());
            };
            let arr = JsArray::from_object(arr_obj.clone())?;
            let len = arr.length(ctx)?;
            if len > MAX_SELECT_OPTIONS as u64 {
                return Err(JsNativeError::range()
                    .with_message(format!(
                        "Select setting exceeds max {MAX_SELECT_OPTIONS} options"
                    ))
                    .into());
            }
            let mut options = Vec::with_capacity(len as usize);
            for i in 0..len {
                let s = truncate_chars(
                    &arr.get(i, ctx)?.to_string(ctx)?.to_std_string_escaped(),
                    MAX_SELECT_OPTION_CHARS,
                );
                options.push(s);
            }
            Ok(ScriptSettingKind::Select { options })
        }
        other => Err(JsNativeError::typ()
            .with_message(format!("Unsupported setting kind: {other}"))
            .into()),
    }
}

fn parse_setting_default(
    kind: &ScriptSettingKind,
    val: &JsValue,
    ctx: &mut Context,
) -> JsResult<ScriptSettingValue> {
    match kind {
        ScriptSettingKind::Button => Ok(ScriptSettingValue::Trigger),
        ScriptSettingKind::Toggle => {
            if val.is_null_or_undefined() {
                Ok(ScriptSettingValue::Bool(false))
            } else {
                Ok(ScriptSettingValue::Bool(val.to_boolean()))
            }
        }
        ScriptSettingKind::Slider { min, max, .. } => {
            let raw = if val.is_null_or_undefined() {
                *min as f64
            } else {
                val.to_number(ctx)?
            };
            let clamped = if raw.is_finite() {
                raw.clamp(*min as f64, *max as f64)
            } else {
                *min as f64
            };
            Ok(ScriptSettingValue::Number(clamped))
        }
        ScriptSettingKind::Select { options } => {
            if val.is_null_or_undefined() {
                Ok(ScriptSettingValue::String(
                    options.first().cloned().unwrap_or_default(),
                ))
            } else {
                let s = val.to_string(ctx)?.to_std_string_escaped();
                let chosen = if options.is_empty() || options.contains(&s) {
                    s
                } else {
                    options.first().cloned().unwrap_or(s)
                };
                Ok(ScriptSettingValue::String(chosen))
            }
        }
        ScriptSettingKind::Text => {
            if val.is_null_or_undefined() {
                Ok(ScriptSettingValue::String(String::new()))
            } else {
                Ok(ScriptSettingValue::String(truncate_chars(
                    &val.to_string(ctx)?.to_std_string_escaped(),
                    MAX_SETTING_TEXT_CHARS,
                )))
            }
        }
    }
}

fn coerce_setting_value(kind: &ScriptSettingKind, value: ScriptSettingValue) -> ScriptSettingValue {
    match (kind, value) {
        (ScriptSettingKind::Toggle, ScriptSettingValue::Bool(b)) => ScriptSettingValue::Bool(b),
        (ScriptSettingKind::Slider { min, max, .. }, ScriptSettingValue::Number(n)) => {
            let v = if n.is_finite() {
                n.clamp(*min as f64, *max as f64)
            } else {
                *min as f64
            };
            ScriptSettingValue::Number(v)
        }
        (ScriptSettingKind::Select { options }, ScriptSettingValue::String(s)) => {
            if options.is_empty() || options.contains(&s) {
                ScriptSettingValue::String(s)
            } else {
                ScriptSettingValue::String(options.first().cloned().unwrap_or(s))
            }
        }
        (ScriptSettingKind::Text, ScriptSettingValue::String(s)) => ScriptSettingValue::String(s),
        (ScriptSettingKind::Button, _) => ScriptSettingValue::Trigger,
        (_, other) => other,
    }
}

fn setting_value_matches_kind(kind: &ScriptSettingKind, value: &ScriptSettingValue) -> bool {
    matches!(
        (kind, value),
        (ScriptSettingKind::Toggle, ScriptSettingValue::Bool(_))
            | (ScriptSettingKind::Slider { .. }, ScriptSettingValue::Number(_))
            | (ScriptSettingKind::Select { .. }, ScriptSettingValue::String(_))
            | (ScriptSettingKind::Text, ScriptSettingValue::String(_))
            | (ScriptSettingKind::Button, ScriptSettingValue::Trigger)
    )
}

fn setting_value_to_js(value: &ScriptSettingValue) -> JsValue {
    match value {
        ScriptSettingValue::Bool(b) => JsValue::from(*b),
        ScriptSettingValue::Number(n) => JsValue::from(*n),
        ScriptSettingValue::String(s) => JsValue::from(js_string!(s.clone())),
        ScriptSettingValue::Trigger => JsValue::null(),
    }
}

fn register_timer(
    args: &[JsValue],
    registry: &CallbackRegistry,
    ctx: &mut Context,
    repeating: bool,
) -> JsResult<JsValue> {
    let cb_val = args.get_or_undefined(0);
    let Some(cb_obj) = cb_val.as_object() else {
        return Err(JsNativeError::typ()
            .with_message("Timer callback must be a function")
            .into());
    };
    if !cb_obj.is_callable() {
        return Err(JsNativeError::typ()
            .with_message("Timer callback must be a function")
            .into());
    }

    let raw_ms = if args.get_or_undefined(1).is_null_or_undefined() {
        MIN_TIMER_INTERVAL_MS as f64
    } else {
        args.get_or_undefined(1).to_number(ctx)?
    };
    let clamped_ms = if raw_ms.is_finite() && raw_ms > 0.0 {
        (raw_ms as u64).clamp(MIN_TIMER_INTERVAL_MS, MAX_TIMER_DELAY_MS)
    } else {
        MIN_TIMER_INTERVAL_MS
    };
    let delay = Duration::from_millis(clamped_ms);

    let id = {
        let mut host = registry.host.0.borrow_mut();
        if host.timers.len() >= MAX_TIMERS_PER_SCRIPT {
            let msg = format!("Timer limit exceeded (max {MAX_TIMERS_PER_SCRIPT} active timers)");
            host.push_log("[LIMIT] ", &msg);
            return Err(JsNativeError::error().with_message(msg).into());
        }
        let id = host.next_timer_id;
        host.next_timer_id = host.next_timer_id.wrapping_add(1).max(1);
        host.timers.insert(
            id,
            TimerMeta {
                next_fire: Instant::now() + delay,
                interval: repeating.then_some(delay),
            },
        );
        id
    };

    registry
        .timers
        .set(js_string!(id.to_string()), cb_obj.clone(), true, ctx)?;
    Ok(JsValue::from(id as f64))
}

fn clear_timer(args: &[JsValue], registry: &CallbackRegistry, ctx: &mut Context) -> JsResult<JsValue> {
    let val = args.get_or_undefined(0);
    if val.is_null_or_undefined() {
        return Ok(JsValue::undefined());
    }
    let raw = val.to_number(ctx)?;
    if !raw.is_finite() || raw <= 0.0 {
        return Ok(JsValue::undefined());
    }
    let id = raw as u64;
    registry.host.0.borrow_mut().timers.remove(&id);
    let _ = registry
        .timers
        .delete_property_or_throw(js_string!(id.to_string()), ctx);
    Ok(JsValue::undefined())
}

fn install_script_globals(
    ctx: &mut Context,
    host: &HostHandle,
    registry: &CallbackRegistry,
) -> JsResult<()> {
    ctx.register_global_callable(
        js_string!("setTimeout"),
        2,
        NativeFunction::from_copy_closure_with_captures(
            |_, args, reg, ctx| register_timer(args, reg, ctx, false),
            registry.clone(),
        ),
    )?;
    ctx.register_global_callable(
        js_string!("setInterval"),
        2,
        NativeFunction::from_copy_closure_with_captures(
            |_, args, reg, ctx| register_timer(args, reg, ctx, true),
            registry.clone(),
        ),
    )?;
    ctx.register_global_callable(
        js_string!("clearTimeout"),
        1,
        NativeFunction::from_copy_closure_with_captures(
            |_, args, reg, ctx| clear_timer(args, reg, ctx),
            registry.clone(),
        ),
    )?;
    ctx.register_global_callable(
        js_string!("clearInterval"),
        1,
        NativeFunction::from_copy_closure_with_captures(
            |_, args, reg, ctx| clear_timer(args, reg, ctx),
            registry.clone(),
        ),
    )?;

    let playback = ObjectInitializer::new(ctx)
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, ctx| {
                    let snap = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(
                            ScriptPermission::PlaybackRead,
                            "sc.playback.getState",
                        )?;
                        let mut s = state.snapshot_copy();
                        if !state.has_permission(ScriptPermission::PlaybackRead) {
                            s.waveform.clear();
                            s.audio_levels = ScriptAudioLevels::default();
                        }
                        if !state.has_permission(ScriptPermission::QueueRead) {
                            s.queue.clear();
                            s.current_index = None;
                            s.history.clear();
                        }
                        if !state.has_permission(ScriptPermission::LibraryRead) {
                            s.likes.clear();
                            s.playlists.clear();
                            s.feed.clear();
                            s.stats = ScriptStatsInfo::default();
                            s.top_tracks.clear();
                            s.playlist_tracks.clear();
                        }
                        s
                    };
                    struct_to_js(&snap, ctx)
                },
                host.clone(),
            ),
            js_string!("getState"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, ctx| {
                    let waveform = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(
                            ScriptPermission::PlaybackRead,
                            "sc.playback.getWaveform",
                        )?;
                        state.read_snapshot(|s| s.waveform.clone())
                    };
                    struct_to_js(&waveform, ctx)
                },
                host.clone(),
            ),
            js_string!("getWaveform"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, ctx| {
                    let track = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(
                            ScriptPermission::PlaybackRead,
                            "sc.playback.getCurrentTrack",
                        )?;
                        state.read_snapshot(|s| s.current_track.clone())
                    };
                    match track {
                        Some(t) => struct_to_js(&t, ctx),
                        None => Ok(JsValue::null()),
                    }
                },
                host.clone(),
            ),
            js_string!("getCurrentTrack"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    let mut state = h.0.borrow_mut();
                    state.require_permission(
                        ScriptPermission::PlaybackRead,
                        "sc.playback.isPlaying",
                    )?;
                    Ok(JsValue::from(state.read_snapshot(|s| s.playing)))
                },
                host.clone(),
            ),
            js_string!("isPlaying"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    let mut state = h.0.borrow_mut();
                    state.require_permission(
                        ScriptPermission::PlaybackRead,
                        "sc.playback.getPosition",
                    )?;
                    Ok(JsValue::from(state.read_snapshot(|s| s.position_secs)))
                },
                host.clone(),
            ),
            js_string!("getPosition"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    let mut state = h.0.borrow_mut();
                    state.require_permission(
                        ScriptPermission::PlaybackRead,
                        "sc.playback.getDuration",
                    )?;
                    Ok(JsValue::from(state.read_snapshot(|s| s.duration_secs)))
                },
                host.clone(),
            ),
            js_string!("getDuration"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    let mut state = h.0.borrow_mut();
                    state.require_permission(
                        ScriptPermission::PlaybackRead,
                        "sc.playback.getVolume",
                    )?;
                    Ok(JsValue::from(state.read_snapshot(|s| s.volume as f64)))
                },
                host.clone(),
            ),
            js_string!("getVolume"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    let mut state = h.0.borrow_mut();
                    state.require_permission(
                        ScriptPermission::PlaybackRead,
                        "sc.playback.isMuted",
                    )?;
                    Ok(JsValue::from(state.read_snapshot(|s| s.muted)))
                },
                host.clone(),
            ),
            js_string!("isMuted"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    let mut state = h.0.borrow_mut();
                    state.require_permission(
                        ScriptPermission::PlaybackRead,
                        "sc.playback.isShuffleEnabled",
                    )?;
                    Ok(JsValue::from(state.read_snapshot(|s| s.shuffle_enabled)))
                },
                host.clone(),
            ),
            js_string!("isShuffleEnabled"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    h.0.borrow_mut().enqueue_command(ScriptCommand::Play)?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("play"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    h.0.borrow_mut().enqueue_command(ScriptCommand::Pause)?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("pause"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::TogglePlayPause)?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("togglePlayPause"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    h.0.borrow_mut().enqueue_command(ScriptCommand::Next)?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("next"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    h.0.borrow_mut().enqueue_command(ScriptCommand::Prev)?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("prev"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let position_secs = required_f64(args, 0, "positionSecs", ctx)?.max(0.0);
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::Seek { position_secs })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("seek"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let volume = required_f64(args, 0, "volume", ctx)?.clamp(0.0, 1.0) as f32;
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::SetVolume { volume })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("setVolume"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, _| {
                    let muted = args.get_or_undefined(0).to_boolean();
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::SetMuted { muted })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("setMuted"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, _| {
                    let enabled = args.get_or_undefined(0).to_boolean();
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::SetShuffle { enabled })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("setShuffle"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    h.0.borrow_mut().enqueue_command(ScriptCommand::Reshuffle)?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("reshuffle"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let track_id = required_u64(args, 0, "trackId", ctx)?;
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::PlayTrack { track_id })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("playTrack"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let playlist_id = required_u64(args, 0, "playlistId", ctx)?;
                    let shuffle = args.get_or_undefined(1).to_boolean();
                    h.0.borrow_mut().enqueue_command(ScriptCommand::PlayPlaylist {
                        playlist_id,
                        shuffle,
                    })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("playPlaylist"),
            2,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, _| {
                    let shuffle = args.get_or_undefined(0).to_boolean();
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::PlayLikes { shuffle })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("playLikes"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, _| {
                    let shuffle = args.get_or_undefined(0).to_boolean();
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::PlayFeed { shuffle })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("playFeed"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let query = truncate_chars(&required_string(args, 0, "query", ctx)?, 256);
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::SearchAndPlay { query })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("searchAndPlay"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let url = truncate_chars(&required_string(args, 0, "url", ctx)?, 1024);
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::PlayUrl { url })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("playUrl"),
            1,
        )
        .build();

    let queue = ObjectInitializer::new(ctx)
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, ctx| {
                    let list = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(ScriptPermission::QueueRead, "sc.queue.get")?;
                        state.read_snapshot(|s| s.queue.clone())
                    };
                    struct_to_js(&list, ctx)
                },
                host.clone(),
            ),
            js_string!("get"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    let idx = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(
                            ScriptPermission::QueueRead,
                            "sc.queue.getCurrentIndex",
                        )?;
                        state.read_snapshot(|s| s.current_index)
                    };
                    Ok(idx.map_or_else(JsValue::null, |i| JsValue::from(i as f64)))
                },
                host.clone(),
            ),
            js_string!("getCurrentIndex"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, ctx| {
                    let history = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(
                            ScriptPermission::QueueRead,
                            "sc.queue.getHistory",
                        )?;
                        state.read_snapshot(|s| s.history.clone())
                    };
                    struct_to_js(&history, ctx)
                },
                host.clone(),
            ),
            js_string!("getHistory"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let track_id = required_u64(args, 0, "trackId", ctx)?;
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::QueuePlayNext { track_id })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("playNext"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let track_id = required_u64(args, 0, "trackId", ctx)?;
                    h.0.borrow_mut().enqueue_command(ScriptCommand::QueueAppend {
                        track_ids: vec![track_id],
                    })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("append"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let track_ids = parse_u64_array(
                        args.get_or_undefined(0),
                        MAX_ADD_TRACKS_LEN,
                        "Queue addTracks",
                        ctx,
                    )?;
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::QueueAppend { track_ids })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("addTracks"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let playlist_id = required_u64(args, 0, "playlistId", ctx)?;
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::QueueMergePlaylist { playlist_id })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("mergePlaylist"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let index = required_usize(args, 0, "index", ctx)?;
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::QueueJumpTo { index })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("jumpTo"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let from = required_usize(args, 0, "from", ctx)?;
                    let to = required_usize(args, 1, "to", ctx)?;
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::QueueMove { from, to })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("move"),
            2,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let index = required_usize(args, 0, "index", ctx)?;
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::QueueRemove { index })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("remove"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::QueueClear)?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("clear"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let track_ids = parse_u64_array(
                        args.get_or_undefined(0),
                        MAX_QUEUE_ORDER_LEN,
                        "Queue order",
                        ctx,
                    )?;
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::QueueSetOrder { track_ids })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("setOrder"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::QueueOptimizeForDj)?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("optimizeForDj"),
            0,
        )
        .build();

    let audio = ObjectInitializer::new(ctx)
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, ctx| {
                    let eq = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(ScriptPermission::PlaybackRead, "sc.audio.getEq")?;
                        state.read_snapshot(|s| s.eq.clone())
                    };
                    struct_to_js(&eq, ctx)
                },
                host.clone(),
            ),
            js_string!("getEq"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, ctx| {
                    let presets = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(
                            ScriptPermission::PlaybackRead,
                            "sc.audio.getEqPresets",
                        )?;
                        state.read_snapshot(|s| s.eq_presets.clone())
                    };
                    struct_to_js(&presets, ctx)
                },
                host.clone(),
            ),
            js_string!("getEqPresets"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, ctx| {
                    let levels = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(
                            ScriptPermission::PlaybackRead,
                            "sc.audio.getLevels",
                        )?;
                        state.audio_levels_copy()
                    };
                    struct_to_js(&levels, ctx)
                },
                host.clone(),
            ),
            js_string!("getLevels"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, ctx| {
                    let cf = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(
                            ScriptPermission::PlaybackRead,
                            "sc.audio.getCrossfade",
                        )?;
                        state.read_snapshot(|s| s.crossfade.clone())
                    };
                    struct_to_js(&cf, ctx)
                },
                host.clone(),
            ),
            js_string!("getCrossfade"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    let mut state = h.0.borrow_mut();
                    state.require_permission(
                        ScriptPermission::PlaybackRead,
                        "sc.audio.isAutoLevelEnabled",
                    )?;
                    Ok(JsValue::from(state.read_snapshot(|s| s.auto_level_enabled)))
                },
                host.clone(),
            ),
            js_string!("isAutoLevelEnabled"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, ctx| {
                    let devices = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(
                            ScriptPermission::PlaybackRead,
                            "sc.audio.getOutputDevices",
                        )?;
                        state.read_snapshot(|s| s.output_devices.clone())
                    };
                    struct_to_js(&devices, ctx)
                },
                host.clone(),
            ),
            js_string!("getOutputDevices"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    let dev = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(
                            ScriptPermission::PlaybackRead,
                            "sc.audio.getActiveOutputDevice",
                        )?;
                        state.read_snapshot(|s| s.active_output_device.clone())
                    };
                    Ok(dev.map_or_else(JsValue::null, |d| JsValue::from(js_string!(d))))
                },
                host.clone(),
            ),
            js_string!("getActiveOutputDevice"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    let mins = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(
                            ScriptPermission::PlaybackRead,
                            "sc.audio.getSleepTimerMinutesLeft",
                        )?;
                        state.read_snapshot(|s| s.sleep_timer_minutes_left)
                    };
                    Ok(mins.map_or_else(JsValue::null, |m| JsValue::from(m as f64)))
                },
                host.clone(),
            ),
            js_string!("getSleepTimerMinutesLeft"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, _| {
                    let enabled = args.get_or_undefined(0).to_boolean();
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::SetEqEnabled { enabled })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("setEqEnabled"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let bands_db = parse_eq_bands(args.get_or_undefined(0), "setEqBands", ctx)?;
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::SetEqBands { bands_db })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("setEqBands"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let name = truncate_chars(&required_string(args, 0, "name", ctx)?, 64);
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::SetEqPreset { name })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("setEqPreset"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let raw_name = required_string(args, 0, "name", ctx)?;
                    let name = truncate_chars(raw_name.trim(), 64);
                    if name.is_empty() {
                        return Err(JsNativeError::range()
                            .with_message("EQ preset name must not be empty")
                            .into());
                    }
                    let bands_db = parse_eq_bands(args.get_or_undefined(1), "saveEqPreset", ctx)?;
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::SaveEqPreset { name, bands_db })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("saveEqPreset"),
            2,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let enabled = args.get_or_undefined(0).to_boolean();
                    let duration_secs = if args.get_or_undefined(1).is_null_or_undefined() {
                        None
                    } else {
                        let n = required_f64(args, 1, "durationSecs", ctx)?;
                        Some(n.clamp(0.5, 30.0) as f32)
                    };
                    let opts_val = args.get_or_undefined(2);
                    let cmd = if opts_val.is_null_or_undefined() {
                        ScriptCommand::SetCrossfade {
                            enabled,
                            duration_secs,
                        }
                    } else if let Some(opts_obj) = opts_val.as_object() {
                        let curve_val = opts_obj.get(js_string!("curve"), ctx)?;
                        let curve = if curve_val.is_null_or_undefined() {
                            None
                        } else {
                            Some(truncate_chars(
                                &curve_val.to_string(ctx)?.to_std_string_escaped(),
                                32,
                            ))
                        };
                        let split_val = opts_obj.get(js_string!("split_enabled"), ctx)?;
                        let split_enabled = if split_val.is_null_or_undefined() {
                            None
                        } else {
                            Some(split_val.to_boolean())
                        };
                        let fade_in_val = opts_obj.get(js_string!("fade_in_secs"), ctx)?;
                        let fade_in_secs = if fade_in_val.is_null_or_undefined() {
                            None
                        } else {
                            let n = fade_in_val.to_number(ctx)?;
                            if !n.is_finite() {
                                return Err(JsNativeError::typ()
                                    .with_message("fade_in_secs must be a finite number")
                                    .into());
                            }
                            Some(n.clamp(0.5, 30.0) as f32)
                        };
                        let fade_out_val = opts_obj.get(js_string!("fade_out_secs"), ctx)?;
                        let fade_out_secs = if fade_out_val.is_null_or_undefined() {
                            None
                        } else {
                            let n = fade_out_val.to_number(ctx)?;
                            if !n.is_finite() {
                                return Err(JsNativeError::typ()
                                    .with_message("fade_out_secs must be a finite number")
                                    .into());
                            }
                            Some(n.clamp(0.5, 30.0) as f32)
                        };
                        ScriptCommand::SetCrossfadeAdvanced {
                            enabled: Some(enabled),
                            duration_secs,
                            curve,
                            split_enabled,
                            fade_in_secs,
                            fade_out_secs,
                        }
                    } else {
                        return Err(JsNativeError::typ()
                            .with_message("Crossfade options must be an object")
                            .into());
                    };
                    h.0.borrow_mut().enqueue_command(cmd)?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("setCrossfade"),
            3,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let curve = truncate_chars(&required_string(args, 0, "curve", ctx)?, 32);
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::SetCrossfadeAdvanced {
                            enabled: None,
                            duration_secs: None,
                            curve: Some(curve),
                            split_enabled: None,
                            fade_in_secs: None,
                            fade_out_secs: None,
                        })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("setCrossfadeCurve"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, _| {
                    let enabled = args.get_or_undefined(0).to_boolean();
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::SetAutoLevel { enabled })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("setAutoLevel"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let minutes = if args.get_or_undefined(0).is_null_or_undefined() {
                        None
                    } else {
                        let n = required_f64(args, 0, "minutes", ctx)?;
                        Some(n.clamp(1.0, 24.0 * 60.0) as u32)
                    };
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::SetSleepTimer { minutes })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("setSleepTimer"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let name = optional_string(args, 0, ctx)?.map(|s| truncate_chars(&s, 128));
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::SelectOutputDevice { name })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("selectOutputDevice"),
            1,
        )
        .build();

    let library = ObjectInitializer::new(ctx)
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, ctx| {
                    let likes = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(
                            ScriptPermission::LibraryRead,
                            "sc.library.getLikes",
                        )?;
                        state.read_snapshot(|s| s.likes.clone())
                    };
                    struct_to_js(&likes, ctx)
                },
                host.clone(),
            ),
            js_string!("getLikes"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, ctx| {
                    let playlists = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(
                            ScriptPermission::LibraryRead,
                            "sc.library.getPlaylists",
                        )?;
                        state.read_snapshot(|s| s.playlists.clone())
                    };
                    struct_to_js(&playlists, ctx)
                },
                host.clone(),
            ),
            js_string!("getPlaylists"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let playlist_id = required_u64(args, 0, "playlistId", ctx)?;
                    let loaded = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(
                            ScriptPermission::LibraryRead,
                            "sc.library.getPlaylistTracks",
                        )?;
                        let tracks = state
                            .read_snapshot(|s| s.playlist_tracks.get(&playlist_id).cloned());
                        if tracks.is_none() {
                            state.enqueue_command(ScriptCommand::LibraryLoadPlaylist {
                                playlist_id,
                            })?;
                        }
                        tracks
                    };
                    match loaded {
                        Some(tracks) => struct_to_js(&tracks, ctx),
                        None => Ok(JsValue::null()),
                    }
                },
                host.clone(),
            ),
            js_string!("getPlaylistTracks"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, ctx| {
                    let feed = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(
                            ScriptPermission::LibraryRead,
                            "sc.library.getFeed",
                        )?;
                        state.read_snapshot(|s| s.feed.clone())
                    };
                    struct_to_js(&feed, ctx)
                },
                host.clone(),
            ),
            js_string!("getFeed"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, ctx| {
                    let stats = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(
                            ScriptPermission::LibraryRead,
                            "sc.library.getStats",
                        )?;
                        state.read_snapshot(|s| s.stats.clone())
                    };
                    struct_to_js(&stats, ctx)
                },
                host.clone(),
            ),
            js_string!("getStats"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let limit = if args.get_or_undefined(0).is_null_or_undefined() {
                        None
                    } else {
                        Some(required_usize(args, 0, "limit", ctx)?)
                    };
                    let mut top = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(
                            ScriptPermission::LibraryRead,
                            "sc.library.getTopTracks",
                        )?;
                        state.read_snapshot(|s| s.top_tracks.clone())
                    };
                    if let Some(lim) = limit {
                        top.truncate(lim);
                    }
                    struct_to_js(&top, ctx)
                },
                host.clone(),
            ),
            js_string!("getTopTracks"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, reg, ctx| {
                    let raw_query = required_string(args, 0, "query", ctx)?;
                    let query = truncate_chars(raw_query.trim(), 200);
                    if query.is_empty() {
                        return Err(JsNativeError::range()
                            .with_message("Search query must not be empty")
                            .into());
                    }

                    let arg1 = args.get_or_undefined(1);
                    let (limit, callback) = if arg1.is_null_or_undefined() {
                        (None, None)
                    } else if let Some(obj) = arg1.as_object() {
                        if !obj.is_callable() {
                            return Err(JsNativeError::typ()
                                .with_message("Search callback must be a function")
                                .into());
                        }
                        (None, Some(obj.clone()))
                    } else if arg1.is_number() {
                        let n = required_usize(args, 1, "limit", ctx)?;
                        let arg2 = args.get_or_undefined(2);
                        let cb = if arg2.is_null_or_undefined() {
                            None
                        } else if let Some(obj) = arg2.as_object()
                            && obj.is_callable()
                        {
                            Some(obj.clone())
                        } else {
                            return Err(JsNativeError::typ()
                                .with_message("Search callback must be a function")
                                .into());
                        };
                        (Some(n.clamp(1, 25)), cb)
                    } else {
                        return Err(JsNativeError::typ()
                            .with_message("Search callback must be a function")
                            .into());
                    };

                    let (request_id, evicted_id) = {
                        let mut state = reg.host.0.borrow_mut();
                        state.require_permission(
                            ScriptPermission::LibraryRead,
                            "sc.library.search",
                        )?;
                        let seq = state.next_search_id;
                        state.next_search_id = state.next_search_id.wrapping_add(1).max(1);
                        let request_id = format!("{}-search-{seq}", state.manifest.id);
                        state.enqueue_command(ScriptCommand::LibrarySearch {
                            request_id: request_id.clone(),
                            query,
                            limit,
                        })?;
                        let evicted = if callback.is_some() {
                            let ev = if state.pending_search_ids.len()
                                >= MAX_PENDING_SEARCH_CALLBACKS
                            {
                                state.pending_search_ids.pop_front()
                            } else {
                                None
                            };
                            state.pending_search_ids.push_back(request_id.clone());
                            ev
                        } else {
                            None
                        };
                        (request_id, evicted)
                    };

                    if let Some(old_id) = evicted_id {
                        let _ = reg
                            .search_callbacks
                            .delete_property_or_throw(js_string!(old_id), ctx);
                    }
                    if let Some(cb) = callback {
                        reg.search_callbacks
                            .set(js_string!(request_id.clone()), cb, true, ctx)?;
                    }
                    Ok(JsValue::from(js_string!(request_id)))
                },
                registry.clone(),
            ),
            js_string!("search"),
            2,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, reg, ctx| {
                    let track_id = required_u64(args, 0, "trackId", ctx)?;
                    if track_id == 0 {
                        return Err(JsNativeError::range()
                            .with_message("trackId must be greater than 0")
                            .into());
                    }
                    let arg1 = args.get_or_undefined(1);
                    let callback = if arg1.is_null_or_undefined() {
                        None
                    } else if let Some(obj) = arg1.as_object()
                        && obj.is_callable()
                    {
                        Some(obj.clone())
                    } else {
                        return Err(JsNativeError::typ()
                            .with_message("Callback must be a function")
                            .into());
                    };

                    let (request_id, evicted_id) = {
                        let mut state = reg.host.0.borrow_mut();
                        state.require_permission(
                            ScriptPermission::LibraryRead,
                            "sc.library.getTrack",
                        )?;
                        let seq = state.next_search_id;
                        state.next_search_id = state.next_search_id.wrapping_add(1).max(1);
                        let request_id = format!("{}-track-{seq}", state.manifest.id);
                        state.enqueue_command(ScriptCommand::LibraryGetTrack {
                            request_id: request_id.clone(),
                            track_id,
                        })?;
                        let evicted = if callback.is_some() {
                            let ev = if state.pending_search_ids.len()
                                >= MAX_PENDING_SEARCH_CALLBACKS
                            {
                                state.pending_search_ids.pop_front()
                            } else {
                                None
                            };
                            state.pending_search_ids.push_back(request_id.clone());
                            ev
                        } else {
                            None
                        };
                        (request_id, evicted)
                    };

                    if let Some(old_id) = evicted_id {
                        let _ = reg
                            .search_callbacks
                            .delete_property_or_throw(js_string!(old_id), ctx);
                    }
                    if let Some(cb) = callback {
                        reg.search_callbacks
                            .set(js_string!(request_id.clone()), cb, true, ctx)?;
                    }
                    Ok(JsValue::from(js_string!(request_id)))
                },
                registry.clone(),
            ),
            js_string!("getTrack"),
            2,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, reg, ctx| {
                    let raw_url = required_string(args, 0, "url", ctx)?;
                    let url = raw_url.trim().to_string();
                    if !is_valid_soundcloud_resolve_url(&url) {
                        return Err(JsNativeError::typ()
                            .with_message("url must be a valid https://soundcloud.com URL")
                            .into());
                    }
                    let arg1 = args.get_or_undefined(1);
                    let callback = if arg1.is_null_or_undefined() {
                        None
                    } else if let Some(obj) = arg1.as_object()
                        && obj.is_callable()
                    {
                        Some(obj.clone())
                    } else {
                        return Err(JsNativeError::typ()
                            .with_message("Callback must be a function")
                            .into());
                    };

                    let (request_id, evicted_id) = {
                        let mut state = reg.host.0.borrow_mut();
                        state.require_permission(
                            ScriptPermission::LibraryRead,
                            "sc.library.resolveUrl",
                        )?;
                        let seq = state.next_search_id;
                        state.next_search_id = state.next_search_id.wrapping_add(1).max(1);
                        let request_id = format!("{}-resolve-{seq}", state.manifest.id);
                        state.enqueue_command(ScriptCommand::LibraryResolveUrl {
                            request_id: request_id.clone(),
                            url,
                        })?;
                        let evicted = if callback.is_some() {
                            let ev = if state.pending_search_ids.len()
                                >= MAX_PENDING_SEARCH_CALLBACKS
                            {
                                state.pending_search_ids.pop_front()
                            } else {
                                None
                            };
                            state.pending_search_ids.push_back(request_id.clone());
                            ev
                        } else {
                            None
                        };
                        (request_id, evicted)
                    };

                    if let Some(old_id) = evicted_id {
                        let _ = reg
                            .search_callbacks
                            .delete_property_or_throw(js_string!(old_id), ctx);
                    }
                    if let Some(cb) = callback {
                        reg.search_callbacks
                            .set(js_string!(request_id.clone()), cb, true, ctx)?;
                    }
                    Ok(JsValue::from(js_string!(request_id)))
                },
                registry.clone(),
            ),
            js_string!("resolveUrl"),
            2,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, reg, ctx| {
                    let arg0 = args.get_or_undefined(0);
                    let arg1 = args.get_or_undefined(1);

                    let mut track_id: Option<u64> = None;
                    let mut artist: Option<String> = None;
                    let mut title: Option<String> = None;
                    let mut duration_secs: Option<f64> = None;
                    let mut include_lyrics = true;
                    let callback: Option<JsObject>;

                    if arg0.is_null_or_undefined() {
                        callback = if arg1.is_null_or_undefined() {
                            None
                        } else if let Some(obj) = arg1.as_object()
                            && obj.is_callable()
                        {
                            Some(obj.clone())
                        } else {
                            return Err(JsNativeError::typ()
                                .with_message("Callback must be a function")
                                .into());
                        };
                    } else if let Some(obj) = arg0.as_object() {
                        if obj.is_callable() {
                            callback = Some(obj.clone());
                        } else {
                            let tid_val = obj.get(js_string!("trackId"), ctx)?;
                            if !tid_val.is_null_or_undefined() {
                                let n = tid_val.to_number(ctx)?;
                                if !n.is_finite() || n <= 0.0 || n > u64::MAX as f64 {
                                    return Err(JsNativeError::range()
                                        .with_message("trackId must be a positive integer")
                                        .into());
                                }
                                track_id = Some(n as u64);
                            }
                            let artist_val = obj.get(js_string!("artist"), ctx)?;
                            if !artist_val.is_null_or_undefined() {
                                artist = Some(truncate_chars(
                                    artist_val.to_string(ctx)?.to_std_string_escaped().trim(),
                                    160,
                                ));
                            }
                            let title_val = obj.get(js_string!("title"), ctx)?;
                            if !title_val.is_null_or_undefined() {
                                title = Some(truncate_chars(
                                    title_val.to_string(ctx)?.to_std_string_escaped().trim(),
                                    200,
                                ));
                            }
                            let dur_val = obj.get(js_string!("durationSecs"), ctx)?;
                            if !dur_val.is_null_or_undefined() {
                                let d = dur_val.to_number(ctx)?;
                                if d.is_finite() && d > 0.0 {
                                    duration_secs = Some(d);
                                }
                            }
                            let lyrics_val = obj.get(js_string!("lyrics"), ctx)?;
                            if !lyrics_val.is_null_or_undefined() {
                                include_lyrics = lyrics_val.to_boolean();
                            }
                            callback = if arg1.is_null_or_undefined() {
                                None
                            } else if let Some(cb_obj) = arg1.as_object()
                                && cb_obj.is_callable()
                            {
                                Some(cb_obj.clone())
                            } else {
                                return Err(JsNativeError::typ()
                                    .with_message("Callback must be a function")
                                    .into());
                            };
                        }
                    } else if arg0.is_number() {
                        let n = arg0.to_number(ctx)?;
                        if !n.is_finite() || n <= 0.0 || n > u64::MAX as f64 {
                            return Err(JsNativeError::range()
                                .with_message("trackId must be a positive integer")
                                .into());
                        }
                        track_id = Some(n as u64);
                        callback = if arg1.is_null_or_undefined() {
                            None
                        } else if let Some(obj) = arg1.as_object()
                            && obj.is_callable()
                        {
                            Some(obj.clone())
                        } else {
                            return Err(JsNativeError::typ()
                                .with_message("Callback must be a function")
                                .into());
                        };
                    } else {
                        return Err(JsNativeError::typ()
                            .with_message("Expected options object, trackId, or callback")
                            .into());
                    }

                    let (request_id, evicted_id) = {
                        let mut state = reg.host.0.borrow_mut();
                        state.require_permission(
                            ScriptPermission::LibraryRead,
                            "sc.library.fetchMetadata",
                        )?;
                        state.require_permission(
                            ScriptPermission::NetFetch,
                            "sc.library.fetchMetadata",
                        )?;
                        let seq = state.next_search_id;
                        state.next_search_id = state.next_search_id.wrapping_add(1).max(1);
                        let request_id = format!("{}-meta-{seq}", state.manifest.id);
                        state.enqueue_command(ScriptCommand::LibraryFetchMetadata {
                            request_id: request_id.clone(),
                            track_id,
                            artist,
                            title,
                            duration_secs,
                            include_lyrics,
                        })?;
                        let evicted = if callback.is_some() {
                            let ev = if state.pending_search_ids.len()
                                >= MAX_PENDING_SEARCH_CALLBACKS
                            {
                                state.pending_search_ids.pop_front()
                            } else {
                                None
                            };
                            state.pending_search_ids.push_back(request_id.clone());
                            ev
                        } else {
                            None
                        };
                        (request_id, evicted)
                    };

                    if let Some(old_id) = evicted_id {
                        let _ = reg
                            .search_callbacks
                            .delete_property_or_throw(js_string!(old_id), ctx);
                    }
                    if let Some(cb) = callback {
                        reg.search_callbacks
                            .set(js_string!(request_id.clone()), cb, true, ctx)?;
                    }
                    Ok(JsValue::from(js_string!(request_id)))
                },
                registry.clone(),
            ),
            js_string!("fetchMetadata"),
            2,
        )
        .build();

    let dj = ObjectInitializer::new(ctx)
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    let mut state = h.0.borrow_mut();
                    state.require_permission(ScriptPermission::PlaybackRead, "sc.dj.isEnabled")?;
                    Ok(JsValue::from(state.read_snapshot(|s| s.dj_enabled)))
                },
                host.clone(),
            ),
            js_string!("isEnabled"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    let mut state = h.0.borrow_mut();
                    state.require_permission(
                        ScriptPermission::PlaybackRead,
                        "sc.dj.isVoiceEnabled",
                    )?;
                    Ok(JsValue::from(state.read_snapshot(|s| s.dj_voice_enabled)))
                },
                host.clone(),
            ),
            js_string!("isVoiceEnabled"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    let mut state = h.0.borrow_mut();
                    state.require_permission(
                        ScriptPermission::PlaybackRead,
                        "sc.dj.getArchetype",
                    )?;
                    let arch = state.read_snapshot(|s| s.dj_archetype.clone());
                    Ok(JsValue::from(js_string!(arch)))
                },
                host.clone(),
            ),
            js_string!("getArchetype"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    let mut state = h.0.borrow_mut();
                    state.require_permission(
                        ScriptPermission::PlaybackRead,
                        "sc.dj.getTalkFrequency",
                    )?;
                    let freq = state.read_snapshot(|s| s.dj_talk_frequency.clone());
                    Ok(JsValue::from(js_string!(freq)))
                },
                host.clone(),
            ),
            js_string!("getTalkFrequency"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    let mut state = h.0.borrow_mut();
                    state.require_permission(
                        ScriptPermission::PlaybackRead,
                        "sc.dj.getVoiceVolume",
                    )?;
                    Ok(JsValue::from(state.read_snapshot(|s| s.dj_voice_volume as f64)))
                },
                host.clone(),
            ),
            js_string!("getVoiceVolume"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, ctx| {
                    let voices = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(
                            ScriptPermission::PlaybackRead,
                            "sc.dj.getVoices",
                        )?;
                        state.read_snapshot(|s| s.dj_voices.clone())
                    };
                    struct_to_js(&voices, ctx)
                },
                host.clone(),
            ),
            js_string!("getVoices"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, _| {
                    let enabled = args.get_or_undefined(0).to_boolean();
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::SetDjEnabled { enabled })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("setEnabled"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let archetype = truncate_chars(&required_string(args, 0, "archetype", ctx)?, 64);
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::SetDjArchetype { archetype })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("setArchetype"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let text = truncate_chars(&required_string(args, 0, "text", ctx)?, 1000);
                    let voice = optional_string(args, 1, ctx)?.map(|s| truncate_chars(&s, 128));
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::DjSpeak { text, voice })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("speak"),
            2,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::DjExpandQueue)?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("expandQueue"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, _| {
                    let enabled = args.get_or_undefined(0).to_boolean();
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::SetDjVoiceEnabled { enabled })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("setVoiceEnabled"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let frequency = truncate_chars(&required_string(args, 0, "frequency", ctx)?, 32);
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::SetDjTalkFrequency { frequency })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("setTalkFrequency"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let volume = required_f64(args, 0, "volume", ctx)?.clamp(0.0, 2.0) as f32;
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::SetDjVoiceVolume { volume })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("setVoiceVolume"),
            1,
        )
        .build();

    let theme = ObjectInitializer::new(ctx)
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    let mut state = h.0.borrow_mut();
                    state.require_permission(ScriptPermission::PlaybackRead, "sc.theme.get")?;
                    let theme = state.read_snapshot(|s| s.theme.clone());
                    Ok(JsValue::from(js_string!(theme)))
                },
                host.clone(),
            ),
            js_string!("get"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let theme = truncate_chars(&required_string(args, 0, "theme", ctx)?, 64);
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::SetTheme { theme })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("set"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let Some(obj) = args.get_or_undefined(0).as_object() else {
                        return Err(JsNativeError::typ()
                            .with_message("setCustomPalette expects an object")
                            .into());
                    };
                    let read_opt = |field: &str, ctx: &mut Context| -> JsResult<Option<String>> {
                        let v = obj.get(js_string!(field), ctx)?;
                        if v.is_null_or_undefined() {
                            Ok(None)
                        } else {
                            Ok(Some(truncate_chars(
                                &v.to_string(ctx)?.to_std_string_escaped(),
                                128,
                            )))
                        }
                    };
                    let cmd = ScriptCommand::SetCustomPalette {
                        bg_base: read_opt("bg_base", ctx)?,
                        bg_island: read_opt("bg_island", ctx)?,
                        bg_surface: read_opt("bg_surface", ctx)?,
                        bg_elevated: read_opt("bg_elevated", ctx)?,
                        text_primary: read_opt("text_primary", ctx)?,
                        text_muted: read_opt("text_muted", ctx)?,
                        accent: read_opt("accent", ctx)?,
                    };
                    h.0.borrow_mut().enqueue_command(cmd)?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("setCustomPalette"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::ResetPalette)?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("resetPalette"),
            0,
        )
        .build();

    let ui = ObjectInitializer::new(ctx)
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let action_id = truncate_chars(&required_string(args, 0, "id", ctx)?, 128);
                    let label = truncate_chars(&required_string(args, 1, "label", ctx)?, 128);
                    let location = match optional_string(args, 2, ctx)?
                        .as_deref()
                        .map(str::to_ascii_lowercase)
                        .as_deref()
                    {
                        Some("track_context_menu") => ActionLocation::TrackContextMenu,
                        _ => ActionLocation::Sidebar,
                    };
                    let shortcut_arg = if args.len() >= 4 {
                        let raw_val = args.get_or_undefined(3);
                        if raw_val.is_null_or_undefined() {
                            Some(None)
                        } else {
                            let raw = raw_val.to_string(ctx)?.to_std_string_escaped();
                            let Some(canonical) = validate_script_shortcut(&raw) else {
                                return Err(JsNativeError::range()
                                    .with_message(format!(
                                        "Invalid or reserved shortcut: '{raw}'"
                                    ))
                                    .into());
                            };
                            Some(Some(canonical))
                        }
                    } else {
                        None
                    };
                    let mut state = h.0.borrow_mut();
                    state.require_permission(
                        ScriptPermission::UiActions,
                        "sc.ui.registerAction",
                    )?;
                    if let Some(Some(ref canonical)) = shortcut_arg {
                        for action in &mut state.actions {
                            if action.action_id != action_id
                                && action.shortcut.as_deref() == Some(canonical.as_str())
                            {
                                action.shortcut = None;
                            }
                        }
                    }
                    let script_id = state.manifest.id.clone();
                    if let Some(existing) =
                        state.actions.iter_mut().find(|a| a.action_id == action_id)
                    {
                        existing.label = label;
                        existing.location = location;
                        if let Some(next_shortcut) = shortcut_arg {
                            existing.shortcut = next_shortcut;
                        }
                    } else if state.actions.len() < MAX_ACTIONS_PER_SCRIPT {
                        state.actions.push(ScriptActionSpec {
                            script_id,
                            action_id,
                            label,
                            location,
                            shortcut: shortcut_arg.flatten(),
                        });
                    } else {
                        return Err(JsNativeError::error()
                            .with_message(format!(
                                "Action limit exceeded (max {MAX_ACTIONS_PER_SCRIPT} per script)"
                            ))
                            .into());
                    }
                    state.ui_dirty = true;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("registerAction"),
            4,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let action_id = required_string(args, 0, "id", ctx)?;
                    let mut state = h.0.borrow_mut();
                    state.require_permission(
                        ScriptPermission::UiActions,
                        "sc.ui.unregisterAction",
                    )?;
                    state.actions.retain(|a| a.action_id != action_id);
                    state.ui_dirty = true;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("unregisterAction"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let raw_shortcut = required_string(args, 0, "shortcut", ctx)?;
                    let action_id = truncate_chars(&required_string(args, 1, "actionId", ctx)?, 128);
                    let mut state = h.0.borrow_mut();
                    state.require_permission(
                        ScriptPermission::UiActions,
                        "sc.ui.registerHotkey",
                    )?;
                    let Some(canonical) = validate_script_shortcut(&raw_shortcut) else {
                        return Err(JsNativeError::range()
                            .with_message(format!(
                                "Invalid or reserved shortcut: '{raw_shortcut}'"
                            ))
                            .into());
                    };
                    for action in &mut state.actions {
                        if action.action_id != action_id
                            && action.shortcut.as_deref() == Some(canonical.as_str())
                        {
                            action.shortcut = None;
                        }
                    }
                    let script_id = state.manifest.id.clone();
                    if let Some(existing) =
                        state.actions.iter_mut().find(|a| a.action_id == action_id)
                    {
                        existing.shortcut = Some(canonical.clone());
                    } else if state.actions.len() < MAX_ACTIONS_PER_SCRIPT {
                        state.actions.push(ScriptActionSpec {
                            script_id,
                            action_id: action_id.clone(),
                            label: action_id,
                            location: ActionLocation::Sidebar,
                            shortcut: Some(canonical.clone()),
                        });
                    } else {
                        return Err(JsNativeError::error()
                            .with_message(format!(
                                "Action limit exceeded (max {MAX_ACTIONS_PER_SCRIPT} per script)"
                            ))
                            .into());
                    }
                    state.ui_dirty = true;
                    Ok(JsValue::from(js_string!(canonical)))
                },
                host.clone(),
            ),
            js_string!("registerHotkey"),
            2,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let key = truncate_chars(&required_string(args, 0, "key", ctx)?, 128);
                    let label = truncate_chars(&required_string(args, 1, "label", ctx)?, 128);
                    let kind = parse_setting_kind(args.get_or_undefined(2), ctx)?;
                    let default_value =
                        parse_setting_default(&kind, args.get_or_undefined(3), ctx)?;
                    let mut state = h.0.borrow_mut();
                    state.require_permission(
                        ScriptPermission::UiActions,
                        "sc.ui.registerSetting",
                    )?;
                    let script_id = state.manifest.id.clone();
                    let persisted = state
                        .storage
                        .borrow()
                        .get(&script_id, &setting_storage_key(&key))
                        .and_then(|v| serde_json::from_value::<ScriptSettingValue>(v).ok())
                        .filter(|v| setting_value_matches_kind(&kind, v))
                        .map(|v| coerce_setting_value(&kind, v));
                    let value = persisted.unwrap_or_else(|| default_value.clone());

                    if let Some(existing) = state.settings.iter_mut().find(|s| s.key == key) {
                        existing.label = label;
                        existing.kind = kind;
                        existing.default_value = default_value;
                        existing.value = value;
                    } else if state.settings.len() < MAX_SETTINGS_PER_SCRIPT {
                        state.settings.push(ScriptSettingSpec {
                            script_id,
                            key,
                            label,
                            kind,
                            default_value,
                            value,
                        });
                    } else {
                        return Err(JsNativeError::error()
                            .with_message(format!(
                                "Setting limit exceeded (max {MAX_SETTINGS_PER_SCRIPT} per script)"
                            ))
                            .into());
                    }
                    state.ui_dirty = true;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("registerSetting"),
            4,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let key = required_string(args, 0, "key", ctx)?;
                    let mut state = h.0.borrow_mut();
                    state.require_permission(ScriptPermission::UiActions, "sc.ui.getSetting")?;
                    let val = state
                        .settings
                        .iter()
                        .find(|s| s.key == key)
                        .map(|s| setting_value_to_js(&s.value))
                        .unwrap_or_else(JsValue::null);
                    Ok(val)
                },
                host.clone(),
            ),
            js_string!("getSetting"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let message =
                        truncate_chars(&required_string(args, 0, "message", ctx)?, MAX_LOG_LINE_CHARS);
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::ShowToast { message })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("toast"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let text = optional_string(args, 0, ctx)?
                        .map(|s| truncate_chars(&s, 64))
                        .filter(|s| !s.is_empty());
                    let mut state = h.0.borrow_mut();
                    state.enqueue_command(ScriptCommand::SetStatusBadge {
                        text: text.clone(),
                    })?;
                    state.status_badge = text;
                    state.ui_dirty = true;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("setStatusBadge"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let raw_text = required_string(args, 0, "text", ctx)?;
                    let text = truncate_utf8_bytes(&raw_text, MAX_CLIPBOARD_BYTES);
                    let mut state = h.0.borrow_mut();
                    state.require_permission(ScriptPermission::UiClipboard, "sc.ui.copyText")?;
                    state.enqueue_command(ScriptCommand::CopyToClipboard { text })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("copyText"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let target = truncate_chars(&required_string(args, 0, "target", ctx)?, 64);
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::Navigate { target })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("navigate"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::ToggleMiniPlayer)?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("toggleMiniPlayer"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, _| {
                    let open = args.get_or_undefined(0).to_boolean();
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::SetMiniPlayer { open })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("setMiniPlayer"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::ToggleQueuePanel)?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("toggleQueuePanel"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, _| {
                    let open = args.get_or_undefined(0).to_boolean();
                    h.0.borrow_mut()
                        .enqueue_command(ScriptCommand::SetQueuePanel { open })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("setQueuePanel"),
            1,
        )
        .build();

    let storage_obj = ObjectInitializer::new(ctx)
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let key = required_string(args, 0, "key", ctx)?;
                    let val = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(ScriptPermission::Storage, "sc.storage.get")?;
                        if key.starts_with(SETTING_STORAGE_PREFIX) {
                            return Ok(JsValue::null());
                        }
                        let script_id = state.manifest.id.clone();
                        state.storage.borrow().get(&script_id, &key)
                    };
                    match val {
                        Some(v) => json_to_js(v, ctx),
                        None => Ok(JsValue::null()),
                    }
                },
                host.clone(),
            ),
            js_string!("get"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(ScriptPermission::Storage, "sc.storage.set")?;
                    }
                    let key = required_string(args, 0, "key", ctx)?;
                    if key.starts_with(SETTING_STORAGE_PREFIX) {
                        return Err(JsNativeError::error()
                            .with_message("Storage key prefix is reserved")
                            .into());
                    }
                    let raw = args.get_or_undefined(1);
                    let json_opt = if raw.is_undefined() {
                        None
                    } else {
                        match js_to_bounded_json(raw, ctx)? {
                            Some(v) => Some(v),
                            None => {
                                return Err(JsNativeError::typ()
                                    .with_message("Storage value must be JSON-serializable")
                                    .into());
                            }
                        }
                    };
                    let mut state = h.0.borrow_mut();
                    let script_id = state.manifest.id.clone();
                    let res = match json_opt {
                        Some(v) => state.storage.borrow_mut().set(&script_id, &key, v),
                        None => state.storage.borrow_mut().delete(&script_id, &key).map(|_| ()),
                    };
                    if let Err(err) = res {
                        state.push_log("[STORAGE] ", &err);
                        return Err(JsNativeError::error().with_message(err).into());
                    }
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("set"),
            2,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let key = required_string(args, 0, "key", ctx)?;
                    let mut state = h.0.borrow_mut();
                    state.require_permission(ScriptPermission::Storage, "sc.storage.remove")?;
                    if key.starts_with(SETTING_STORAGE_PREFIX) {
                        return Ok(JsValue::undefined());
                    }
                    let script_id = state.manifest.id.clone();
                    let res = state.storage.borrow_mut().delete(&script_id, &key);
                    if let Err(err) = res {
                        state.push_log("[STORAGE] ", &err);
                        return Err(JsNativeError::error().with_message(err).into());
                    }
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("remove"),
            1,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, ctx| {
                    let keys: Vec<String> = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(ScriptPermission::Storage, "sc.storage.keys")?;
                        let script_id = state.manifest.id.clone();
                        state
                            .storage
                            .borrow()
                            .keys(&script_id)
                            .into_iter()
                            .filter(|k| !k.starts_with(SETTING_STORAGE_PREFIX))
                            .collect()
                    };
                    struct_to_js(&keys, ctx)
                },
                host.clone(),
            ),
            js_string!("keys"),
            0,
        )
        .build();

    let net_obj = ObjectInitializer::new(ctx)
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let (script_id, allowed_domains, net, rt, cancel_rx) = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(ScriptPermission::NetFetch, "sc.net.fetch")?;
                        (
                            state.manifest.id.clone(),
                            state.manifest.connect_domains.clone(),
                            Rc::clone(&state.net),
                            state.rt_handle.borrow().clone(),
                            state.cancel_rx.clone(),
                        )
                    };

                    let url = required_string(args, 0, "url", ctx)?;
                    let mut opts = FetchOptions {
                        method: "GET".to_string(),
                        headers: HashMap::new(),
                        body: None,
                    };
                    let opts_val = args.get_or_undefined(1);
                    if let Some(opts_obj) = opts_val.as_object() {
                        let method_val = opts_obj.get(js_string!("method"), ctx)?;
                        if !method_val.is_null_or_undefined() {
                            let method_js = method_val.to_string(ctx)?;
                            if method_js.len() > 32 {
                                return Err(JsNativeError::typ()
                                    .with_message(
                                        "HTTP method exceeds maximum length of 32 characters",
                                    )
                                    .into());
                            }
                            opts.method = method_js.to_std_string_escaped();
                        }
                        let headers_val = opts_obj.get(js_string!("headers"), ctx)?;
                        if let Some(headers_obj) = headers_val.as_object() {
                            let keys = headers_obj.own_property_keys(ctx)?;
                            if keys.len() > MAX_REQUEST_HEADERS {
                                return Err(JsNativeError::range()
                                    .with_message(format!(
                                        "Too many request headers (max {MAX_REQUEST_HEADERS})"
                                    ))
                                    .into());
                            }
                            for key in keys {
                                if let PropertyKey::String(ref s) = key
                                    && s.len() > MAX_HEADER_NAME_LEN
                                {
                                    return Err(JsNativeError::range()
                                        .with_message(format!(
                                            "Request header name exceeds {MAX_HEADER_NAME_LEN} bytes"
                                        ))
                                        .into());
                                }
                                let k = key.to_string();
                                if k.len() > MAX_HEADER_NAME_LEN {
                                    return Err(JsNativeError::range()
                                        .with_message(format!(
                                            "Request header name exceeds {MAX_HEADER_NAME_LEN} bytes"
                                        ))
                                        .into());
                                }
                                let v = headers_obj.get(key, ctx)?;
                                if !v.is_null_or_undefined() {
                                    let v_js = v.to_string(ctx)?;
                                    if v_js.len() > MAX_HEADER_VALUE_LEN {
                                        return Err(JsNativeError::range()
                                            .with_message(format!(
                                                "Request header value exceeds {MAX_HEADER_VALUE_LEN} bytes"
                                            ))
                                            .into());
                                    }
                                    let v_str = v_js.to_std_string_escaped();
                                    if v_str.len() > MAX_HEADER_VALUE_LEN {
                                        return Err(JsNativeError::range()
                                            .with_message(format!(
                                                "Request header value exceeds {MAX_HEADER_VALUE_LEN} bytes"
                                            ))
                                            .into());
                                    }
                                    opts.headers.insert(k, v_str);
                                }
                            }
                        }
                        let body_val = opts_obj.get(js_string!("body"), ctx)?;
                        if !body_val.is_null_or_undefined() {
                            let body_js = body_val.to_string(ctx)?;
                            if body_js.len() > MAX_REQUEST_BODY_BYTES {
                                return Err(JsNativeError::range()
                                    .with_message(format!(
                                        "Request body exceeds {MAX_REQUEST_BODY_BYTES} byte limit"
                                    ))
                                    .into());
                            }
                            let body_str = body_js.to_std_string_escaped();
                            if body_str.len() > MAX_REQUEST_BODY_BYTES {
                                return Err(JsNativeError::range()
                                    .with_message(format!(
                                        "Request body exceeds {MAX_REQUEST_BODY_BYTES} byte limit"
                                    ))
                                    .into());
                            }
                            opts.body = Some(body_str);
                        }
                    }

                    let Some(rt) = rt else {
                        return Err(JsNativeError::error()
                            .with_message("Network runtime is unavailable")
                            .into());
                    };

                    let res = match rt.block_on(net.fetch_cancellable(
                        &script_id,
                        &url,
                        &allowed_domains,
                        opts,
                        Some(cancel_rx),
                    )) {
                        Ok(r) => r,
                        Err(err) => {
                            h.0.borrow_mut().push_log("[NET] ", &err);
                            return Err(JsNativeError::error().with_message(err).into());
                        }
                    };

                    let headers_js = struct_to_js(&res.headers, ctx)?;
                    {
                        let host_ref = h.0.borrow();
                        let prev = host_ref.external_bytes_allocated.get();
                        host_ref
                            .external_bytes_allocated
                            .set(prev.saturating_add(res.text.len()));
                    }
                    let body_js = js_string!(res.text);
                    let resp_obj = ObjectInitializer::new(ctx)
                        .property(js_string!("ok"), JsValue::from(res.ok), Attribute::READONLY)
                        .property(
                            js_string!("status"),
                            JsValue::from(res.status as f64),
                            Attribute::READONLY,
                        )
                        .property(js_string!("headers"), headers_js, Attribute::READONLY)
                        .property(js_string!("body"), body_js.clone(), Attribute::READONLY)
                        .property(js_string!("text"), body_js, Attribute::READONLY)
                        .function(
                            NativeFunction::from_fn_ptr(|this, _, ctx| {
                                let raw = this
                                    .as_object()
                                    .ok_or_else(|| {
                                        JsNativeError::typ()
                                            .with_message("json() must be called on response object")
                                    })?
                                    .get(js_string!("body"), ctx)?
                                    .to_string(ctx)?
                                    .to_std_string_escaped();
                                let parsed: Value = serde_json::from_str(&raw).map_err(|e| {
                                    JsNativeError::syntax()
                                        .with_message(format!("Invalid JSON response: {e}"))
                                })?;
                                json_to_js(parsed, ctx)
                            }),
                            js_string!("json"),
                            0,
                        )
                        .build();
                    Ok(resp_obj.into())
                },
                host.clone(),
            ),
            js_string!("fetch"),
            2,
        )
        .build();

    let script_id_js = js_string!(host.0.borrow().manifest.id.clone());
    let sc = ObjectInitializer::new(ctx)
        .property(
            js_string!("apiVersion"),
            js_string!(SCRIPT_API_VERSION),
            Attribute::READONLY,
        )
        .property(
            js_string!("appVersion"),
            js_string!(env!("CARGO_PKG_VERSION")),
            Attribute::READONLY,
        )
        .property(js_string!("scriptId"), script_id_js, Attribute::READONLY)
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let msg = format_js_args(args, ctx);
                    h.0.borrow_mut().push_log("[LOG] ", &msg);
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("log"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let msg = format_js_args(args, ctx);
                    h.0.borrow_mut().push_log("[WARN] ", &msg);
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("warn"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, h, ctx| {
                    let msg = format_js_args(args, ctx);
                    h.0.borrow_mut().push_log("[ERROR] ", &msg);
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("error"),
            0,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, reg, ctx| register_event_listener(args, reg, ctx, false),
                registry.clone(),
            ),
            js_string!("on"),
            2,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, reg, ctx| remove_event_listener(args, reg, ctx),
                registry.clone(),
            ),
            js_string!("off"),
            2,
        )
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, args, reg, ctx| register_event_listener(args, reg, ctx, true),
                registry.clone(),
            ),
            js_string!("once"),
            2,
        )
        .property(js_string!("playback"), playback, Attribute::READONLY)
        .property(js_string!("queue"), queue, Attribute::READONLY)
        .property(js_string!("audio"), audio, Attribute::READONLY)
        .property(js_string!("library"), library, Attribute::READONLY)
        .property(js_string!("dj"), dj, Attribute::READONLY)
        .property(js_string!("theme"), theme, Attribute::READONLY)
        .property(js_string!("ui"), ui, Attribute::READONLY)
        .property(js_string!("storage"), storage_obj, Attribute::READONLY)
        .property(js_string!("net"), net_obj, Attribute::READONLY)
        .build();

    ctx.register_global_property(js_string!("sc"), sc, Attribute::READONLY)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ScriptTrackInfo;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "sc-scripts-runtime-test-{label}-{}-{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn wait_until<F: FnMut() -> bool>(timeout: Duration, mut pred: F) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if pred() {
                return true;
            }
            thread::sleep(Duration::from_millis(15));
        }
        pred()
    }

    fn approved_map(dir: &Path) -> HashMap<String, String> {
        discover_scripts(dir)
            .into_iter()
            .map(|m| (m.id, m.permissions_fingerprint))
            .collect()
    }

    #[test]
    fn infinite_loop_is_halted_by_runtime_limits() {
        let dir = make_temp_dir("loop");
        fs::write(
            dir.join("spin.js"),
            "// @name Spin\n// @permissions ui:actions\nwhile (true) {}\n",
        )
        .unwrap();
        let approved = approved_map(&dir);
        let mut mgr = ScriptManagerHandle::new(dir.clone(), None);
        mgr.sync_config(true, &approved);

        let halted = wait_until(Duration::from_secs(5), || {
            let snap = mgr.ui_snapshot();
            snap.scripts
                .iter()
                .find(|s| s.manifest.id == "spin")
                .is_some_and(|s| !s.running && s.error.is_some())
        });
        assert!(halted, "infinite loop script did not terminate cleanly");
        mgr.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn permission_denial_blocks_and_grant_emits_next_command() {
        let dir = make_temp_dir("perms");
        fs::write(
            dir.join("deny-next.js"),
            "// @name Deny Next\n// @permissions playback:read\nsc.playback.next();\n",
        )
        .unwrap();
        fs::write(
            dir.join("deny-fetch.js"),
            "// @name Deny Fetch\n// @permissions playback:read\nsc.net.fetch('https://example.com');\n",
        )
        .unwrap();
        fs::write(
            dir.join("allow-next.js"),
            "// @name Allow Next\n// @permissions playback:control\nsc.playback.next();\n",
        )
        .unwrap();

        let approved = approved_map(&dir);
        let mut mgr = ScriptManagerHandle::new(dir.clone(), None);
        mgr.sync_config(true, &approved);

        let done = wait_until(Duration::from_secs(5), || {
            let snap = mgr.ui_snapshot();
            snap.scripts.len() == 3
                && snap
                    .scripts
                    .iter()
                    .find(|s| s.manifest.id == "deny-next")
                    .is_some_and(|s| {
                        !s.running
                            && s.error
                                .as_deref()
                                .is_some_and(|e| e.contains("playback:control"))
                    })
                && snap
                    .scripts
                    .iter()
                    .find(|s| s.manifest.id == "deny-fetch")
                    .is_some_and(|s| {
                        !s.running
                            && s.error
                                .as_deref()
                                .is_some_and(|e| e.contains("net:fetch"))
                    })
                && snap
                    .scripts
                    .iter()
                    .find(|s| s.manifest.id == "allow-next")
                    .is_some_and(|s| s.running)
        });
        assert!(done, "unexpected snapshot: {:?}", mgr.ui_snapshot());

        let cmds = mgr.drain_commands();
        assert_eq!(cmds, vec![("allow-next".to_string(), ScriptCommand::Next)]);

        mgr.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fingerprint_mismatch_disables_modified_script() {
        let dir = make_temp_dir("reapproval");
        let path = dir.join("mod.js");
        fs::write(&path, "// @name Mod\n// @permissions playback:read\n").unwrap();
        let approved = approved_map(&dir);

        // Escalate permission without updating approved fingerprint.
        fs::write(
            &path,
            "// @name Mod\n// @permissions playback:read, playback:control\nsc.playback.next();\n",
        )
        .unwrap();

        let mut mgr = ScriptManagerHandle::new(dir.clone(), None);
        mgr.sync_config(true, &approved);

        let flagged = wait_until(Duration::from_secs(5), || {
            let snap = mgr.ui_snapshot();
            snap.scripts
                .first()
                .is_some_and(|s| !s.enabled && !s.running && s.needs_reapproval)
        });
        assert!(flagged, "script was not flagged for re-approval");
        assert!(mgr.drain_commands().is_empty());

        mgr.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn disabled_mode_keeps_scripts_stopped() {
        let dir = make_temp_dir("disabled");
        fs::write(
            dir.join("hello.js"),
            "// @name Hello\n// @permissions playback:control\nsc.playback.next();\n",
        )
        .unwrap();
        let approved = approved_map(&dir);

        let mut mgr = ScriptManagerHandle::new(dir.clone(), None);
        mgr.sync_config(false, &approved);
        let snap = mgr.ui_snapshot();
        assert_eq!(snap.scripts.len(), 1);
        assert!(!snap.scripts[0].enabled);
        assert!(!snap.scripts[0].running);
        assert!(mgr.worker.is_none());
        assert!(mgr.drain_commands().is_empty());

        // Enable, wait, then disable and verify thread is torn down.
        mgr.sync_config(true, &approved);
        assert!(wait_until(Duration::from_secs(5), || {
            mgr.ui_snapshot()
                .scripts
                .first()
                .is_some_and(|s| s.running)
        }));
        mgr.sync_config(false, &approved);
        assert!(mgr.worker.is_none());
        assert!(!mgr.ui_snapshot().scripts[0].running);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn timers_actions_and_settings_fire_cleanly() {
        let dir = make_temp_dir("timers-ui");
        fs::write(
            dir.join("hooks.js"),
            r#"// @name Hooks
// @permissions ui:actions, playback:control, playback:read
sc.ui.registerAction("skip_btn", "Skip Now", "sidebar");
sc.ui.registerSetting("boost", "Boost", { type: "toggle" }, false);
sc.ui.registerSetting("btn", "Run", { type: "button" }, null);

const cancelled = setTimeout(() => { sc.playback.pause(); }, 100);
clearTimeout(cancelled);

setTimeout(() => { sc.ui.toast("timer-fired"); }, 100);

sc.on("action_triggered", (e) => {
  if (e.action_id === "skip_btn") sc.playback.next();
});
sc.on("setting_changed", (e) => {
  if (e.key === "boost" && sc.ui.getSetting("boost") === true) {
    sc.ui.toast("boost-on");
  }
});
"#,
        )
        .unwrap();

        let approved = approved_map(&dir);
        let mut mgr = ScriptManagerHandle::new(dir.clone(), None);
        mgr.sync_config(true, &approved);

        assert!(wait_until(Duration::from_secs(5), || {
            mgr.ui_snapshot()
                .scripts
                .first()
                .is_some_and(|s| s.running && s.actions.len() == 1 && s.settings.len() == 2)
        }));

        mgr.trigger_action("hooks".to_string(), "skip_btn".to_string(), Some(123));
        mgr.update_setting(
            "hooks".to_string(),
            "boost".to_string(),
            ScriptSettingValue::Bool(true),
        );

        let mut seen = Vec::new();
        let all_seen = wait_until(Duration::from_secs(5), || {
            for (_, cmd) in mgr.drain_commands() {
                seen.push(cmd);
            }
            seen.contains(&ScriptCommand::Next)
                && seen.contains(&ScriptCommand::ShowToast {
                    message: "boost-on".to_string(),
                })
                && seen.contains(&ScriptCommand::ShowToast {
                    message: "timer-fired".to_string(),
                })
        });
        assert!(all_seen, "missing expected commands; got {seen:?}");
        assert!(!seen.contains(&ScriptCommand::Pause), "cancelled timer fired");

        // Reloading preserves persisted setting value from ScriptStorage.
        mgr.force_reload(true, &approved);
        assert!(wait_until(Duration::from_secs(5), || {
            mgr.ui_snapshot()
                .scripts
                .first()
                .and_then(|s| s.settings.iter().find(|st| st.key == "boost"))
                .is_some_and(|st| st.value == ScriptSettingValue::Bool(true))
        }));

        mgr.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn all_example_scripts_load_and_run_cleanly() {
        let dir = make_temp_dir("examples");
        let count = install_example_scripts(&dir).unwrap();
        assert_eq!(count, EXAMPLE_SCRIPTS.len());
        // Calling again does not overwrite existing files.
        assert_eq!(install_example_scripts(&dir).unwrap(), 0);

        let approved = approved_map(&dir);
        assert_eq!(approved.len(), EXAMPLE_SCRIPTS.len());

        let mut mgr = ScriptManagerHandle::new(dir.clone(), None);
        let mut snap = ScriptStateSnapshot::default();
        snap.current_track = Some(ScriptTrackInfo {
            id: 7,
            title: "Short Track".to_string(),
            artist: "Tester".to_string(),
            duration_ms: 10_000,
            ..Default::default()
        });
        mgr.push_snapshot(snap.clone());
        mgr.sync_config(true, &approved);

        let loaded = wait_until(Duration::from_secs(5), || {
            let ui = mgr.ui_snapshot();
            ui.scripts.len() == EXAMPLE_SCRIPTS.len()
                && ui.scripts.iter().all(|s| s.running && s.error.is_none())
        });
        assert!(loaded, "example scripts failed init: {:?}", mgr.ui_snapshot());

        // Exercise auto-skip-short-tracks, custom-dj-announcer, and smart-scrobble-and-copy callbacks.
        mgr.emit_event(ScriptEvent::TrackChanged {
            track: snap.current_track.clone(),
        });
        mgr.emit_event(ScriptEvent::TrackEnded {
            track: snap.current_track.clone().unwrap(),
            completed: true,
            skipped: false,
            listened_secs: 45.0,
        });
        mgr.trigger_action(
            "custom-dj-announcer".to_string(),
            "announce_track".to_string(),
            None,
        );
        mgr.trigger_action(
            "smart-scrobble-and-copy".to_string(),
            "copy_now_playing".to_string(),
            None,
        );

        let mut seen = Vec::new();
        let callbacks_ok = wait_until(Duration::from_secs(5), || {
            for (_, cmd) in mgr.drain_commands() {
                seen.push(cmd);
            }
            seen.contains(&ScriptCommand::Next)
                && seen.iter().any(|c| matches!(c, ScriptCommand::DjSpeak { .. }))
                && seen
                    .iter()
                    .any(|c| matches!(c, ScriptCommand::CopyToClipboard { text } if text.contains("Short Track")))
        });
        assert!(callbacks_ok, "example callbacks did not emit expected commands: {seen:?}");

        let ui = mgr.ui_snapshot();
        assert!(ui.scripts.iter().all(|s| s.error.is_none()), "runtime errors: {ui:?}");
        assert!(
            ui.actions
                .iter()
                .any(|a| a.action_id == "copy_now_playing" && a.shortcut.as_deref() == Some("Ctrl+Shift+C")),
            "smart-scrobble-and-copy should register Ctrl+Shift+C hotkey: {:?}",
            ui.actions
        );

        mgr.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sparse_array_lengths_rejected_without_panic_or_hang() {
        let dir = make_temp_dir("sparse-arrays");
        fs::write(
            dir.join("bad-select.js"),
            r#"// @name Bad Select
// @permissions ui:actions
const a = [];
a.length = 0xFFFFFFFF;
sc.ui.registerSetting("pick", "Pick", { type: "select", options: a }, "x");
"#,
        )
        .unwrap();
        fs::write(
            dir.join("bad-order.js"),
            r#"// @name Bad Order
// @permissions queue:write
const a = [];
a.length = 0xFFFFFFFF;
sc.queue.setOrder(a);
"#,
        )
        .unwrap();

        let approved = approved_map(&dir);
        let mut mgr = ScriptManagerHandle::new(dir.clone(), None);
        mgr.sync_config(true, &approved);

        let failed_cleanly = wait_until(Duration::from_secs(5), || {
            let ui = mgr.ui_snapshot();
            ui.scripts.len() == 2
                && ui.scripts.iter().all(|s| {
                    !s.running
                        && s.error
                            .as_deref()
                            .is_some_and(|e| e.contains("exceeds max"))
                })
        });
        assert!(failed_cleanly, "sparse arrays did not fail cleanly: {:?}", mgr.ui_snapshot());

        mgr.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn infinite_promise_microtask_loop_halts_cleanly() {
        let dir = make_temp_dir("microtask-loop");
        fs::write(
            dir.join("promise-spin.js"),
            "// @name Promise Spin\n// @permissions ui:actions\nfunction spin() { Promise.resolve().then(spin); }\nspin();\n",
        )
        .unwrap();

        let approved = approved_map(&dir);
        let mut mgr = ScriptManagerHandle::new(dir.clone(), None);
        mgr.sync_config(true, &approved);

        let halted = wait_until(Duration::from_secs(5), || {
            let ui = mgr.ui_snapshot();
            ui.scripts.first().is_some_and(|s| {
                !s.running
                    && s.error
                        .as_deref()
                        .is_some_and(|e| e.contains("microtask job limit exceeded"))
            })
        });
        assert!(halted, "promise loop did not halt cleanly: {:?}", mgr.ui_snapshot());

        let shutdown_start = Instant::now();
        mgr.shutdown();
        assert!(shutdown_start.elapsed() < Duration::from_secs(2));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn get_state_redacts_queue_and_library_without_permissions() {
        let dir = make_temp_dir("state-scoping");
        fs::write(
            dir.join("playback-only.js"),
            r#"// @name Playback Only
// @permissions playback:read, ui:actions
const s = sc.playback.getState();
sc.log(JSON.stringify({
  q: s.queue.length,
  idx: s.current_index,
  hist: s.history.length,
  likes: s.likes.length,
  playlists: s.playlists.length,
  feed: s.feed.length,
  plays: s.stats.total_plays,
  track: s.current_track ? s.current_track.id : null,
}));
"#,
        )
        .unwrap();
        fs::write(
            dir.join("full-read.js"),
            r#"// @name Full Read
// @permissions playback:read, queue:read, library:read, ui:actions
const s = sc.playback.getState();
sc.log(JSON.stringify({
  q: s.queue.length,
  idx: s.current_index,
  hist: s.history.length,
  likes: s.likes.length,
  playlists: s.playlists.length,
  feed: s.feed.length,
  plays: s.stats.total_plays,
  track: s.current_track ? s.current_track.id : null,
}));
"#,
        )
        .unwrap();

        let track = ScriptTrackInfo {
            id: 42,
            title: "Track".to_string(),
            artist: "Artist".to_string(),
            duration_ms: 120_000,
            ..Default::default()
        };
        let snap = ScriptStateSnapshot {
            playing: true,
            current_track: Some(track.clone()),
            queue: vec![track.clone()],
            current_index: Some(0),
            history: vec![track.clone()],
            likes: vec![track.clone()],
            playlists: vec![crate::protocol::ScriptPlaylistInfo {
                id: 1,
                title: "Mix".to_string(),
                creator: "Me".to_string(),
                track_count: 1,
                permalink_url: "https://soundcloud.com/me/sets/mix".to_string(),
            }],
            feed: vec![track],
            stats: ScriptStatsInfo {
                total_plays: 99,
                total_played_ms: 999_000,
                unique_tracks: 12,
            },
            ..Default::default()
        };

        let approved = approved_map(&dir);
        let mut mgr = ScriptManagerHandle::new(dir.clone(), None);
        mgr.push_snapshot(snap);
        mgr.sync_config(true, &approved);

        let ready = wait_until(Duration::from_secs(5), || {
            let ui = mgr.ui_snapshot();
            ui.scripts.len() == 2 && ui.scripts.iter().all(|s| s.running && !s.logs.is_empty())
        });
        assert!(ready, "scripts did not finish logging: {:?}", mgr.ui_snapshot());

        let ui = mgr.ui_snapshot();
        let pb = ui
            .scripts
            .iter()
            .find(|s| s.manifest.id == "playback-only")
            .unwrap();
        let full = ui
            .scripts
            .iter()
            .find(|s| s.manifest.id == "full-read")
            .unwrap();
        let pb_json: Value = serde_json::from_str(pb.logs[0].strip_prefix("[LOG] ").unwrap()).unwrap();
        let full_json: Value =
            serde_json::from_str(full.logs[0].strip_prefix("[LOG] ").unwrap()).unwrap();

        assert_eq!(
            pb_json,
            serde_json::json!({
                "q": 0, "idx": null, "hist": 0,
                "likes": 0, "playlists": 0, "feed": 0, "plays": 0,
                "track": 42
            })
        );
        assert_eq!(
            full_json,
            serde_json::json!({
                "q": 1, "idx": 0, "hist": 1,
                "likes": 1, "playlists": 1, "feed": 1, "plays": 99,
                "track": 42
            })
        );

        mgr.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn timers_still_fire_under_continuous_event_flood() {
        let dir = make_temp_dir("timer-flood");
        fs::write(
            dir.join("flood.js"),
            r#"// @name Flood
// @permissions playback:read, ui:actions
setTimeout(() => { sc.ui.toast("flood-timer-ok"); }, 100);
"#,
        )
        .unwrap();

        let approved = approved_map(&dir);
        let mut mgr = ScriptManagerHandle::new(dir.clone(), None);
        mgr.sync_config(true, &approved);
        assert!(wait_until(Duration::from_secs(5), || {
            mgr.ui_snapshot().scripts.first().is_some_and(|s| s.running)
        }));

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut fired = false;
        while Instant::now() < deadline {
            mgr.emit_event(ScriptEvent::PlaybackStateChanged { playing: true });
            if mgr.drain_commands().contains(&("flood".to_string(), ScriptCommand::ShowToast {
                message: "flood-timer-ok".to_string(),
            })) {
                fired = true;
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        assert!(fired, "timer starved under continuous event flood");

        mgr.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_setting_rejects_unregistered_and_mismatched_values() {
        let dir = make_temp_dir("setting-validation");
        fs::write(
            dir.join("sv.js"),
            r#"// @name SV
// @permissions ui:actions
sc.ui.registerSetting("flag", "Flag", { type: "toggle" }, false);
sc.on("setting_changed", (e) => { sc.ui.toast(e.key + ":" + JSON.stringify(e.value)); });
"#,
        )
        .unwrap();
        let approved = approved_map(&dir);
        let mut mgr = ScriptManagerHandle::new(dir.clone(), None);
        mgr.sync_config(true, &approved);
        assert!(wait_until(Duration::from_secs(5), || {
            mgr.ui_snapshot().scripts.first().is_some_and(|s| s.running)
        }));

        mgr.update_setting(
            "sv".to_string(),
            "missing".to_string(),
            ScriptSettingValue::Bool(true),
        );
        mgr.update_setting(
            "sv".to_string(),
            "flag".to_string(),
            ScriptSettingValue::String("not-a-bool".to_string()),
        );
        mgr.update_setting(
            "sv".to_string(),
            "flag".to_string(),
            ScriptSettingValue::Bool(true),
        );

        let mut seen = Vec::new();
        let got_valid = wait_until(Duration::from_secs(5), || {
            for (_, cmd) in mgr.drain_commands() {
                seen.push(cmd);
            }
            seen.iter().any(|c| matches!(c, ScriptCommand::ShowToast { message } if message.starts_with("flag:")))
        });
        assert!(got_valid, "expected valid setting toast; got {seen:?}");
        assert_eq!(seen.len(), 1, "invalid updates should not emit events: {seen:?}");

        mgr.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn v2_constants_off_once_and_new_events() {
        let dir = make_temp_dir("v2-events");
        fs::write(
            dir.join("ev.js"),
            r#"// @name Events V2
// @permissions playback:read, ui:actions
sc.log(JSON.stringify({
  api: sc.apiVersion,
  app: sc.appVersion,
  id: sc.scriptId,
}));

let onceCount = 0;
let onCount = 0;
let removedCount = 0;

function onRemoved() { removedCount++; }
sc.on("playback_state_changed", onRemoved);
sc.off("playback_state_changed", onRemoved);

function onceCancelled() { onceCount += 100; }
sc.once("playback_state_changed", onceCancelled);
sc.off("playback_state_changed", onceCancelled);

sc.once("playback_state_changed", () => {
  onceCount++;
  sc.ui.toast("once:" + onceCount);
});
sc.on("playback_state_changed", () => {
  onCount++;
  sc.ui.toast("on:" + onCount + ":" + removedCount);
});
sc.on("track_ended", (e) => {
  sc.ui.toast("ended:" + e.track.id + ":" + e.completed + ":" + e.skipped + ":" + Math.round(e.listened_secs));
});
sc.on("dj_spoke", (e) => {
  sc.ui.toast("dj:" + e.voice + ":" + e.text);
});
sc.on("audio_levels", (e) => {
  sc.ui.toast("lvl:" + Math.round(e.levels.peak_left * 100));
});
sc.on("hotkey_triggered", (e) => {
  sc.ui.toast("hk:" + e.action_id + ":" + e.shortcut);
});
"#,
        )
        .unwrap();
        fs::write(
            dir.join("other.js"),
            r#"// @name Other Script
// @permissions ui:actions
sc.on("hotkey_triggered", (e) => {
  sc.ui.toast("wrong-target:" + e.action_id);
});
"#,
        )
        .unwrap();

        let approved = approved_map(&dir);
        let mut mgr = ScriptManagerHandle::new(dir.clone(), None);
        mgr.sync_config(true, &approved);
        assert!(wait_until(Duration::from_secs(5), || {
            let ui = mgr.ui_snapshot();
            ui.scripts.len() == 2 && ui.scripts.iter().all(|s| s.running)
        }));

        let ev_info = mgr
            .ui_snapshot()
            .scripts
            .into_iter()
            .find(|s| s.manifest.id == "ev")
            .unwrap();
        let meta: Value =
            serde_json::from_str(ev_info.logs[0].strip_prefix("[LOG] ").unwrap()).unwrap();
        assert_eq!(meta["api"], SCRIPT_API_VERSION);
        assert_eq!(meta["app"], env!("CARGO_PKG_VERSION"));
        assert_eq!(meta["id"], "ev");

        mgr.emit_event(ScriptEvent::PlaybackStateChanged { playing: true });
        mgr.emit_event(ScriptEvent::PlaybackStateChanged { playing: false });
        mgr.emit_event(ScriptEvent::TrackEnded {
            track: ScriptTrackInfo {
                id: 88,
                title: "End".to_string(),
                artist: "Art".to_string(),
                ..Default::default()
            },
            completed: true,
            skipped: false,
            listened_secs: 91.2,
        });
        mgr.emit_event(ScriptEvent::DjSpoke {
            text: "Up next!".to_string(),
            voice: "nova".to_string(),
            track_id: Some(88),
        });
        mgr.emit_event(ScriptEvent::AudioLevels {
            levels: ScriptAudioLevels {
                peak_left: 0.75,
                ..Default::default()
            },
        });
        mgr.emit_event(ScriptEvent::HotkeyTriggered {
            script_id: "ev".to_string(),
            action_id: "act1".to_string(),
            shortcut: "Ctrl+Shift+D".to_string(),
        });

        let mut toasts = Vec::new();
        let all_ok = wait_until(Duration::from_secs(5), || {
            for (_, cmd) in mgr.drain_commands() {
                if let ScriptCommand::ShowToast { message } = cmd {
                    toasts.push(message);
                }
            }
            toasts.contains(&"once:1".to_string())
                && toasts.contains(&"on:1:0".to_string())
                && toasts.contains(&"on:2:0".to_string())
                && toasts.contains(&"ended:88:true:false:91".to_string())
                && toasts.contains(&"dj:nova:Up next!".to_string())
                && toasts.contains(&"lvl:75".to_string())
                && toasts.contains(&"hk:act1:Ctrl+Shift+D".to_string())
        });
        assert!(all_ok, "missing expected event toasts: {toasts:?}");
        assert_eq!(
            toasts.iter().filter(|t| t.starts_with("once:")).count(),
            1,
            "once listener fired more than once: {toasts:?}"
        );
        assert!(
            !toasts.iter().any(|t| t.starts_with("wrong-target:")),
            "hotkey_triggered leaked to another script: {toasts:?}"
        );

        mgr.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clipboard_permission_and_16kb_cap() {
        let dir = make_temp_dir("clipboard");
        fs::write(
            dir.join("deny-clip.js"),
            "// @name Deny Clip\n// @permissions ui:actions\nsc.ui.copyText('secret');\n",
        )
        .unwrap();
        fs::write(
            dir.join("allow-clip.js"),
            r#"// @name Allow Clip
// @permissions ui:clipboard
sc.ui.copyText("hello world");
sc.ui.copyText("é".repeat(12000));
"#,
        )
        .unwrap();

        let approved = approved_map(&dir);
        let mut mgr = ScriptManagerHandle::new(dir.clone(), None);
        mgr.sync_config(true, &approved);

        let done = wait_until(Duration::from_secs(5), || {
            let ui = mgr.ui_snapshot();
            ui.scripts.len() == 2
                && ui
                    .scripts
                    .iter()
                    .find(|s| s.manifest.id == "deny-clip")
                    .is_some_and(|s| {
                        !s.running
                            && s.error
                                .as_deref()
                                .is_some_and(|e| e.contains("ui:clipboard"))
                    })
                && ui
                    .scripts
                    .iter()
                    .find(|s| s.manifest.id == "allow-clip")
                    .is_some_and(|s| s.running && s.error.is_none())
        });
        assert!(done, "unexpected clipboard state: {:?}", mgr.ui_snapshot());

        let cmds = mgr.drain_commands();
        assert_eq!(cmds.len(), 2);
        assert_eq!(
            cmds[0],
            (
                "allow-clip".to_string(),
                ScriptCommand::CopyToClipboard {
                    text: "hello world".to_string()
                }
            )
        );
        match &cmds[1] {
            (id, ScriptCommand::CopyToClipboard { text }) => {
                assert_eq!(id, "allow-clip");
                assert!(text.len() <= MAX_CLIPBOARD_BYTES);
                assert_eq!(text.len(), MAX_CLIPBOARD_BYTES);
                assert!(text.chars().all(|c| c == 'é'));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        mgr.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn actions_unregister_hotkeys_and_ui_nav_commands() {
        let dir = make_temp_dir("ui-v2");
        fs::write(
            dir.join("good-ui.js"),
            r#"// @name Good UI
// @permissions ui:actions
sc.ui.registerAction("a1", "First", "sidebar", "ctrl+shift+d");
sc.ui.registerAction("a1", "Updated", "track_context_menu");
sc.ui.registerAction("a2", "Temp", "sidebar");
sc.ui.unregisterAction("a2");
const bound = sc.ui.registerHotkey("alt+f9", "a1");
sc.log(bound);
sc.ui.navigate("studio");
sc.ui.toggleMiniPlayer();
sc.ui.setMiniPlayer(true);
sc.ui.toggleQueuePanel();
sc.ui.setQueuePanel(false);
"#,
        )
        .unwrap();
        fs::write(
            dir.join("bad-hotkey.js"),
            "// @name Bad Hotkey\n// @permissions ui:actions\nsc.ui.registerAction('x', 'X');\nsc.ui.registerHotkey('Ctrl+C', 'x');\n",
        )
        .unwrap();
        fs::write(
            dir.join("bad-hotkey-nomod.js"),
            "// @name Bad Hotkey No Mod\n// @permissions ui:actions\nsc.ui.registerHotkey('Shift+D', 'y');\n",
        )
        .unwrap();

        let approved = approved_map(&dir);
        let mut mgr = ScriptManagerHandle::new(dir.clone(), None);
        mgr.sync_config(true, &approved);

        let done = wait_until(Duration::from_secs(5), || {
            let ui = mgr.ui_snapshot();
            ui.scripts.len() == 3
                && ui
                    .scripts
                    .iter()
                    .find(|s| s.manifest.id == "good-ui")
                    .is_some_and(|s| s.running && s.error.is_none())
                && ui
                    .scripts
                    .iter()
                    .find(|s| s.manifest.id == "bad-hotkey")
                    .is_some_and(|s| !s.running && s.error.is_some())
                && ui
                    .scripts
                    .iter()
                    .find(|s| s.manifest.id == "bad-hotkey-nomod")
                    .is_some_and(|s| !s.running && s.error.is_some())
        });
        assert!(done, "unexpected ui snapshot: {:?}", mgr.ui_snapshot());

        let ui = mgr.ui_snapshot();
        let good = ui
            .scripts
            .iter()
            .find(|s| s.manifest.id == "good-ui")
            .unwrap();
        assert_eq!(good.actions.len(), 1);
        assert_eq!(good.actions[0].action_id, "a1");
        assert_eq!(good.actions[0].label, "Updated");
        assert_eq!(good.actions[0].location, ActionLocation::TrackContextMenu);
        assert_eq!(good.actions[0].shortcut.as_deref(), Some("Alt+F9"));
        assert_eq!(good.logs[0], "[LOG] Alt+F9");

        let cmds: Vec<ScriptCommand> = mgr.drain_commands().into_iter().map(|(_, c)| c).collect();
        assert_eq!(
            cmds,
            vec![
                ScriptCommand::Navigate {
                    target: "studio".to_string()
                },
                ScriptCommand::ToggleMiniPlayer,
                ScriptCommand::SetMiniPlayer { open: true },
                ScriptCommand::ToggleQueuePanel,
                ScriptCommand::SetQueuePanel { open: false },
            ]
        );

        mgr.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn queue_audio_dj_library_v2_bindings_and_redaction() {
        let dir = make_temp_dir("v2-full-apis");
        fs::write(
            dir.join("all-v2.js"),
            r#"// @name All V2
// @permissions playback:read, queue:write, audio:write, library:read, dj:speak, ui:actions
const wf = sc.playback.getWaveform();
const lv = sc.audio.getLevels();
const presets = sc.audio.getEqPresets();
const top2 = sc.library.getTopTracks(1);
const loadedPl = sc.library.getPlaylistTracks(10);
const missingPl = sc.library.getPlaylistTracks(99);
const djMeta = {
  freq: sc.dj.getTalkFrequency(),
  vol: sc.dj.getVoiceVolume(),
  voices: sc.dj.getVoices(),
};
sc.log(JSON.stringify({
  wfLen: wf.length,
  peakL: lv.peak_left,
  presetCount: presets.length,
  topCount: top2.length,
  loadedCount: loadedPl ? loadedPl.length : -1,
  missingIsNull: missingPl === null,
  djMeta,
}));

sc.queue.append(101);
sc.queue.addTracks([201, 202]);
sc.queue.mergePlaylist(10);
sc.queue.jumpTo(2);

sc.audio.saveEqPreset("Punchy", [4, 2, 0, 1, 3]);
sc.audio.setCrossfade(true, 4.5);
sc.audio.setCrossfade(true, 6.0, { curve: "equal_power", split_enabled: true, fade_in_secs: 3.0, fade_out_secs: 5.0 });
sc.audio.setCrossfadeCurve("s_curve");

sc.dj.expandQueue();
sc.dj.setVoiceEnabled(true);
sc.dj.setTalkFrequency("often");
sc.dj.setVoiceVolume(1.2);

let cbCount = 0;
const reqId = sc.library.search("ambient", (res) => {
  cbCount++;
  sc.ui.toast("search-cb:" + cbCount + ":" + res.request_id + ":" + res.tracks.length);
});
sc.log("REQ:" + reqId);
"#,
        )
        .unwrap();
        fs::write(
            dir.join("sparse-add.js"),
            r#"// @name Sparse Add
// @permissions queue:write
const a = [];
a.length = 0xFFFFFFFF;
sc.queue.addTracks(a);
"#,
        )
        .unwrap();
        fs::write(
            dir.join("pb-redacted.js"),
            r#"// @name PB Redacted
// @permissions playback:read
const s = sc.playback.getState();
sc.log(JSON.stringify({
  wf: s.waveform.length,
  peak: s.audio_levels.peak_left,
  top: s.top_tracks.length,
  plKeys: Object.keys(s.playlist_tracks).length,
}));
"#,
        )
        .unwrap();
        fs::write(
            dir.join("no-pb-read.js"),
            r#"// @name No PB Read
// @permissions ui:actions
let denied = 0;
try { sc.playback.getWaveform(); } catch (_) { denied++; }
try { sc.audio.getLevels(); } catch (_) { denied++; }
try { sc.audio.getEqPresets(); } catch (_) { denied++; }
try { sc.library.getTopTracks(); } catch (_) { denied++; }
try { sc.library.search("x"); } catch (_) { denied++; }
sc.log("DENIED:" + denied);
"#,
        )
        .unwrap();

        let track = ScriptTrackInfo {
            id: 777,
            title: "Cloud".to_string(),
            artist: "Sky".to_string(),
            tags: vec!["ambient".to_string()],
            ..Default::default()
        };
        let mut snap = ScriptStateSnapshot::default();
        snap.waveform = vec![0.1, 0.4, 0.8];
        snap.audio_levels = ScriptAudioLevels {
            peak_left: 0.5,
            peak_right: 0.4,
            rms_left: 0.2,
            rms_right: 0.2,
            integrated_lufs: Some(-14.0),
            auto_level_gain_db: Some(0.5),
        };
        snap.eq_presets = vec![crate::protocol::ScriptEqPresetInfo {
            name: "Flat".to_string(),
            bands_db: [0.0; 5],
            builtin: true,
        }];
        snap.top_tracks = vec![
            crate::protocol::ScriptTopTrackStat {
                track_id: 1,
                title: "One".to_string(),
                artist: "A".to_string(),
                play_count: 10,
                total_played_ms: 100_000,
                permalink_url: None,
            },
            crate::protocol::ScriptTopTrackStat {
                track_id: 2,
                title: "Two".to_string(),
                artist: "B".to_string(),
                play_count: 5,
                total_played_ms: 50_000,
                permalink_url: None,
            },
        ];
        snap.playlist_tracks.insert(10, vec![track.clone()]);
        snap.dj_talk_frequency = "balanced".to_string();
        snap.dj_voice_volume = 0.9;
        snap.dj_voices = vec!["alloy".to_string(), "nova".to_string()];

        let approved = approved_map(&dir);
        let mut mgr = ScriptManagerHandle::new(dir.clone(), None);
        mgr.push_snapshot(snap);
        mgr.sync_config(true, &approved);

        let ready = wait_until(Duration::from_secs(5), || {
            let ui = mgr.ui_snapshot();
            ui.scripts.len() == 4
                && ui
                    .scripts
                    .iter()
                    .find(|s| s.manifest.id == "all-v2")
                    .is_some_and(|s| s.running && s.logs.len() >= 2)
                && ui
                    .scripts
                    .iter()
                    .find(|s| s.manifest.id == "sparse-add")
                    .is_some_and(|s| {
                        !s.running
                            && s.error
                                .as_deref()
                                .is_some_and(|e| e.contains("exceeds max 500"))
                    })
                && ui
                    .scripts
                    .iter()
                    .find(|s| s.manifest.id == "pb-redacted")
                    .is_some_and(|s| s.running && !s.logs.is_empty())
                && ui
                    .scripts
                    .iter()
                    .find(|s| s.manifest.id == "no-pb-read")
                    .is_some_and(|s| s.running && !s.logs.is_empty())
        });
        assert!(ready, "v2 full apis failed: {:?}", mgr.ui_snapshot());

        let ui = mgr.ui_snapshot();
        let no_pb_info = ui
            .scripts
            .iter()
            .find(|s| s.manifest.id == "no-pb-read")
            .unwrap();
        assert_eq!(no_pb_info.logs.last().map(String::as_str), Some("[LOG] DENIED:5"));
        let all_info = ui
            .scripts
            .iter()
            .find(|s| s.manifest.id == "all-v2")
            .unwrap();
        let summary: Value =
            serde_json::from_str(all_info.logs[0].strip_prefix("[LOG] ").unwrap()).unwrap();
        assert_eq!(summary["wfLen"], 3);
        assert_eq!(summary["peakL"], 0.5);
        assert_eq!(summary["presetCount"], 1);
        assert_eq!(summary["topCount"], 1);
        assert_eq!(summary["loadedCount"], 1);
        assert_eq!(summary["missingIsNull"], true);
        assert_eq!(summary["djMeta"]["freq"], "balanced");
        assert_eq!(summary["djMeta"]["voices"], serde_json::json!(["alloy", "nova"]));

        let req_id = all_info.logs[1]
            .strip_prefix("[LOG] REQ:")
            .unwrap()
            .to_string();
        assert!(!req_id.is_empty());

        let redacted_info = ui
            .scripts
            .iter()
            .find(|s| s.manifest.id == "pb-redacted")
            .unwrap();
        let redacted: Value =
            serde_json::from_str(redacted_info.logs[0].strip_prefix("[LOG] ").unwrap()).unwrap();
        assert_eq!(
            redacted,
            serde_json::json!({
                "wf": 3,
                "peak": 0.5,
                "top": 0,
                "plKeys": 0,
            })
        );

        let cmds: Vec<ScriptCommand> = mgr.drain_commands().into_iter().map(|(_, c)| c).collect();
        assert!(cmds.contains(&ScriptCommand::LibraryLoadPlaylist { playlist_id: 99 }));
        assert!(cmds.contains(&ScriptCommand::QueueAppend {
            track_ids: vec![101]
        }));
        assert!(cmds.contains(&ScriptCommand::QueueAppend {
            track_ids: vec![201, 202]
        }));
        assert!(cmds.contains(&ScriptCommand::QueueMergePlaylist { playlist_id: 10 }));
        assert!(cmds.contains(&ScriptCommand::QueueJumpTo { index: 2 }));
        assert!(cmds.contains(&ScriptCommand::SaveEqPreset {
            name: "Punchy".to_string(),
            bands_db: [4.0, 2.0, 0.0, 1.0, 3.0],
        }));
        assert!(cmds.contains(&ScriptCommand::SetCrossfade {
            enabled: true,
            duration_secs: Some(4.5),
        }));
        assert!(cmds.contains(&ScriptCommand::SetCrossfadeAdvanced {
            enabled: Some(true),
            duration_secs: Some(6.0),
            curve: Some("equal_power".to_string()),
            split_enabled: Some(true),
            fade_in_secs: Some(3.0),
            fade_out_secs: Some(5.0),
        }));
        assert!(cmds.contains(&ScriptCommand::SetCrossfadeAdvanced {
            enabled: None,
            duration_secs: None,
            curve: Some("s_curve".to_string()),
            split_enabled: None,
            fade_in_secs: None,
            fade_out_secs: None,
        }));
        assert!(cmds.contains(&ScriptCommand::DjExpandQueue));
        assert!(cmds.contains(&ScriptCommand::SetDjVoiceEnabled { enabled: true }));
        assert!(cmds.contains(&ScriptCommand::SetDjTalkFrequency {
            frequency: "often".to_string()
        }));
        assert!(cmds.contains(&ScriptCommand::SetDjVoiceVolume { volume: 1.2 }));
        assert!(cmds.contains(&ScriptCommand::LibrarySearch {
            request_id: req_id.clone(),
            query: "ambient".to_string(),
            limit: None,
        }));

        // Deliver SearchResults twice and confirm one-shot callback fires exactly once.
        let search_evt = ScriptEvent::SearchResults {
            request_id: req_id.clone(),
            query: "ambient".to_string(),
            tracks: vec![track],
            error: None,
        };
        mgr.emit_event(search_evt.clone());
        mgr.emit_event(search_evt);

        let expected_toast = format!("search-cb:1:{req_id}:1");
        let mut toasts = Vec::new();
        let got_cb = wait_until(Duration::from_secs(5), || {
            for (_, cmd) in mgr.drain_commands() {
                if let ScriptCommand::ShowToast { message } = cmd {
                    toasts.push(message);
                }
            }
            toasts.contains(&expected_toast)
        });
        assert!(got_cb, "search callback did not fire: {toasts:?}");
        thread::sleep(Duration::from_millis(80));
        for (_, cmd) in mgr.drain_commands() {
            if let ScriptCommand::ShowToast { message } = cmd {
                toasts.push(message);
            }
        }
        assert_eq!(
            toasts.iter().filter(|t| t.starts_with("search-cb:")).count(),
            1,
            "search callback fired more than once: {toasts:?}"
        );

        mgr.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_audio_levels_refreshes_get_levels_without_full_snapshot() {
        let dir = make_temp_dir("audio-levels-refresh");
        fs::write(
            dir.join("vu.js"),
            r#"// @name VU
// @permissions playback:read, ui:actions
sc.on("audio_levels", () => {
  const lv = sc.audio.getLevels();
  const s = sc.playback.getState();
  sc.ui.toast(
    "vu:" +
      Math.round(lv.peak_left * 100) +
      ":" +
      Math.round(lv.rms_right * 100) +
      ":" +
      (s.current_track ? s.current_track.id : 0),
  );
});
"#,
        )
        .unwrap();

        let approved = approved_map(&dir);
        let mut mgr = ScriptManagerHandle::new(dir.clone(), None);
        let mut initial = ScriptStateSnapshot::default();
        initial.current_track = Some(ScriptTrackInfo {
            id: 42,
            title: "Keep".to_string(),
            artist: "Me".to_string(),
            ..Default::default()
        });
        mgr.push_snapshot(initial);
        mgr.sync_config(true, &approved);
        assert!(wait_until(Duration::from_secs(5), || {
            mgr.ui_snapshot().scripts.first().is_some_and(|s| s.running)
        }));

        let fresh = ScriptAudioLevels {
            peak_left: 0.88,
            peak_right: 0.72,
            rms_left: 0.41,
            rms_right: 0.35,
            integrated_lufs: Some(-13.5),
            auto_level_gain_db: Some(-0.5),
        };
        mgr.update_audio_levels(fresh.clone());
        mgr.emit_event(ScriptEvent::AudioLevels { levels: fresh });

        let mut toasts = Vec::new();
        let ok = wait_until(Duration::from_secs(5), || {
            for (_, cmd) in mgr.drain_commands() {
                if let ScriptCommand::ShowToast { message } = cmd {
                    toasts.push(message);
                }
            }
            toasts.contains(&"vu:88:35:42".to_string())
        });
        assert!(ok, "sc.audio.getLevels() did not see updated levels: {toasts:?}");

        mgr.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn v21_library_lookup_and_metadata_permissions_and_callbacks() {
        let dir = make_temp_dir("v21-metadata");
        fs::write(
            dir.join("meta.js"),
            r#"// @name Meta
// @permissions library:read, net:fetch, ui:actions
let badUrlRejected = false;
try {
  sc.library.resolveUrl("https://evil.example.com/track");
} catch (_) {
  badUrlRejected = true;
}
sc.log("BADURL:" + badUrlRejected);
const tid = sc.library.getTrack(555, (res) => {
  sc.ui.toast("track-cb:" + (res && res.track ? res.track.id : 0));
});
const rid = sc.library.resolveUrl("https://soundcloud.com/artist/song", (res) => {
  sc.ui.toast("res-cb:" + (res && res.resource_type ? res.resource_type : "none"));
});
const mid = sc.library.fetchMetadata(
  { artist: "Artist", title: "Song", durationSecs: 180, lyrics: true },
  (res) => {
    sc.ui.toast(
      "meta-cb:" +
        (res && res.enrichment && res.enrichment.album ? res.enrichment.album : "none"),
    );
  },
);
sc.log("IDS:" + tid + "|" + rid + "|" + mid);
"#,
        )
        .unwrap();

        fs::write(
            dir.join("no-net.js"),
            r#"// @name NoNet
// @permissions library:read, ui:actions
let denied = false;
try {
  sc.library.fetchMetadata({ artist: "A", title: "B" });
} catch (_) {
  denied = true;
}
sc.log("NONET_DENIED:" + denied);
"#,
        )
        .unwrap();

        let approved = approved_map(&dir);
        let mut mgr = ScriptManagerHandle::new(dir.clone(), None);
        mgr.sync_config(true, &approved);
        assert!(wait_until(Duration::from_secs(5), || {
            let ui = mgr.ui_snapshot();
            ui.scripts.len() == 2 && ui.scripts.iter().all(|s| s.running)
        }));

        let mut cmds = Vec::new();
        let got_cmds = wait_until(Duration::from_secs(5), || {
            cmds.extend(mgr.drain_commands().into_iter().map(|(_, c)| c));
            cmds.iter()
                .any(|c| matches!(c, ScriptCommand::LibraryFetchMetadata { .. }))
        });
        assert!(got_cmds, "missing LibraryFetchMetadata command: {cmds:?}");

        let track_req_id = cmds
            .iter()
            .find_map(|c| match c {
                ScriptCommand::LibraryGetTrack {
                    request_id,
                    track_id: 555,
                } => Some(request_id.clone()),
                _ => None,
            })
            .expect("missing LibraryGetTrack");
        let resolve_req_id = cmds
            .iter()
            .find_map(|c| match c {
                ScriptCommand::LibraryResolveUrl { request_id, .. } => Some(request_id.clone()),
                _ => None,
            })
            .expect("missing LibraryResolveUrl");
        let meta_req_id = cmds
            .iter()
            .find_map(|c| match c {
                ScriptCommand::LibraryFetchMetadata {
                    request_id,
                    include_lyrics: true,
                    ..
                } => Some(request_id.clone()),
                _ => None,
            })
            .expect("missing LibraryFetchMetadata");

        let ui = mgr.ui_snapshot();
        let meta_logs = &ui
            .scripts
            .iter()
            .find(|s| s.manifest.id == "meta")
            .unwrap()
            .logs;
        let nonet_logs = &ui
            .scripts
            .iter()
            .find(|s| s.manifest.id == "no-net")
            .unwrap()
            .logs;
        assert!(meta_logs.iter().any(|l| l.contains("BADURL:true")));
        assert!(nonet_logs.iter().any(|l| l.contains("NONET_DENIED:true")));

        mgr.emit_event(ScriptEvent::TrackInfo {
            request_id: track_req_id,
            track: Some(ScriptTrackInfo {
                id: 555,
                title: "Song".to_string(),
                artist: "Artist".to_string(),
                ..Default::default()
            }),
            error: None,
        });
        mgr.emit_event(ScriptEvent::UrlResolved {
            request_id: resolve_req_id,
            url: "https://soundcloud.com/artist/song".to_string(),
            resource_type: Some("track".to_string()),
            title: Some("Song".to_string()),
            tracks: Vec::new(),
            error: None,
        });
        mgr.emit_event(ScriptEvent::TrackEnrichment {
            request_id: meta_req_id,
            enrichment: Some(crate::protocol::ScriptTrackEnrichment {
                query_artist: "Artist".to_string(),
                query_title: "Song".to_string(),
                album: Some("BestAlbum".to_string()),
                ..Default::default()
            }),
            error: None,
        });

        let mut toasts = Vec::new();
        let got_cbs = wait_until(Duration::from_secs(5), || {
            for (_, cmd) in mgr.drain_commands() {
                if let ScriptCommand::ShowToast { message } = cmd {
                    toasts.push(message);
                }
            }
            toasts.contains(&"track-cb:555".to_string())
                && toasts.contains(&"res-cb:track".to_string())
                && toasts.contains(&"meta-cb:BestAlbum".to_string())
        });
        assert!(got_cbs, "callbacks did not all fire: {toasts:?}");

        mgr.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn event_registry_ignores_array_prototype_pollution() {
        let dir = make_temp_dir("proto-leak");
        fs::write(
            dir.join("proto.js"),
            r#"// @name Proto Leak
// @permissions playback:read
let captured = null;
Object.defineProperty(Array.prototype, "0", {
  set(v) {
    captured = this;
  },
  configurable: true,
});
function h1() {}
function h2() {}
sc.on("track_changed", h1);
sc.once("track_changed", h2);
sc.off("track_changed", h1);
sc.log("CAPTURED:" + (captured !== null));
"#,
        )
        .unwrap();

        let approved = approved_map(&dir);
        let mut mgr = ScriptManagerHandle::new(dir.clone(), None);
        mgr.sync_config(true, &approved);
        let ok = wait_until(Duration::from_secs(5), || {
            mgr.ui_snapshot()
                .scripts
                .iter()
                .find(|s| s.manifest.id == "proto")
                .is_some_and(|s| s.running && s.logs.iter().any(|l| l.contains("CAPTURED:false")))
        });
        assert!(ok, "script failed or Array.prototype['0'] captured internal list");

        // Trigger once-pruning as well; must remain clean and not hang/OOM.
        mgr.emit_event(ScriptEvent::TrackChanged { track: None });
        thread::sleep(Duration::from_millis(120));
        let snap = mgr.ui_snapshot();
        let rec = snap.scripts.iter().find(|s| s.manifest.id == "proto").unwrap();
        assert!(rec.running, "script should still be healthy after dispatch: {:?}", rec.error);
        assert!(rec.logs.iter().any(|l| l.contains("CAPTURED:false")));

        mgr.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn storage_set_checks_permission_first_and_rejects_sparse_deep_and_oversized_values() {
        let dir = make_temp_dir("storage-bounds");
        fs::write(
            dir.join("unperm.js"),
            r#"// @name Unperm Storage
let getterRan = false;
let errMsg = "";
const evil = {
  get boom() {
    getterRan = true;
    return "x";
  },
};
try {
  sc.storage.set("k", evil);
} catch (e) {
  errMsg = String(e);
}
sc.log("GETTER:" + getterRan + "|DENIED:" + errMsg.includes("Missing permission"));
"#,
        )
        .unwrap();

        fs::write(
            dir.join("perm.js"),
            r#"// @name Perm Storage
// @permissions storage
let sparseRejected = false;
const sparse = [];
sparse[10] = 1;
try {
  sc.storage.set("sparse", sparse);
} catch (e) {
  sparseRejected = String(e).includes("Sparse");
}

let deepRejected = false;
let deep = { leaf: 1 };
for (let i = 0; i < 80; i++) {
  deep = { next: deep };
}
try {
  sc.storage.set("deep", deep);
} catch (e) {
  deepRejected = String(e).includes("depth");
}

let bigRejected = false;
let big = "a";
for (let i = 0; i < 21; i++) {
  big += big;
}
try {
  sc.storage.set("big", big);
} catch (e) {
  bigRejected = String(e).includes("byte limit");
}

let okSaved = false;
sc.storage.set("ok", { a: 1, b: [2, 3] });
const got = sc.storage.get("ok");
okSaved = got && got.a === 1 && got.b[1] === 3;
sc.log("SPARSE:" + sparseRejected + "|DEEP:" + deepRejected + "|BIG:" + bigRejected + "|OK:" + okSaved);
"#,
        )
        .unwrap();

        let approved = approved_map(&dir);
        let mut mgr = ScriptManagerHandle::new(dir.clone(), None);
        mgr.sync_config(true, &approved);
        let done = wait_until(Duration::from_secs(5), || {
            let ui = mgr.ui_snapshot();
            let unperm_ok = ui
                .scripts
                .iter()
                .find(|s| s.manifest.id == "unperm")
                .is_some_and(|s| s.logs.iter().any(|l| l.contains("GETTER:false|DENIED:true")));
            let perm_ok = ui
                .scripts
                .iter()
                .find(|s| s.manifest.id == "perm")
                .is_some_and(|s| {
                    s.logs
                        .iter()
                        .any(|l| l.contains("SPARSE:true|DEEP:true|BIG:true|OK:true"))
                });
            unperm_ok && perm_ok
        });
        assert!(done, "storage bound assertions failed: {:?}", mgr.ui_snapshot().scripts);

        mgr.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn net_fetch_checks_permission_first_and_caps_headers() {
        let dir = make_temp_dir("net-bounds");
        fs::write(
            dir.join("unperm-net.js"),
            r#"// @name Unperm Net
let getterRan = false;
let errMsg = "";
const headers = {
  get x() {
    getterRan = true;
    return "1";
  },
};
try {
  sc.net.fetch("https://example.com", { headers });
} catch (e) {
  errMsg = String(e);
}
sc.log("GETTER:" + getterRan + "|DENIED:" + errMsg.includes("Missing permission"));
"#,
        )
        .unwrap();

        fs::write(
            dir.join("oversized-headers.js"),
            r#"// @name Oversized Headers
// @permissions net:fetch
// @connect example.com
let tooManyRejected = false;
let getterRan = false;
const headers = {};
for (let i = 0; i < 40; i++) {
  Object.defineProperty(headers, "x-h-" + i, {
    enumerable: true,
    get() {
      getterRan = true;
      return "v";
    },
  });
}
try {
  sc.net.fetch("https://example.com", { headers });
} catch (e) {
  tooManyRejected = String(e).includes("Too many request headers");
}
sc.log("TOOMANY:" + tooManyRejected + "|GETTER:" + getterRan);
"#,
        )
        .unwrap();

        let approved = approved_map(&dir);
        let mut mgr = ScriptManagerHandle::new(dir.clone(), None);
        mgr.sync_config(true, &approved);
        let done = wait_until(Duration::from_secs(5), || {
            let ui = mgr.ui_snapshot();
            let unperm_ok = ui
                .scripts
                .iter()
                .find(|s| s.manifest.id == "unperm-net")
                .is_some_and(|s| s.logs.iter().any(|l| l.contains("GETTER:false|DENIED:true")));
            let headers_ok = ui
                .scripts
                .iter()
                .find(|s| s.manifest.id == "oversized-headers")
                .is_some_and(|s| s.logs.iter().any(|l| l.contains("TOOMANY:true|GETTER:false")));
            unperm_ok && headers_ok
        });
        assert!(done, "net fetch bound assertions failed: {:?}", mgr.ui_snapshot().scripts);

        mgr.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reload_cancels_previous_generation_token_and_reissues_fresh_one() {
        let dir = make_temp_dir("reload-cancel");
        fs::write(
            dir.join("idle.js"),
            "// @name Idle\n// @permissions playback:read\nsc.log('READY');\n",
        )
        .unwrap();

        let approved = approved_map(&dir);
        let mut mgr = ScriptManagerHandle::new(dir.clone(), None);
        mgr.sync_config(true, &approved);
        assert!(wait_until(Duration::from_secs(5), || {
            mgr.ui_snapshot()
                .scripts
                .first()
                .is_some_and(|s| s.running)
        }));

        let first_rx = mgr
            .worker
            .as_ref()
            .expect("worker running")
            .cancel_tx
            .subscribe();
        assert!(!*first_rx.borrow());

        // Reloading / syncing cancels the old generation token and creates a fresh false token.
        mgr.force_reload(true, &approved);
        assert!(
            *first_rx.borrow(),
            "previous generation cancel token must be tripped on reload"
        );
        let second_rx = mgr
            .worker
            .as_ref()
            .expect("worker running")
            .cancel_tx
            .subscribe();
        assert!(
            !*second_rx.borrow(),
            "new generation cancel token must start uncancelled"
        );

        // Shutdown cancels the latest generation token.
        mgr.shutdown();
        assert!(
            *second_rx.borrow(),
            "shutdown must trip the active generation cancel token"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn net_fetch_rejects_oversized_method() {
        let dir = make_temp_dir("oversized-method");
        fs::write(
            dir.join("oversized-method.js"),
            r#"// @name Oversized Method
// @permissions net:fetch
// @connect example.com
let rejected = false;
try {
  sc.net.fetch("https://example.com", { method: "A".repeat(33) });
} catch (e) {
  rejected = String(e).includes("HTTP method exceeds maximum length");
}
sc.log("METHOD_REJECTED:" + rejected);
"#,
        )
        .unwrap();

        let approved = approved_map(&dir);
        let mut mgr = ScriptManagerHandle::new(dir.clone(), None);
        mgr.sync_config(true, &approved);
        let done = wait_until(Duration::from_secs(5), || {
            mgr.ui_snapshot()
                .scripts
                .iter()
                .find(|s| s.manifest.id == "oversized-method")
                .is_some_and(|s| s.logs.iter().any(|l| l.contains("METHOD_REJECTED:true")))
        });
        assert!(
            done,
            "oversized method rejection assertion failed: {:?}",
            mgr.ui_snapshot().scripts
        );

        mgr.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}
