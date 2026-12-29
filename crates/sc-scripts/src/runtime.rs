use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use boa_engine::context::ContextBuilder;
use boa_engine::gc::{Finalize, Trace};
use boa_engine::job::{Job, JobExecutor};
use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::JsArray;
use boa_engine::property::Attribute;
use boa_engine::{
    Context, JsArgs, JsError, JsNativeError, JsObject, JsResult, JsValue, NativeFunction, Source,
    js_string,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::net::{FetchOptions, NetClient};
use crate::protocol::{
    ActionLocation, ScriptActionSpec, ScriptCommand, ScriptEvent, ScriptManagerUiSnapshot,
    ScriptManifest, ScriptPermission, ScriptRuntimeInfo, ScriptSettingKind, ScriptSettingSpec,
    ScriptSettingValue, ScriptStateSnapshot, ScriptStatsInfo, parse_manifest, sanitize_script_id,
};
use crate::spec::EXAMPLE_SCRIPTS;
use crate::storage::{MAX_SCRIPT_ID_LEN, ScriptStorage};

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
const MAX_LISTENERS_PER_EVENT: usize = 64;
const MAX_JOBS_PER_TURN: usize = 1_000;
const MAX_QUEUED_JOBS: usize = 2_000;
const MAX_LOG_LINE_CHARS: usize = 512;
const VM_TICK_INTERVAL: Duration = Duration::from_millis(50);
const SETTING_STORAGE_PREFIX: &str = "__setting:";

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
                return Err(err);
            }
        }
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

struct WorkerHandle {
    tx: Sender<VmMsg>,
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
            let _ = worker.tx.send(VmMsg::SetRtHandle(rt_handle));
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
            let (tx, rx) = mpsc::channel();
            let (cancel_tx, cancel_rx) = watch::channel(false);
            let scripts_dir = self.scripts_dir.clone();
            let rt_handle = self.rt_handle.clone();
            let shared = Arc::clone(&self.shared);
            let join = thread::Builder::new()
                .name("sc-scripts-vm".to_string())
                .spawn(move || run_vm_thread(scripts_dir, rt_handle, shared, rx, cancel_rx))
                .ok();
            if let Some(join) = join {
                self.worker = Some(WorkerHandle {
                    tx,
                    cancel_tx,
                    join: Some(join),
                });
            } else {
                return;
            }
        }

        if let Some(worker) = &self.worker {
            let _ = worker.tx.send(VmMsg::SyncConfig {
                enabled_scripts: enabled_scripts.clone(),
                force_reload,
            });
        }
    }

    pub fn push_snapshot(&self, snapshot: ScriptStateSnapshot) {
        let mut bridge = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        bridge.latest_snapshot = snapshot;
    }

    pub fn emit_event(&self, event: ScriptEvent) {
        if let Some(worker) = &self.worker {
            let _ = worker.tx.send(VmMsg::Event(event));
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
            let _ = worker.tx.send(VmMsg::TriggerAction {
                script_id,
                action_id,
                track_id,
            });
        }
    }

    pub fn update_setting(&self, script_id: String, key: String, value: ScriptSettingValue) {
        if let Some(worker) = &self.worker {
            let _ = worker.tx.send(VmMsg::UpdateSetting {
                script_id,
                key,
                value,
            });
        }
    }

    pub fn shutdown(&mut self) {
        if let Some(mut worker) = self.worker.take() {
            let _ = worker.cancel_tx.send(true);
            let _ = worker.tx.send(VmMsg::Shutdown);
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
    }

    fn push_error(&mut self, message: impl Into<String>) {
        let msg = truncate_chars(&message.into(), MAX_LOG_LINE_CHARS);
        self.push_log("[ERROR] ", &msg);
        self.error = Some(msg);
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
}

impl Finalize for CallbackRegistry {}

// SAFETY: Every field is traced directly; HostHandle contains zero GC-managed boa_gc objects.
unsafe impl Trace for CallbackRegistry {
    boa_engine::gc::custom_trace!(this, mark, {
        mark(&this.handlers);
        mark(&this.timers);
    });
}

#[derive(Clone)]
struct JsonBody(String);

impl Finalize for JsonBody {}

// SAFETY: JsonBody contains only a plain Rust String with no GC-managed references.
unsafe impl Trace for JsonBody {
    boa_engine::gc::custom_trace!(this, _mark, {
        let _ = this;
    });
}

struct ActiveScript {
    context: Context,
    host: HostHandle,
    handlers_obj: JsObject,
    timers_obj: JsObject,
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
        let (event_name, required_perm) = match event {
            ScriptEvent::TrackChanged { .. } => ("track_changed", ScriptPermission::PlaybackRead),
            ScriptEvent::PlaybackStateChanged { .. } => {
                ("playback_state_changed", ScriptPermission::PlaybackRead)
            }
            ScriptEvent::TrackProgress { .. } => ("track_progress", ScriptPermission::PlaybackRead),
            ScriptEvent::QueueChanged { .. } => ("queue_changed", ScriptPermission::QueueRead),
            ScriptEvent::VolumeChanged { .. } => ("volume_changed", ScriptPermission::PlaybackRead),
            ScriptEvent::AudioSettingsChanged { .. } => {
                ("audio_settings_changed", ScriptPermission::PlaybackRead)
            }
            ScriptEvent::ThemeChanged { .. } => ("theme_changed", ScriptPermission::PlaybackRead),
            ScriptEvent::ActionTriggered { .. } => ("action_triggered", ScriptPermission::UiActions),
            ScriptEvent::SettingChanged { .. } => ("setting_changed", ScriptPermission::UiActions),
        };
        if !self.host.0.borrow().has_permission(required_perm) {
            return;
        }

        let handlers = self.collect_handlers(event_name);
        if handlers.is_empty() {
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

        for handler in handlers {
            if let Err(err) = handler.call(&JsValue::undefined(), &[payload.clone()], &mut self.context)
            {
                self.record_js_error(&format!("event '{event_name}'"), &err);
            }
        }
        self.flush_jobs();
    }

    fn collect_handlers(&mut self, event_name: &str) -> Vec<JsObject> {
        let key = js_string!(event_name);
        let Ok(val) = self.handlers_obj.get(key, &mut self.context) else {
            return Vec::new();
        };
        let Some(obj) = val.as_object() else {
            return Vec::new();
        };
        let Ok(arr) = JsArray::from_object(obj.clone()) else {
            return Vec::new();
        };
        let Ok(len) = arr.length(&mut self.context) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(len as usize);
        for i in 0..len {
            if let Ok(item) = arr.get(i, &mut self.context)
                && let Some(func) = item.as_object()
                && func.is_callable()
            {
                out.push(func.clone());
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
    rx: mpsc::Receiver<VmMsg>,
    cancel_rx: watch::Receiver<bool>,
) {
    let storage = Rc::new(RefCell::new(ScriptStorage::new(&scripts_dir)));
    let net = Rc::new(NetClient::new());
    let rt_cell = Rc::new(RefCell::new(rt_handle));

    let mut records: BTreeMap<String, ScriptRecord> = BTreeMap::new();
    let mut next_timer_tick = Instant::now() + VM_TICK_INTERVAL;

    loop {
        let wait = next_timer_tick.saturating_duration_since(Instant::now());
        match rx.recv_timeout(wait) {
            Ok(VmMsg::Shutdown) => break,
            Ok(VmMsg::SetRtHandle(handle)) => {
                *rt_cell.borrow_mut() = Some(handle);
            }
            Ok(VmMsg::SyncConfig {
                enabled_scripts,
                force_reload,
            }) => {
                sync_scripts(
                    &scripts_dir,
                    &enabled_scripts,
                    force_reload,
                    &mut records,
                    &shared,
                    &storage,
                    &net,
                    &rt_cell,
                    &cancel_rx,
                );
                flush_ui_snapshot(&shared, &records);
            }
            Ok(VmMsg::Event(event)) => {
                match &event {
                    ScriptEvent::ActionTriggered { script_id, .. }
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
                flush_ui_snapshot(&shared, &records);
            }
            Ok(VmMsg::TriggerAction {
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
                flush_ui_snapshot(&shared, &records);
            }
            Ok(VmMsg::UpdateSetting {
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
                flush_ui_snapshot(&shared, &records);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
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
            if any_changed {
                flush_ui_snapshot(&shared, &records);
            }
            next_timer_tick = now + VM_TICK_INTERVAL;
        }
    }

    records.clear();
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
) {
    let discovered = discover_scripts(scripts_dir);
    let mut next_records: BTreeMap<String, ScriptRecord> = BTreeMap::new();

    for manifest in discovered {
        let approved_fp = enabled_scripts.get(&manifest.id);
        let (enabled, needs_reapproval) = match approved_fp {
            Some(fp) if fp == &manifest.permissions_fingerprint => (true, false),
            Some(_) => (false, true),
            None => (false, false),
        };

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

        let source = match read_script_file_bounded(&manifest.file_path) {
            Ok(s) => s,
            Err(err_msg) => {
                let failed = build_failed_script(
                    manifest.clone(),
                    shared,
                    storage,
                    net,
                    rt_handle,
                    cancel_rx,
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

        let source_hash = sha256_hex(source.as_bytes());
        if !force_reload
            && let Some(existing) = records.remove(&manifest.id)
            && existing.enabled
            && existing.manifest.permissions_fingerprint == manifest.permissions_fingerprint
            && existing
                .active
                .as_ref()
                .is_some_and(|a| a.source_hash == source_hash)
        {
            next_records.insert(manifest.id.clone(), existing);
            continue;
        }

        let active = load_active_script(
            manifest.clone(),
            &source,
            source_hash,
            shared,
            storage,
            net,
            rt_handle,
            cancel_rx,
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

fn build_failed_script(
    manifest: ScriptManifest,
    shared: &Arc<Mutex<SharedBridge>>,
    storage: &Rc<RefCell<ScriptStorage>>,
    net: &Rc<NetClient>,
    rt_handle: &Rc<RefCell<Option<tokio::runtime::Handle>>>,
    cancel_rx: &watch::Receiver<bool>,
    error_message: &str,
) -> ActiveScript {
    let mut context = new_sandbox_context().unwrap_or_default();
    apply_runtime_limits(&mut context);
    let handlers_obj = JsObject::with_null_proto();
    let timers_obj = JsObject::with_null_proto();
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
    })));
    host.0.borrow_mut().push_error(error_message);
    ActiveScript {
        context,
        host,
        handlers_obj,
        timers_obj,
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
    })));
    if let Some(err) = storage_load_err {
        host.0
            .borrow_mut()
            .push_error(format!("Failed to load script storage: {err}"));
    }

    let handlers_obj = JsObject::with_null_proto();
    let timers_obj = JsObject::with_null_proto();
    let registry = CallbackRegistry {
        host: host.clone(),
        handlers: handlers_obj.clone(),
        timers: timers_obj.clone(),
    };

    if let Err(err) = install_script_globals(&mut context, &host, &registry) {
        let mut active = ActiveScript {
            context,
            host,
            handlers_obj,
            timers_obj,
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

fn parse_u64_array(val: &JsValue, ctx: &mut Context) -> JsResult<Vec<u64>> {
    let Some(obj) = val.as_object() else {
        return Err(JsNativeError::typ()
            .with_message("Expected an array of numbers")
            .into());
    };
    let arr = JsArray::from_object(obj.clone())?;
    let len = arr.length(ctx)?;
    if len > MAX_QUEUE_ORDER_LEN as u64 {
        return Err(JsNativeError::range()
            .with_message(format!(
                "Queue order exceeds max {MAX_QUEUE_ORDER_LEN} items"
            ))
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
                let s = arr.get(i, ctx)?.to_string(ctx)?.to_std_string_escaped();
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
                Ok(ScriptSettingValue::String(
                    val.to_string(ctx)?.to_std_string_escaped(),
                ))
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
                    let track = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(
                            ScriptPermission::PlaybackRead,
                            "sc.playback.getCurrentTrack",
                        )?;
                        state.snapshot_copy().current_track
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
                    Ok(JsValue::from(state.snapshot_copy().playing))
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
                    Ok(JsValue::from(state.snapshot_copy().position_secs))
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
                    Ok(JsValue::from(state.snapshot_copy().duration_secs))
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
                    Ok(JsValue::from(state.snapshot_copy().volume as f64))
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
                    Ok(JsValue::from(state.snapshot_copy().muted))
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
                    Ok(JsValue::from(state.snapshot_copy().shuffle_enabled))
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
                        state.snapshot_copy().queue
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
                        state.snapshot_copy().current_index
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
                        state.snapshot_copy().history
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
                    let track_ids = parse_u64_array(args.get_or_undefined(0), ctx)?;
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
                        state.snapshot_copy().eq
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
                    let cf = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(
                            ScriptPermission::PlaybackRead,
                            "sc.audio.getCrossfade",
                        )?;
                        state.snapshot_copy().crossfade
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
                    Ok(JsValue::from(state.snapshot_copy().auto_level_enabled))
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
                        state.snapshot_copy().output_devices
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
                        state.snapshot_copy().active_output_device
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
                        state.snapshot_copy().sleep_timer_minutes_left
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
                    let Some(obj) = args.get_or_undefined(0).as_object() else {
                        return Err(JsNativeError::typ()
                            .with_message("setEqBands requires a 5-element number array")
                            .into());
                    };
                    let arr = JsArray::from_object(obj.clone())?;
                    if arr.length(ctx)? != 5 {
                        return Err(JsNativeError::range()
                            .with_message("setEqBands requires exactly 5 bands")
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
                    let enabled = args.get_or_undefined(0).to_boolean();
                    let duration_secs = if args.get_or_undefined(1).is_null_or_undefined() {
                        None
                    } else {
                        let n = required_f64(args, 1, "durationSecs", ctx)?;
                        Some(n.clamp(0.5, 30.0) as f32)
                    };
                    h.0.borrow_mut().enqueue_command(ScriptCommand::SetCrossfade {
                        enabled,
                        duration_secs,
                    })?;
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("setCrossfade"),
            2,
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
                        state.snapshot_copy().likes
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
                        state.snapshot_copy().playlists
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
                |_, _, h, ctx| {
                    let feed = {
                        let mut state = h.0.borrow_mut();
                        state.require_permission(
                            ScriptPermission::LibraryRead,
                            "sc.library.getFeed",
                        )?;
                        state.snapshot_copy().feed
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
                        state.snapshot_copy().stats
                    };
                    struct_to_js(&stats, ctx)
                },
                host.clone(),
            ),
            js_string!("getStats"),
            0,
        )
        .build();

    let dj = ObjectInitializer::new(ctx)
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    let mut state = h.0.borrow_mut();
                    state.require_permission(ScriptPermission::PlaybackRead, "sc.dj.isEnabled")?;
                    Ok(JsValue::from(state.snapshot_copy().dj_enabled))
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
                    Ok(JsValue::from(state.snapshot_copy().dj_voice_enabled))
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
                    Ok(JsValue::from(js_string!(state.snapshot_copy().dj_archetype)))
                },
                host.clone(),
            ),
            js_string!("getArchetype"),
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
        .build();

    let theme = ObjectInitializer::new(ctx)
        .function(
            NativeFunction::from_copy_closure_with_captures(
                |_, _, h, _| {
                    let mut state = h.0.borrow_mut();
                    state.require_permission(ScriptPermission::PlaybackRead, "sc.theme.get")?;
                    Ok(JsValue::from(js_string!(state.snapshot_copy().theme)))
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
                    let mut state = h.0.borrow_mut();
                    state.require_permission(
                        ScriptPermission::UiActions,
                        "sc.ui.registerAction",
                    )?;
                    let script_id = state.manifest.id.clone();
                    if let Some(existing) =
                        state.actions.iter_mut().find(|a| a.action_id == action_id)
                    {
                        existing.label = label;
                        existing.location = location;
                    } else if state.actions.len() < MAX_ACTIONS_PER_SCRIPT {
                        state.actions.push(ScriptActionSpec {
                            script_id,
                            action_id,
                            label,
                            location,
                        });
                    } else {
                        return Err(JsNativeError::error()
                            .with_message(format!(
                                "Action limit exceeded (max {MAX_ACTIONS_PER_SCRIPT} per script)"
                            ))
                            .into());
                    }
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("registerAction"),
            3,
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
                    Ok(JsValue::undefined())
                },
                host.clone(),
            ),
            js_string!("setStatusBadge"),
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
                    let key = required_string(args, 0, "key", ctx)?;
                    let raw = args.get_or_undefined(1);
                    let json_opt = if raw.is_undefined() {
                        None
                    } else {
                        match raw.to_json(ctx)? {
                            Some(v) => Some(v),
                            None => {
                                return Err(JsNativeError::typ()
                                    .with_message("Storage value must be JSON-serializable")
                                    .into());
                            }
                        }
                    };
                    let mut state = h.0.borrow_mut();
                    state.require_permission(ScriptPermission::Storage, "sc.storage.set")?;
                    if key.starts_with(SETTING_STORAGE_PREFIX) {
                        return Err(JsNativeError::error()
                            .with_message("Storage key prefix is reserved")
                            .into());
                    }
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
                            opts.method = method_val.to_string(ctx)?.to_std_string_escaped();
                        }
                        let headers_val = opts_obj.get(js_string!("headers"), ctx)?;
                        if let Some(headers_obj) = headers_val.as_object() {
                            for key in headers_obj.own_property_keys(ctx)? {
                                let k = key.to_string();
                                let v = headers_obj.get(key, ctx)?;
                                if !v.is_null_or_undefined() {
                                    opts.headers
                                        .insert(k, v.to_string(ctx)?.to_std_string_escaped());
                                }
                            }
                        }
                        let body_val = opts_obj.get(js_string!("body"), ctx)?;
                        if !body_val.is_null_or_undefined() {
                            opts.body = Some(body_val.to_string(ctx)?.to_std_string_escaped());
                        }
                    }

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
                    let body_js = js_string!(res.text.clone());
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
                            NativeFunction::from_copy_closure_with_captures(
                                |_, _, body, ctx| {
                                    let parsed: Value = serde_json::from_str(&body.0).map_err(|e| {
                                        JsNativeError::syntax()
                                            .with_message(format!("Invalid JSON response: {e}"))
                                    })?;
                                    json_to_js(parsed, ctx)
                                },
                                JsonBody(res.text),
                            ),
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

    let sc = ObjectInitializer::new(ctx)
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
                |_, args, reg, ctx| {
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
                    let existing = reg.handlers.get(key.clone(), ctx)?;
                    let arr = if let Some(obj) = existing.as_object()
                        && let Ok(arr) = JsArray::from_object(obj.clone())
                    {
                        arr
                    } else {
                        let arr = JsArray::new(ctx)?;
                        reg.handlers.set(key, arr.clone(), true, ctx)?;
                        arr
                    };
                    if arr.length(ctx)? >= MAX_LISTENERS_PER_EVENT as u64 {
                        return Err(JsNativeError::range()
                            .with_message(format!(
                                "Event listener limit exceeded (max {MAX_LISTENERS_PER_EVENT} per event)"
                            ))
                            .into());
                    }
                    arr.push(cb_obj.clone(), ctx)?;
                    Ok(JsValue::undefined())
                },
                registry.clone(),
            ),
            js_string!("on"),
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

        // Exercise auto-skip-short-tracks and custom-dj-announcer callbacks.
        mgr.emit_event(ScriptEvent::TrackChanged {
            track: snap.current_track,
        });
        mgr.trigger_action(
            "custom-dj-announcer".to_string(),
            "announce_track".to_string(),
            None,
        );

        let mut seen = Vec::new();
        let callbacks_ok = wait_until(Duration::from_secs(5), || {
            for (_, cmd) in mgr.drain_commands() {
                seen.push(cmd);
            }
            seen.contains(&ScriptCommand::Next)
                && seen.iter().any(|c| matches!(c, ScriptCommand::DjSpeak { .. }))
        });
        assert!(callbacks_ok, "example callbacks did not emit expected commands: {seen:?}");

        let ui = mgr.ui_snapshot();
        assert!(ui.scripts.iter().all(|s| s.error.is_none()), "runtime errors: {ui:?}");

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
}
