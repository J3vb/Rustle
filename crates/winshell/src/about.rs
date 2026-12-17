//! Which Windows this is, for a support bundle: "Windows 11 Pro 24H2 (build 26100.2605)".

/// The Windows edition, version and build, from the registry. `None` elsewhere or when unreadable.
pub fn windows_version() -> Option<String> {
    #[cfg(windows)]
    {
        let key = windows_registry::LOCAL_MACHINE.open(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion").ok()?;
        let product = key.get_string("ProductName").ok();
        let display = key.get_string("DisplayVersion").ok();
        let build = key.get_string("CurrentBuild").ok();
        let ubr = key.get_u32("UBR").ok();
        Some(describe(product.as_deref(), display.as_deref(), build.as_deref(), ubr))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Windows 11 still calls itself "Windows 10" in ProductName; the build number tells them apart.
#[cfg_attr(not(any(windows, test)), expect(dead_code, reason = "only Windows reads the registry"))]
fn describe(product: Option<&str>, display: Option<&str>, build: Option<&str>, ubr: Option<u32>) -> String {
    let number: u32 = build.and_then(|b| b.parse().ok()).unwrap_or(0);
    let mut name = product.unwrap_or("Windows").to_string();
    if number >= 22000 && name.starts_with("Windows 10") {
        name = name.replacen("Windows 10", "Windows 11", 1);
    }
    if let Some(display) = display {
        name.push(' ');
        name.push_str(display);
    }
    match (build, ubr) {
        (Some(build), Some(ubr)) => format!("{name} (build {build}.{ubr})"),
        (Some(build), None) => format!("{name} (build {build})"),
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_11_is_named_by_its_build() {
        assert_eq!(
            describe(Some("Windows 10 Pro"), Some("24H2"), Some("26100"), Some(2605)),
            "Windows 11 Pro 24H2 (build 26100.2605)"
        );
        assert_eq!(
            describe(Some("Windows 10 Home"), Some("22H2"), Some("19045"), None),
            "Windows 10 Home 22H2 (build 19045)"
        );
        assert_eq!(describe(None, None, None, None), "Windows");
    }
}
