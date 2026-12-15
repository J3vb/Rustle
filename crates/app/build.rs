//! Embed the app icon in rustle.exe on Windows. GPUI's Windows platform loads
//! icon resource 1 from the exe as the window and taskbar icon.

fn main() {
    // DLLs that rustle.exe imports load from System32 only, not from the folder it
    // runs in (often Downloads). Also for the test binaries, so CI notices a DLL
    // that is not there. `load_system_dlls_only` does the same for later loads.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg=/DEPENDENTLOADFLAG:0x800");
    }
    let icon = "../../assets/icons/rustle.ico";
    println!("cargo:rerun-if-changed={icon}");
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon_with_id(icon, "1");
        res.set("ProductName", "Rustle");
        res.set("FileDescription", "Rustle mail");
        if let Err(e) = res.compile() {
            println!("cargo:warning=could not embed the app icon: {e}");
        }
    }
}
