use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};

static SOFTWARE_RENDERER_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Returns whether the process resolved to the `tiny-skia` software renderer at startup.
#[cfg_attr(not(test), allow(dead_code))]
pub fn is_software_renderer_active() -> bool {
    SOFTWARE_RENDERER_ACTIVE.load(Ordering::Relaxed)
}

/// Resolves whether to run `iced` with `tiny-skia` software rendering.
///
/// An explicit `ICED_BACKEND` environment variable always takes precedence over the persisted
/// setting.
pub fn resolve_software_renderer(env_backend: Option<&str>, setting_enabled: bool) -> bool {
    match env_backend {
        Some(raw) => {
            let val = raw.trim().to_ascii_lowercase();
            matches!(val.as_str(), "tiny-skia" | "tiny_skia")
        }
        None => setting_enabled,
    }
}

/// Configures renderer-related environment variables before any threads are spawned.
///
/// Must only be called from `main()` prior to `start_platform` and `iced::daemon`.
pub fn configure_renderer_env(settings: &sc_model::AppSettings) {
    let env_backend = std::env::var("ICED_BACKEND").ok();
    let software =
        resolve_software_renderer(env_backend.as_deref(), settings.low_ram_software_renderer);
    SOFTWARE_RENDERER_ACTIVE.store(software, Ordering::Relaxed);

    if env_backend.is_none() && software {
        // SAFETY: invoked in main() before any platform or worker threads are spawned.
        unsafe { std::env::set_var("ICED_BACKEND", "tiny-skia") };
    }

    #[cfg(target_os = "windows")]
    if !software {
        if std::env::var_os("WGPU_BACKEND").is_none() {
            // SAFETY: invoked in main() before any platform or worker threads are spawned.
            unsafe { std::env::set_var("WGPU_BACKEND", "dx12") };
        }
        if std::env::var_os("WGPU_POWER_PREFERENCE").is_none() {
            // SAFETY: invoked in main() before any platform or worker threads are spawned.
            unsafe { std::env::set_var("WGPU_POWER_PREFERENCE", "low") };
        }
    }

    let renderer = if software { "tiny-skia" } else { "wgpu" };

    #[cfg(target_os = "windows")]
    if !software {
        let wgpu_backend = std::env::var("WGPU_BACKEND").unwrap_or_else(|_| "auto".to_string());
        let wgpu_power =
            std::env::var("WGPU_POWER_PREFERENCE").unwrap_or_else(|_| "auto".to_string());
        crate::diagnostics::info(
            "startup",
            format!(
                "renderer={renderer} wgpu_backend={wgpu_backend} wgpu_power_preference={wgpu_power} setting_software={}",
                settings.low_ram_software_renderer
            ),
        );
        return;
    }

    crate::diagnostics::info(
        "startup",
        format!(
            "renderer={renderer} setting_software={}",
            settings.low_ram_software_renderer
        ),
    );
}

/// Releases freed allocator pages back to the OS and trims the process working set where supported.
#[cfg_attr(not(test), allow(dead_code))]
pub fn trim_process_memory() {
    mimalloc::collect(true);

    #[cfg(target_os = "windows")]
    // SAFETY: GetCurrentProcess returns a pseudo-handle valid for the lifetime of the process;
    // K32EmptyWorkingSet only advises the OS to trim pages from the current process working set.
    unsafe {
        let _ = windows::Win32::System::ProcessStatus::K32EmptyWorkingSet(
            windows::Win32::System::Threading::GetCurrentProcess(),
        );
    };

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> std::ffi::c_int;
        }
        // SAFETY: malloc_trim(0) is a standard glibc call that releases free heap top pages.
        let _ = unsafe { malloc_trim(0) };
    }
}

/// Bounded multi-threaded Tokio executor used by `iced::daemon` to cap idle thread and stack RAM.
pub struct LowRamTokioExecutor(tokio::runtime::Runtime);

impl iced::Executor for LowRamTokioExecutor {
    fn new() -> Result<Self, std::io::Error> {
        let workers = std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 4))
            .unwrap_or(2);
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(workers)
            .max_blocking_threads(8)
            .thread_name("sc-tokio")
            .enable_all()
            .build()
            .map(Self)
    }

    #[allow(clippy::let_underscore_future)]
    fn spawn(&self, future: impl Future<Output = ()> + Send + 'static) {
        let _ = self.0.spawn(future);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn block_on<T>(&self, future: impl Future<Output = T>) -> T {
        self.0.block_on(future)
    }

    fn enter<R>(&self, f: impl FnOnce() -> R) -> R {
        let _guard = self.0.enter();
        f()
    }
}

#[cfg(test)]
mod tests {
    use iced::Executor;

    use super::*;

    #[test]
    fn resolve_software_renderer_respects_env_precedence() {
        assert!(!resolve_software_renderer(None, false));
        assert!(resolve_software_renderer(None, true));
        assert!(resolve_software_renderer(Some("tiny-skia"), false));
        assert!(resolve_software_renderer(Some("  TINY_SKIA  "), false));
        assert!(!resolve_software_renderer(Some("wgpu"), true));
        assert!(!resolve_software_renderer(Some("wgpu"), false));
        assert!(!resolve_software_renderer(Some(""), true));
    }

    #[test]
    fn low_ram_tokio_executor_runs_block_on_and_spawn() {
        let executor = LowRamTokioExecutor::new().expect("executor should build");

        let value = executor.block_on(async { 21 * 2 });
        assert_eq!(value, 42);

        let (tx, rx) = tokio::sync::oneshot::channel();
        executor.spawn(async move {
            let _ = tx.send("done");
        });
        let received = executor.block_on(rx).expect("spawned task should complete");
        assert_eq!(received, "done");
    }

    #[test]
    fn trim_process_memory_succeeds() {
        trim_process_memory();
        let _ = is_software_renderer_active();
    }
}
