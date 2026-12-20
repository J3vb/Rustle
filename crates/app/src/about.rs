//! What Settings › About and the update card show: the version and Rustle's pages on GitHub.

/// The running version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Rustle's code on GitHub.
pub const REPO_URL: &str = "https://github.com/J3vb/Rustle";
/// Every release with its notes.
pub const RELEASES_URL: &str = "https://github.com/J3vb/Rustle/releases";
/// A new bug report.
pub const NEW_ISSUE_URL: &str = "https://github.com/J3vb/Rustle/issues/new";

/// Shipped inside the standalone executable, also available while offline.
pub const LICENSES: &str = concat!(
    "Rustle\n\n",
    include_str!("../../../LICENSE"),
    "\n\nAtkinson Hyperlegible\n\n",
    include_str!("../../../assets/fonts/AtkinsonHyperlegible-LICENSE.txt"),
    "\n\nOpenDyslexic\n\n",
    include_str!("../../../assets/fonts/OpenDyslexic-LICENSE.txt"),
);

/// The notes of one release.
pub fn release_url(version: &str) -> String {
    format!("{RELEASES_URL}/tag/v{version}")
}

/// One line to paste in a bug report: version, Windows or not, and the processor kind.
pub fn version_line() -> String {
    format!("Rustle {VERSION} ({} {})", std::env::consts::OS, std::env::consts::ARCH)
}

/// "Windows x64" for the About card.
pub fn platform() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "Windows x64",
        ("windows", "aarch64") => "Windows Arm",
        ("windows", _) => "Windows",
        ("linux", _) => "Linux",
        ("macos", _) => "macOS",
        _ => "other system",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn about_includes_the_app_and_both_font_notices() {
        assert!(LICENSES.contains("Permission is hereby granted"));
        assert!(LICENSES.contains("Braille Institute of America"));
        assert!(LICENSES.contains("Abbie Gonzalez"));
        assert_eq!(LICENSES.matches("SIL OPEN FONT LICENSE Version 1.1").count(), 2);
    }

    #[test]
    fn links_point_at_the_repo_the_updater_reads() {
        // The updater asks api.github.com/repos/J3vb/Rustle; the links must be the same repo.
        assert!(rustle_engine::update::RELEASES_URL.contains("/J3vb/Rustle/"));
        for url in [REPO_URL, RELEASES_URL, NEW_ISSUE_URL] {
            assert!(url.starts_with("https://github.com/J3vb/Rustle"), "{url}");
        }
        assert_eq!(release_url("0.2.0"), "https://github.com/J3vb/Rustle/releases/tag/v0.2.0");
        assert!(version_line().starts_with(&format!("Rustle {VERSION} (")));
    }
}
