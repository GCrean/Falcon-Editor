//! The element tree of generative-UI answers can be deep, and GPUI lays it out recursively on the main
//! thread; the default 1 MB Windows stack is too small for that in debug builds, so ask for 16 MB.
//! On Windows the executable also gets its icon and version information.
fn main() {
    let windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    if windows && msvc {
        println!("cargo:rustc-link-arg-bins=/STACK:16777216");
    }
    #[cfg(windows)]
    if windows {
        let icon = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/icon/icon.ico");
        println!("cargo:rerun-if-changed={}", icon.display());
        let mut res = winresource::WindowsResource::new();
        res.set_icon(&icon.to_string_lossy());
        res.set("ProductName", "Falcon Editor");
        res.set("FileDescription", "Falcon Editor");
        res.set("CompanyName", "Thunderlight Software");
        res.set("LegalCopyright", "Copyright (C) 2026 Thunderlight Software");
        res.set("OriginalFilename", "Falcon-Editor.exe");
        if let Err(e) = res.compile() {
            println!("cargo:warning=could not embed the application icon: {e}");
        }
    }
}
