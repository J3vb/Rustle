//! The PDF helper's AppContainer: a Windows sandbox with no capabilities, so the
//! helper cannot read the user's files, reach the network (not even this PC's
//! own ports) or talk to other programs. Only places every app may read, such as
//! Windows' own folders, stay readable. Rustle's exe usually sits in a user
//! folder (Downloads, AppData), so Rustle first lets the container read and run
//! that one file; nothing else is opened up.

#![expect(unsafe_code, reason = "Win32 calls for the AppContainer; each block says why it is safe")]

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, HLOCAL, LocalFree, WIN32_ERROR};
use windows::Win32::Security::Authorization::{
    EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW, SE_FILE_OBJECT, SetEntriesInAclW, SetNamedSecurityInfoW,
    TRUSTEE_IS_SID, TRUSTEE_IS_WELL_KNOWN_GROUP, TRUSTEE_W,
};
use windows::Win32::Security::Isolation::{CreateAppContainerProfile, DeriveAppContainerSidFromAppContainerName};
use windows::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, FreeSid, GetTokenInformation, NO_INHERITANCE, PSECURITY_DESCRIPTOR, PSID,
    SECURITY_CAPABILITIES, TOKEN_QUERY, TokenIsAppContainer,
};
use windows::Win32::Storage::FileSystem::{FILE_GENERIC_EXECUTE, FILE_GENERIC_READ};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{HSTRING, PWSTR, w};

/// The container's name; Windows keeps one profile for it per user.
const NAME: windows::core::PCWSTR = w!("Rustle.PdfReader");

/// An exe file as it is now: its path and when it last changed.
type ExeVersion = (PathBuf, Option<std::time::SystemTime>);

/// The container's SID, freed on drop.
pub struct Container(PSID);

impl Drop for Container {
    fn drop(&mut self) {
        // SAFETY: the SID came from CreateAppContainerProfile or
        // DeriveAppContainerSidFromAppContainerName, which both say FreeSid.
        unsafe {
            FreeSid(self.0);
        }
    }
}

impl Container {
    /// Make (or find) the container and let it read and run `program`.
    pub fn for_program(program: &Path) -> windows::core::Result<Container> {
        // Two starts at once (parallel previews, or tests) can race while
        // Windows builds the profile: one of them then gets an odd error, such
        // as 0x8007000A. Make the profile one at a time, and fall back to the
        // SID itself, which Windows works out from the name alone.
        static CREATING: Mutex<()> = Mutex::new(());
        let _one_at_a_time = CREATING.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the strings are static; the SID is owned by the Container.
        let sid = unsafe {
            match CreateAppContainerProfile(
                NAME,
                w!("Rustle PDF reader"),
                w!("Draws PDF previews for Rustle with no access to files or the network."),
                None,
            ) {
                Ok(sid) => sid,
                Err(e) => {
                    if e.code() != ERROR_ALREADY_EXISTS.to_hresult() {
                        tracing::warn!(error = %e, "could not make the PDF reader's sandbox profile; using its name");
                    }
                    DeriveAppContainerSidFromAppContainerName(NAME)?
                }
            }
        };
        let container = Container(sid);
        match container.allow_running(program) {
            Ok(()) => Ok(container),
            // Windows' own folders let every app read and run what is in them,
            // and there the user usually may not change a file's permissions.
            Err(_) if every_app_may_run(program) => Ok(container),
            // Elsewhere the container could not even start the helper.
            Err(e) => Err(windows::core::Error::new(
                e.code(),
                format!("{}; keep rustle.exe in a folder of your own, such as Downloads", e.message()),
            )),
        }
    }

    /// What CreateProcessW needs to start a process in the container, with no
    /// capabilities. Valid while `self` lives.
    pub fn capabilities(&self) -> SECURITY_CAPABILITIES {
        SECURITY_CAPABILITIES {
            AppContainerSid: self.0,
            Capabilities: std::ptr::null_mut(),
            CapabilityCount: 0,
            Reserved: 0,
        }
    }

    /// Add "read and run" for the container to `program`'s own permissions, once
    /// per file per run of Rustle (an update brings a new file). A failure is
    /// tried again next time (it may pass), but logged only once.
    fn allow_running(&self, program: &Path) -> windows::core::Result<()> {
        // By path and change time: an update writes a new file at the same path.
        static DONE: Mutex<Option<HashSet<ExeVersion>>> = Mutex::new(None);
        static LOGGED: std::sync::Once = std::sync::Once::new();
        let mut done = DONE.lock().unwrap_or_else(|e| e.into_inner());
        let done = done.get_or_insert_with(HashSet::new);
        let key = (program.to_path_buf(), std::fs::metadata(program).and_then(|m| m.modified()).ok());
        if done.contains(&key) {
            return Ok(());
        }
        match self.grant(program) {
            Ok(()) => {
                done.insert(key);
                Ok(())
            }
            Err(e) => {
                LOGGED.call_once(
                    || tracing::warn!(error = %e, "could not let the PDF reader's sandbox run Rustle's exe"),
                );
                Err(e)
            }
        }
    }

    fn grant(&self, program: &Path) -> windows::core::Result<()> {
        let path = HSTRING::from(program);
        // SAFETY: the old DACL points into `descriptor`, freed after the new DACL
        // is made; the new DACL is freed after it is written. The trustee points
        // at our SID, which lives as long as self.
        unsafe {
            let mut old: *mut ACL = std::ptr::null_mut();
            let mut descriptor = PSECURITY_DESCRIPTOR::default();
            check(GetNamedSecurityInfoW(
                &path,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(&mut old),
                None,
                &mut descriptor,
            ))?;
            // No DACL (a FAT or exFAT drive, or a file open to all): everyone,
            // the container too, may already read and run it. Writing one here
            // would lock out everyone else.
            if old.is_null() {
                LocalFree(Some(HLOCAL(descriptor.0)));
                return Ok(());
            }
            let entry = EXPLICIT_ACCESS_W {
                grfAccessPermissions: (FILE_GENERIC_READ | FILE_GENERIC_EXECUTE).0,
                grfAccessMode: GRANT_ACCESS,
                grfInheritance: NO_INHERITANCE,
                Trustee: TRUSTEE_W {
                    TrusteeForm: TRUSTEE_IS_SID,
                    TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP,
                    ptstrName: PWSTR(self.0.0.cast()),
                    ..Default::default()
                },
            };
            let mut new: *mut ACL = std::ptr::null_mut();
            let made = check(SetEntriesInAclW(Some(&[entry]), Some(old), &mut new));
            LocalFree(Some(HLOCAL(descriptor.0)));
            made?;
            let written = check(SetNamedSecurityInfoW(
                &path,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(new),
                None,
            ));
            LocalFree(Some(HLOCAL(new.cast())));
            written
        }
    }
}

/// True when `program` is in Program Files or the Windows folder, where every
/// app (an AppContainer too) may read and run files.
fn every_app_may_run(program: &Path) -> bool {
    ["ProgramFiles", "ProgramFiles(x86)", "SystemRoot"]
        .iter()
        .filter_map(std::env::var_os)
        .any(|root| lower(program).starts_with(lower(Path::new(&root))))
}

/// The path in lower case: Windows paths ignore case. `Path::starts_with`
/// compares whole folder names, so "Program Files Portable" is not "Program Files".
fn lower(path: &Path) -> PathBuf {
    PathBuf::from(path.to_string_lossy().to_lowercase())
}

fn check(code: WIN32_ERROR) -> windows::core::Result<()> {
    if code.is_ok() { Ok(()) } else { Err(code.into()) }
}

/// Whether this process runs in an AppContainer, as Windows says.
pub fn inside() -> bool {
    // SAFETY: the token handle is closed below; the answer is a plain u32.
    unsafe {
        let mut token = windows::Win32::Foundation::HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut answer = 0u32;
        let mut len = 0u32;
        let got = GetTokenInformation(
            token,
            TokenIsAppContainer,
            Some((&mut answer as *mut u32).cast()),
            size_of::<u32>() as u32,
            &mut len,
        );
        let _ = windows::Win32::Foundation::CloseHandle(token);
        got.is_ok() && answer != 0
    }
}
