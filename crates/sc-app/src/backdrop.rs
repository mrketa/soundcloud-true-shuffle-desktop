//! Native OS window backdrop controller (Windows 11 DWM Acrylic Hyperglass).

/// Applies or clears native translucent window backdrop behind an `iced` window.
///
/// On Windows 11 this uses `DWMWA_SYSTEMBACKDROP_TYPE = DWMSBT_TRANSIENTWINDOW` (Acrylic)
/// with `DwmExtendFrameIntoClientArea(-1)` so real desktop blur shows through translucent
/// surfaces. Falls back to `SetWindowCompositionAttribute(ACCENT_ENABLE_ACRYLICBLURBEHIND)`
/// on Windows 10 if DWM rejects the Windows 11 attribute.
pub fn apply_window_backdrop(raw_hwnd: u64, enable_glass: bool) {
    #[cfg(target_os = "windows")]
    {
        if raw_hwnd == 0 {
            return;
        }
        windows_impl::apply(raw_hwnd, enable_glass);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (raw_hwnd, enable_glass);
    }
}

#[cfg(target_os = "windows")]
mod windows_impl {
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::sync::atomic::{AtomicBool, Ordering};

    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{
        DWM_BB_ENABLE, DWM_BLURBEHIND, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW, DWMWCP_ROUND,
        DwmEnableBlurBehindWindow, DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
    };
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::Win32::UI::Controls::MARGINS;
    use windows::core::{PCWSTR, s, w};

    static LOGGED_ONCE: AtomicBool = AtomicBool::new(false);

    const WCA_ACCENT_POLICY: u32 = 19;
    const ACCENT_DISABLED: u32 = 0;
    const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;

    #[repr(C)]
    struct AccentPolicy {
        accent_state: u32,
        accent_flags: u32,
        gradient_color: u32,
        animation_id: u32,
    }

    #[repr(C)]
    struct WindowCompositionAttribData {
        attrib: u32,
        pv_data: *mut c_void,
        cb_data: usize,
    }

    type SetWindowCompositionAttributeFn =
        unsafe extern "system" fn(HWND, *mut WindowCompositionAttribData) -> i32;

    fn set_win10_acrylic(hwnd: HWND, enable: bool) -> bool {
        unsafe {
            let Ok(user32) = GetModuleHandleW(PCWSTR(w!("user32.dll").as_ptr())) else {
                return false;
            };
            let Some(proc_addr) = GetProcAddress(user32, s!("SetWindowCompositionAttribute"))
            else {
                return false;
            };
            let set_wca: SetWindowCompositionAttributeFn = std::mem::transmute(proc_addr);
            let mut policy = if enable {
                AccentPolicy {
                    accent_state: ACCENT_ENABLE_ACRYLICBLURBEHIND,
                    accent_flags: 2,
                    gradient_color: 0x4514_0E08,
                    animation_id: 0,
                }
            } else {
                AccentPolicy {
                    accent_state: ACCENT_DISABLED,
                    accent_flags: 0,
                    gradient_color: 0,
                    animation_id: 0,
                }
            };
            let mut data = WindowCompositionAttribData {
                attrib: WCA_ACCENT_POLICY,
                pv_data: (&mut policy as *mut AccentPolicy).cast::<c_void>(),
                cb_data: size_of::<AccentPolicy>(),
            };
            set_wca(hwnd, &mut data) != 0
        }
    }

    pub fn apply(raw_hwnd: u64, enable_glass: bool) {
        let hwnd = HWND(raw_hwnd as usize as *mut c_void);
        unsafe {
            let corner = DWMWCP_ROUND.0;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&corner as *const i32).cast::<c_void>(),
                size_of::<i32>() as u32,
            );

            if enable_glass {
                let dark: i32 = 1;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_USE_IMMERSIVE_DARK_MODE,
                    (&dark as *const i32).cast::<c_void>(),
                    size_of::<i32>() as u32,
                );

                // Clear winit's empty-region blur override before activating DWM Acrylic.
                let clear_bb = DWM_BLURBEHIND {
                    dwFlags: DWM_BB_ENABLE,
                    fEnable: false.into(),
                    ..Default::default()
                };
                let _ = DwmEnableBlurBehindWindow(hwnd, &clear_bb);

                let margins = MARGINS {
                    cxLeftWidth: -1,
                    cxRightWidth: -1,
                    cyTopHeight: -1,
                    cyBottomHeight: -1,
                };
                let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);

                let backdrop = DWMSBT_TRANSIENTWINDOW.0;
                let dwm_res = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_SYSTEMBACKDROP_TYPE,
                    (&backdrop as *const i32).cast::<c_void>(),
                    size_of::<i32>() as u32,
                );
                if dwm_res.is_ok() {
                    if !LOGGED_ONCE.swap(true, Ordering::Relaxed) {
                        crate::diagnostics::info(
                            "backdrop",
                            "enabled Windows 11 DWM Acrylic Hyperglass (DWMSBT_TRANSIENTWINDOW)",
                        );
                    }
                } else {
                    let ok = set_win10_acrylic(hwnd, true);
                    if !LOGGED_ONCE.swap(true, Ordering::Relaxed) {
                        crate::diagnostics::info(
                            "backdrop",
                            format!(
                                "DWMWA_SYSTEMBACKDROP_TYPE unsupported; Win10 acrylic fallback ok={ok}"
                            ),
                        );
                    }
                }
            } else {
                let none = DWMSBT_NONE.0;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_SYSTEMBACKDROP_TYPE,
                    (&none as *const i32).cast::<c_void>(),
                    size_of::<i32>() as u32,
                );
                let _ = set_win10_acrylic(hwnd, false);
                let margins = MARGINS {
                    cxLeftWidth: 0,
                    cxRightWidth: 0,
                    cyTopHeight: 0,
                    cyBottomHeight: 0,
                };
                let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
                let clear_bb = DWM_BLURBEHIND {
                    dwFlags: DWM_BB_ENABLE,
                    fEnable: false.into(),
                    ..Default::default()
                };
                let _ = DwmEnableBlurBehindWindow(hwnd, &clear_bb);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backdrop_zero_handle_is_safe_noop() {
        apply_window_backdrop(0, true);
        apply_window_backdrop(0, false);
    }
}
