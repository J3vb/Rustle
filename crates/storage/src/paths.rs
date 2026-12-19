//! Where Rustle keeps its files.
//!
//! Windows: `%LOCALAPPDATA%\Rustle\data\` (database, logs) and `%APPDATA%\Rustle\config\` (config).
//! Set `RUSTLE_HOME` to put everything in one folder instead (handy for testing).

use std::path::PathBuf;

pub const HOME_ENV: &str = "RUSTLE_HOME";

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub data_dir: PathBuf,
    pub config_dir: PathBuf,
}

impl AppPaths {
    pub fn resolve() -> Self {
        Self::resolve_with(std::env::var_os(HOME_ENV).as_deref())
    }

    fn resolve_with(home: Option<&std::ffi::OsStr>) -> Self {
        if let Some(home) = home.filter(|h| !h.is_empty()) {
            return Self::in_dir(PathBuf::from(home));
        }
        match directories::ProjectDirs::from("", "", "Rustle") {
            Some(d) => Self { data_dir: d.data_local_dir().to_path_buf(), config_dir: d.config_dir().to_path_buf() },
            None => Self::in_dir(PathBuf::from(".rustle")),
        }
    }

    pub fn in_dir(dir: PathBuf) -> Self {
        Self { data_dir: dir.clone(), config_dir: dir }
    }

    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("rustle.db")
    }

    pub fn log_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }

    pub fn oauth_clients(&self) -> PathBuf {
        self.config_dir.join("oauth_clients.toml")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_dir_puts_everything_together() {
        let p = AppPaths::in_dir(PathBuf::from("/x"));
        assert_eq!(p.db_path(), PathBuf::from("/x/rustle.db"));
        assert_eq!(p.log_dir(), PathBuf::from("/x/logs"));
        assert_eq!(p.oauth_clients(), PathBuf::from("/x/oauth_clients.toml"));
    }

    #[test]
    fn empty_rustle_home_uses_default_dirs() {
        let from_empty = AppPaths::resolve_with(Some(std::ffi::OsStr::new("")));
        let from_none = AppPaths::resolve_with(None);
        assert_eq!(from_empty.data_dir, from_none.data_dir);
        assert_eq!(from_empty.config_dir, from_none.config_dir);
        assert!(!from_empty.data_dir.as_os_str().is_empty());
    }

    #[test]
    fn docs_and_example_name_the_same_config_file() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let expected = r"%APPDATA%\Rustle\config\oauth_clients.toml";
        for file in ["oauth_clients.example.toml", "docs/oauth-setup.md"] {
            let text = std::fs::read_to_string(root.join(file)).unwrap();
            assert!(text.contains(expected), "{file} should point to {expected}");
        }
    }
}
