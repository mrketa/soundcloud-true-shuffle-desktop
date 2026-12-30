#[cfg_attr(all(target_os = "macos", target_arch = "x86_64"), allow(dead_code))]
mod dsp;
#[cfg_attr(all(target_os = "macos", target_arch = "x86_64"), allow(dead_code))]
mod g2p;
#[cfg_attr(all(target_os = "macos", target_arch = "x86_64"), allow(dead_code))]
mod npz;

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
mod ort_runtime;
#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
mod supertonic;

#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
fn main() {
    ort_runtime::run();
}

#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
fn main() {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    let _ = writeln!(
        out,
        r#"{{"type":"error","id":0,"message":"Local AI DJ Voice requires Apple Silicon on macOS (ONNX Runtime does not ship Intel macOS binaries)."}}"#
    );
    let _ = out.flush();
    std::process::exit(1);
}
