use std::collections::HashSet;

#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessMetricsSnapshot {
    pub working_set_mb: f64,
    pub private_bytes_mb: f64,
    pub kernel_100ns: u64,
    pub user_100ns: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct CpuUsage {
    pub cpu_percent_single_core: f64,
    pub cpu_percent_total: f64,
}

pub fn sample_process_metrics() -> ProcessMetricsSnapshot {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::FILETIME;
        use windows::Win32::System::ProcessStatus::{
            GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
        };
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

        fn ft_to_u64(ft: FILETIME) -> u64 {
            ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
        }

        let mut snap = ProcessMetricsSnapshot::default();
        unsafe {
            let proc_handle = GetCurrentProcess();
            let mut pmc = PROCESS_MEMORY_COUNTERS_EX::default();
            pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
            if GetProcessMemoryInfo(
                proc_handle,
                (&mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
                pmc.cb,
            )
            .is_ok()
            {
                snap.working_set_mb = pmc.WorkingSetSize as f64 / (1024.0 * 1024.0);
                snap.private_bytes_mb = pmc.PrivateUsage as f64 / (1024.0 * 1024.0);
            }

            let mut create = FILETIME::default();
            let mut exit = FILETIME::default();
            let mut kernel = FILETIME::default();
            let mut user = FILETIME::default();
            if GetProcessTimes(proc_handle, &mut create, &mut exit, &mut kernel, &mut user).is_ok()
            {
                snap.kernel_100ns = ft_to_u64(kernel);
                snap.user_100ns = ft_to_u64(user);
            }
        }
        snap
    }
    #[cfg(not(windows))]
    {
        ProcessMetricsSnapshot::default()
    }
}

pub fn compute_cpu_usage(
    start: ProcessMetricsSnapshot,
    end: ProcessMetricsSnapshot,
    wall_secs: f64,
) -> CpuUsage {
    if wall_secs <= 0.0 {
        return CpuUsage {
            cpu_percent_single_core: 0.0,
            cpu_percent_total: 0.0,
        };
    }
    let delta_kernel = end.kernel_100ns.saturating_sub(start.kernel_100ns);
    let delta_user = end.user_100ns.saturating_sub(start.user_100ns);
    let cpu_secs = (delta_kernel + delta_user) as f64 / 10_000_000.0;
    let single_core = (cpu_secs / wall_secs) * 100.0;
    let num_cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1) as f64;
    CpuUsage {
        cpu_percent_single_core: single_core,
        cpu_percent_total: single_core / num_cpus,
    }
}

pub fn list_webview2_pids() -> HashSet<u32> {
    let mut pids = HashSet::new();
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        };

        unsafe {
            let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
                return pids;
            };
            let mut entry = PROCESSENTRY32W::default();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            if Process32FirstW(snapshot, &mut entry).is_ok() {
                loop {
                    let len = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                    if name.eq_ignore_ascii_case("msedgewebview2.exe") {
                        pids.insert(entry.th32ProcessID);
                    }
                    if Process32NextW(snapshot, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snapshot);
        }
    }
    pids
}
