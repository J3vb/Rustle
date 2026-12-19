//! Windows locks for the PDF helper: it starts with only its two pipe handles, in
//! an AppContainer with no capabilities (no user files, no network; see
//! `app_container.rs`), in a job object (memory cap, no child processes, no
//! clipboard or desktop, killed with Rustle), and at low integrity, so it cannot
//! write to the user's files or send input to other windows either.

#![expect(unsafe_code, reason = "Win32 calls that lock the helper process down; each block says why it is safe")]

use std::fs::File;
use std::os::windows::io::FromRawHandle;
use std::path::Path;

use windows::Win32::Foundation::{
    CloseHandle, HANDLE, HANDLE_FLAG_INHERIT, HLOCAL, LocalFree, SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Security::Authorization::ConvertStringSidToSidW;
use windows::Win32::Security::{
    GetLengthSid, GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, PSID, SECURITY_CAPABILITIES,
    SID_AND_ATTRIBUTES, SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
    TokenIntegrityLevel,
};
use windows::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
    JOB_OBJECT_UILIMIT_DESKTOP, JOB_OBJECT_UILIMIT_DISPLAYSETTINGS, JOB_OBJECT_UILIMIT_EXITWINDOWS,
    JOB_OBJECT_UILIMIT_GLOBALATOMS, JOB_OBJECT_UILIMIT_HANDLES, JOB_OBJECT_UILIMIT_READCLIPBOARD,
    JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS, JOB_OBJECT_UILIMIT_WRITECLIPBOARD, JOBOBJECT_BASIC_UI_RESTRICTIONS,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicUIRestrictions, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::SystemServices::{SE_GROUP_INTEGRITY, SECURITY_MANDATORY_LOW_RID};
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
    GetCurrentProcess, GetExitCodeProcess, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
    OpenProcessToken, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
    PROCESS_INFORMATION, ResumeThread, STARTF_FORCEOFFFEEDBACK, STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess,
    UpdateProcThreadAttribute, WaitForSingleObject,
};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

use super::app_container::Container;
use super::wire::Rights;

/// A job the helper runs in. Closing it (on drop) stops the helper.
pub struct Job(HANDLE);

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateJobObjectW and is closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Put a process in a job with a memory cap and no way to start other programs.
fn confine(process: HANDLE, memory_limit: usize) -> windows::core::Result<Job> {
    // SAFETY: plain Win32 calls on handles we own; the structs live across the calls.
    unsafe {
        let job = Job(CreateJobObjectW(None, None)?);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
            | JOB_OBJECT_LIMIT_PROCESS_MEMORY
            | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
        limits.BasicLimitInformation.ActiveProcessLimit = 1;
        limits.ProcessMemoryLimit = memory_limit;
        SetInformationJobObject(
            job.0,
            JobObjectExtendedLimitInformation,
            &limits as *const _ as *const _,
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )?;
        let ui = JOBOBJECT_BASIC_UI_RESTRICTIONS {
            UIRestrictionsClass: JOB_OBJECT_UILIMIT_DESKTOP
                | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
                | JOB_OBJECT_UILIMIT_EXITWINDOWS
                | JOB_OBJECT_UILIMIT_GLOBALATOMS
                | JOB_OBJECT_UILIMIT_HANDLES
                | JOB_OBJECT_UILIMIT_READCLIPBOARD
                | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
                | JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
        };
        SetInformationJobObject(
            job.0,
            JobObjectBasicUIRestrictions,
            &ui as *const _ as *const _,
            size_of::<JOBOBJECT_BASIC_UI_RESTRICTIONS>() as u32,
        )?;
        AssignProcessToJobObject(job.0, process)?;
        Ok(job)
    }
}

/// A handle closed on drop.
struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: the handle is ours and closed once.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// A helper process in its job. Dropping it closes the job, which ends the helper.
pub struct Confined {
    process: Owned,
    _job: Job,
    /// Started in the AppContainer.
    pub contained: bool,
}

impl Confined {
    /// Some(true) when it ended with code 0, Some(false) otherwise, None while it runs.
    pub fn try_wait(&self) -> std::io::Result<Option<bool>> {
        // SAFETY: the process handle stays open while self lives.
        unsafe {
            match WaitForSingleObject(self.process.0, 0) {
                WAIT_OBJECT_0 => {
                    let mut code = 0u32;
                    GetExitCodeProcess(self.process.0, &mut code)?;
                    Ok(Some(code == 0))
                }
                WAIT_TIMEOUT => Ok(None),
                _ => Err(std::io::Error::last_os_error()),
            }
        }
    }

    pub fn kill(&self) {
        // SAFETY: as above; a process that already ended makes these no-ops.
        unsafe {
            let _ = TerminateProcess(self.process.0, 1);
            WaitForSingleObject(self.process.0, 5_000);
        }
    }
}

/// Start `program` suspended with only its two pipe ends (none of Rustle's other
/// handles), in `container` when given, put it in its job, then let it run.
/// Returns the process, the pipe to its stdin and the pipe from its stdout. It
/// has no stderr.
pub fn spawn_confined(
    program: &Path,
    args: &[String],
    memory_limit: usize,
    container: Option<&Container>,
) -> std::io::Result<(Confined, File, File)> {
    // SAFETY: every handle made here is owned by an `Owned` or a `File` right away,
    // so each is closed once on every way out; the attribute list buffer and the
    // handle array outlive CreateProcessW.
    unsafe {
        // The pipes start private; only the helper's two ends are made inheritable,
        // and the handle list below passes just those two to the helper. The spawn
        // lock keeps every other program Rustle starts out of this moment.
        let starting = crate::spawn::lock();
        let (mut in_read, mut in_write, mut out_read, mut out_write) =
            (HANDLE::default(), HANDLE::default(), HANDLE::default(), HANDLE::default());
        CreatePipe(&mut in_read, &mut in_write, None, 0)?;
        let (in_read, to_child) = (Owned(in_read), File::from_raw_handle(in_write.0));
        CreatePipe(&mut out_read, &mut out_write, None, 0)?;
        let (from_child, out_write) = (File::from_raw_handle(out_read.0), Owned(out_write));
        SetHandleInformation(in_read.0, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT)?;
        SetHandleInformation(out_write.0, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT)?;

        let count = if container.is_some() { 2 } else { 1 };
        let mut size = 0usize;
        let _ = InitializeProcThreadAttributeList(None, count, None, &mut size);
        let mut buffer = vec![0u64; size.div_ceil(8)];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(buffer.as_mut_ptr().cast());
        InitializeProcThreadAttributeList(Some(list), count, None, &mut size)?;
        let handles = [in_read.0, out_write.0];
        let capabilities = container.map(Container::capabilities);
        let made = UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            Some(handles.as_ptr().cast()),
            size_of_val(&handles),
            None,
            None,
        )
        .and_then(|_| match &capabilities {
            Some(c) => UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
                Some((c as *const SECURITY_CAPABILITIES).cast()),
                size_of::<SECURITY_CAPABILITIES>(),
                None,
                None,
            ),
            None => Ok(()),
        })
        .and_then(|_| {
            let mut info = STARTUPINFOEXW::default();
            info.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            info.StartupInfo.dwFlags = STARTF_USESTDHANDLES | STARTF_FORCEOFFFEEDBACK;
            info.StartupInfo.hStdInput = in_read.0;
            info.StartupInfo.hStdOutput = out_write.0;
            info.lpAttributeList = list;
            let mut line: Vec<u16> = command_line(program, args).encode_utf16().chain([0]).collect();
            let mut started = PROCESS_INFORMATION::default();
            CreateProcessW(
                &HSTRING::from(program),
                Some(PWSTR(line.as_mut_ptr())),
                None,
                None,
                true,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED | CREATE_NO_WINDOW,
                None,
                PCWSTR::null(),
                &info.StartupInfo,
                &mut started,
            )
            .map(|_| started)
        });
        DeleteProcThreadAttributeList(list);
        let started = made?;
        // The helper's ends are closed here, so nothing else can inherit them now.
        drop((in_read, out_write));
        drop(starting);
        let (process, thread) = (Owned(started.hProcess), Owned(started.hThread));
        let job = match confine(process.0, memory_limit) {
            Ok(job) => job,
            Err(e) => {
                let _ = TerminateProcess(process.0, 1);
                return Err(e.into());
            }
        };
        if ResumeThread(thread.0) == u32::MAX {
            let e = std::io::Error::last_os_error();
            let _ = TerminateProcess(process.0, 1);
            return Err(e);
        }
        Ok((Confined { process, _job: job, contained: container.is_some() }, to_child, from_child))
    }
}

/// `"program" arg arg`: the arguments Rustle passes have no spaces or quotes.
fn command_line(program: &Path, args: &[String]) -> String {
    let mut line = format!("\"{}\"", program.display());
    for a in args {
        // Backslashes only mean something before a quote: none may be inside an
        // argument, or end one that gets quotes around it.
        debug_assert!(!a.contains('"'), "argument needs escaping: {a:?}");
        line.push(' ');
        if a.contains([' ', '\t']) {
            debug_assert!(!a.ends_with('\\'), "argument needs escaping: {a:?}");
            line.push_str(&format!("\"{a}\""));
        } else {
            line.push_str(a);
        }
    }
    line
}

/// Lower this process to low integrity (an AppContainer already is). Returns how
/// locked down Windows says it is; [`Rights::Full`] when it could not lower itself.
pub fn lower_own_rights() -> Rights {
    // SAFETY: no error box may block a crashed helper; the flags are plain bits.
    unsafe {
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
    }
    let low = |rid: Option<u32>| rid.is_some_and(|r| r <= SECURITY_MANDATORY_LOW_RID as u32);
    // A failure shows in the reply; the helper has nowhere to log.
    if !low(integrity_rid()) && (set_low_integrity().is_err() || !low(integrity_rid())) {
        return Rights::Full;
    }
    if super::app_container::inside() { Rights::Contained } else { Rights::Low }
}

fn set_low_integrity() -> windows::core::Result<()> {
    // SAFETY: the token handle and SID are ours and freed below; `buf` holds both
    // `TOKEN_MANDATORY_LABEL` and the copied SID contiguously with 8-byte alignment
    // for the full duration of `SetTokenInformation`.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_DEFAULT | TOKEN_QUERY, &mut token)?;
        let mut sid = PSID::default();
        let made = ConvertStringSidToSidW(w!("S-1-16-4096"), &mut sid);
        let result = made.and_then(|_| {
            let sid_len = GetLengthSid(sid) as usize;
            let header_len = size_of::<TOKEN_MANDATORY_LABEL>();
            let total_bytes = header_len + sid_len;
            let mut buf = vec![0u64; total_bytes.div_ceil(size_of::<u64>())];
            let base = buf.as_mut_ptr().cast::<u8>();
            let sid_dest = base.add(header_len);
            std::ptr::copy_nonoverlapping(sid.0.cast::<u8>(), sid_dest, sid_len);
            let label = TOKEN_MANDATORY_LABEL {
                Label: SID_AND_ATTRIBUTES { Sid: PSID(sid_dest.cast()), Attributes: SE_GROUP_INTEGRITY as u32 },
            };
            std::ptr::write(base.cast::<TOKEN_MANDATORY_LABEL>(), label);
            SetTokenInformation(token, TokenIntegrityLevel, base.cast(), total_bytes as u32)
        });
        if !sid.is_invalid() {
            LocalFree(Some(HLOCAL(sid.0)));
        }
        let _ = CloseHandle(token);
        result
    }
}

/// The integrity level of this process, as its RID (4096 is low).
pub fn integrity_rid() -> Option<u32> {
    // SAFETY: the buffer is sized by the first call and outlives the reads from it.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let mut len = 0u32;
        let _ = GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut len);
        let mut buf = vec![0u64; (len as usize).div_ceil(8).max(1)];
        let got = GetTokenInformation(token, TokenIntegrityLevel, Some(buf.as_mut_ptr().cast()), len, &mut len);
        let _ = CloseHandle(token);
        got.ok()?;
        let label = &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL);
        let count = *GetSidSubAuthorityCount(label.Label.Sid);
        if count == 0 {
            return None;
        }
        Some(*GetSidSubAuthority(label.Label.Sid, count as u32 - 1))
    }
}
