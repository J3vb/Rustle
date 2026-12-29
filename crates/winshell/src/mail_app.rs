//! Offering Rustle to Windows as a mail program: for `mailto:` links and `.eml` files.
//! Only this user's registry, no administrator rights. It makes Rustle a choice in
//! Settings > Apps > Default apps; only the user can pick it there.

use std::path::Path;

/// True where [`register`] can work.
pub const AVAILABLE: bool = cfg!(windows);

const CLIENT: &str = r"Software\Clients\Mail\Rustle";
const LINK_CLASS: &str = r"Software\Classes\Rustle.Url.mailto";
const FILE_CLASS: &str = r"Software\Classes\Rustle.Mail.eml";

/// One registry value under the current user: key, value name ("" = the key's own) and text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Value {
    pub key: String,
    pub name: &'static str,
    pub data: String,
}

/// Everything Windows needs to list Rustle, for the program at `exe`.
pub fn values(exe: &Path) -> Result<Vec<Value>, String> {
    let path = exe.to_str().ok_or("the program's path is not plain text")?;
    if !exe.is_absolute() || path.contains('"') || path.starts_with(r"\\") || path.chars().any(char::is_control) {
        return Err("the program's path can't be used to start it".into());
    }
    let open = format!("\"{path}\" \"%1\"");
    let icon = format!("\"{path}\",0");
    let value = |key: String, name, data: &str| Value { key, name, data: data.to_string() };
    let capabilities = format!(r"{CLIENT}\Capabilities");
    let mut out = vec![
        value(CLIENT.into(), "", "Rustle"),
        value(format!(r"{CLIENT}\DefaultIcon"), "", &icon),
        value(format!(r"{CLIENT}\shell\open\command"), "", &format!("\"{path}\"")),
        value(capabilities.clone(), "ApplicationName", "Rustle"),
        value(capabilities.clone(), "ApplicationDescription", "Mail, calendar and contacts"),
        value(capabilities.clone(), "ApplicationIcon", &icon),
        value(format!(r"{capabilities}\URLAssociations"), "mailto", "Rustle.Url.mailto"),
        value(format!(r"{capabilities}\FileAssociations"), ".eml", "Rustle.Mail.eml"),
        value(format!(r"{capabilities}\StartMenu"), "Mail", "Rustle"),
        value(LINK_CLASS.into(), "", "URL:Mail link"),
        value(LINK_CLASS.into(), "URL Protocol", ""),
        value(FILE_CLASS.into(), "", "Mail file"),
    ];
    for class in [LINK_CLASS, FILE_CLASS] {
        out.push(value(format!(r"{class}\DefaultIcon"), "", &icon));
        out.push(value(format!(r"{class}\shell\open\command"), "", &open));
    }
    // Last: Windows only looks at the rest once this names it.
    out.push(value(r"Software\RegisteredApplications".into(), "Rustle", &capabilities));
    Ok(out)
}

/// Write what is missing or points at another copy of Rustle. True when something changed.
pub fn register(exe: &Path) -> Result<bool, String> {
    let values = values(exe)?;
    #[cfg(windows)]
    {
        windows_impl::write(&values)
    }
    #[cfg(not(windows))]
    {
        let _ = values;
        Err("choosing a mail program is only there on Windows".into())
    }
}

#[cfg(windows)]
#[expect(unsafe_code, reason = "one call into Win32; the block says why it is safe")]
mod windows_impl {
    use windows::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};

    use super::Value;

    pub fn write(values: &[Value]) -> Result<bool, String> {
        let mut changed = false;
        for v in values {
            let key = windows_registry::CURRENT_USER.create(&v.key).map_err(|e| e.to_string())?;
            if key.get_string(v.name).is_ok_and(|have| have == v.data) {
                continue;
            }
            key.set_string(v.name, &v.data).map_err(|e| e.to_string())?;
            changed = true;
        }
        if changed {
            // SAFETY: this event takes no items; both pointers are null as documented.
            unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn exe() -> PathBuf {
        PathBuf::from(if cfg!(windows) { r"C:\Program Files\Rustle\rustle.exe" } else { "/opt/My Apps/rustle" })
    }

    #[test]
    fn a_link_or_file_is_passed_as_one_quoted_argument() {
        let values = values(&exe()).unwrap();
        let commands: Vec<_> = values.iter().filter(|v| v.key.ends_with(r"command") && v.data.contains("%1")).collect();
        assert_eq!(commands.len(), 2);
        for c in commands {
            assert_eq!(c.data, format!("\"{}\" \"%1\"", exe().display()));
        }
        assert_eq!(values.last().unwrap().key, r"Software\RegisteredApplications");
    }

    #[test]
    fn a_path_that_could_break_the_command_is_refused() {
        assert!(values(Path::new("rustle.exe")).is_err());
        assert!(values(&exe().join("a\"b")).is_err());
    }
}
