fn main() {
    println!("cargo:rerun-if-changed=../../packaging/icon.ico");

    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../packaging/icon.ico");
        res.set("ProductName", "SoundCloud True Shuffle Desktop");
        res.set("FileDescription", "Native Low-RAM SoundCloud Desktop Player");
        if let Err(err) = res.compile() {
            println!("cargo:warning=Could not embed Windows icon resource: {err}");
        }
    }
}
