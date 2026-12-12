//! Embed the app icon in rustle.exe on Windows. GPUI's Windows platform loads
//! icon resource 1 from the exe as the window and taskbar icon.

fn main() {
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
