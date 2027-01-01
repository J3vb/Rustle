//! PDF previews in a helper process. Rustle starts itself again with
//! `--pdf-worker`; that copy drops its rights, reads one PDF from stdin, writes the
//! drawn pages to stdout and stops. A PDF that hangs, eats memory or crashes the
//! reader only takes the helper down, never Rustle.

use std::io::{Read, Write};
use std::path::PathBuf;
#[cfg(not(windows))]
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tracing::{debug, info_span, warn};

use super::wire::Rights;
use super::{MAX_BYTES, PdfPreview, render_preview, wire};

/// The argument that starts Rustle as a PDF helper.
pub const WORKER_ARG: &str = "--pdf-worker";
/// How long one PDF may take before its helper is stopped.
pub const TIME_LIMIT: Duration = Duration::from_secs(20);
/// Most memory a helper may use (Windows and Linux enforce it).
#[cfg_attr(not(any(windows, target_os = "linux")), expect(dead_code, reason = "only Windows and Linux enforce it"))]
pub const MEMORY_LIMIT: usize = 1024 * 1_048_576;
/// Most bytes a helper may send back: every page at the pixel cap as 4 bytes a
/// pixel (a PNG that does not compress at all), plus room for the headers.
const MAX_REPLY: usize = super::MAX_PAGES * super::MAX_PAGE_PIXELS as usize * 4 + 1_048_576;
/// Helpers that may run at the same time, so a mail with many PDFs cannot fill memory.
pub const AT_ONCE: usize = 2;

/// The helper's side. Returns the process exit code.
pub fn run_worker() -> i32 {
    let rights = drop_rights();
    let mut input = Vec::new();
    let read = std::io::stdin().lock().take((MAX_BYTES + 5) as u64).read_to_end(&mut input);
    let result = if cfg!(windows) && rights == Rights::Full {
        // Never read an untrusted PDF with the user's full rights.
        Err("could not lock down the PDF reader".into())
    } else {
        match read {
            Ok(_) => wire::decode_request(input).and_then(|(width, data)| {
                std::panic::catch_unwind(|| render_preview(data, width))
                    .unwrap_or_else(|_| Err("the PDF reader gave up on this file".into()))
            }),
            Err(e) => Err(format!("could not read the request: {e}")),
        }
    };
    let reply = wire::encode_reply(rights, &result);
    let mut out = std::io::stdout().lock();
    match out.write_all(&reply).and_then(|_| out.flush()) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

/// Lower this process's rights before it reads anything from the PDF.
fn drop_rights() -> Rights {
    #[cfg(windows)]
    {
        super::sandbox::lower_own_rights()
    }
    #[cfg(not(windows))]
    {
        // Not a sandbox: on Linux the helper keeps the user's rights.
        #[cfg(target_os = "linux")]
        if let Err(e) = limit_memory(MEMORY_LIMIT as u64) {
            warn!(error = %e, "could not limit the PDF helper's memory");
        }
        Rights::Full
    }
}

/// Cap what this process can allocate: past it, allocating fails and the helper stops.
#[cfg(target_os = "linux")]
fn limit_memory(bytes: u64) -> std::io::Result<()> {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    let most = getrlimit(Resource::Data).maximum.map_or(bytes, |m| m.min(bytes));
    // Data, not address space: mapped files and reserved ranges do not count.
    setrlimit(Resource::Data, Rlimit { current: Some(most), maximum: Some(most) })?;
    Ok(())
}

/// Why a helper gave no usable answer.
#[derive(Debug, PartialEq)]
pub enum RunError {
    Start(String),
    TooSlow,
    TooMuch,
    Crashed,
    /// Rustle lost track of the running helper.
    Wait(String),
    /// Nobody wants the preview any more (the mail was closed).
    Cancelled,
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunError::Start(e) => write!(f, "could not start the PDF helper ({e})"),
            RunError::TooSlow => write!(f, "the PDF took too long to draw"),
            RunError::TooMuch => write!(f, "the PDF made the preview too big"),
            RunError::Crashed => write!(f, "the PDF made the preview stop"),
            RunError::Wait(e) => write!(f, "lost track of the PDF helper ({e})"),
            RunError::Cancelled => write!(f, "the preview was no longer needed"),
        }
    }
}

/// Draw a PDF in a helper process: Rustle's own exe with [`WORKER_ARG`]. Blocks;
/// run it in the preview pool (`crate::pdf::in_pool`), which allows [`AT_ONCE`]
/// at a time. Setting `cancel` stops the helper.
pub fn preview_isolated(data: Vec<u8>, width: f32, cancel: &AtomicBool) -> Result<PdfPreview, String> {
    let _span = info_span!("pdf_helper", bytes = data.len()).entered();
    let exe = std::env::current_exe().map_err(|e| format!("could not find Rustle itself ({e})"))?;
    let cmd = HelperCmd { program: exe, args: vec![WORKER_ARG.to_string()] };
    let (out, contained) =
        run_with(&cmd, wire::encode_request(width, data), TIME_LIMIT, MAX_REPLY, cancel).map_err(|e| {
            if e != RunError::Cancelled {
                warn!(error = %e, "PDF helper failed");
            }
            e.to_string()
        })?;
    let reply = wire::decode_reply(&out)?;
    // A helper started in the sandbox must say it is in it: anything less means
    // the locks did not hold, and its pages are not trusted. On Windows every
    // helper starts in it.
    let needed = if contained || cfg!(windows) { Rights::Contained } else { Rights::Full };
    if reply.rights < needed {
        warn!(rights = ?reply.rights, ?needed, "the PDF helper is not locked down; preview refused");
        return Err("could not lock down the PDF reader".into());
    }
    debug!(rights = ?reply.rights, "PDF helper answered");
    reply.result
}

/// A helper program and its arguments.
pub struct HelperCmd {
    pub program: PathBuf,
    pub args: Vec<String>,
}

/// A started helper: its stdin and stdout, and the process.
struct Running {
    stdin: Box<dyn Write + Send>,
    stdout: Box<dyn Read + Send>,
    process: Proc,
    contained: bool,
}

/// The helper process; stopped when dropped while it still runs.
struct Proc(Process);

#[cfg(not(windows))]
type Process = std::process::Child;
#[cfg(windows)]
type Process = super::sandbox::Confined;

/// Start a helper with piped stdin and stdout and no stderr. On Windows it starts
/// suspended, gets only its two pipe handles, goes into its job, and then runs.
#[cfg(not(windows))]
fn start(cmd: &HelperCmd) -> std::io::Result<Running> {
    let mut child = Command::new(&cmd.program)
        .args(&cmd.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let stdin = Box::new(child.stdin.take().expect("piped"));
    let stdout = Box::new(child.stdout.take().expect("piped"));
    Ok(Running { stdin, stdout, process: Proc(child), contained: false })
}

#[cfg(windows)]
fn start(cmd: &HelperCmd) -> std::io::Result<Running> {
    // No sandbox, no preview: a helper that could read the user's files is not
    // started at all.
    let container = super::app_container::Container::for_program(&cmd.program).map_err(|e| {
        warn!(error = %e, "no AppContainer for the PDF reader; preview refused");
        std::io::Error::other(format!("could not set up the PDF reader's sandbox ({e})"))
    })?;
    let (process, stdin, stdout) =
        super::sandbox::spawn_confined(&cmd.program, &cmd.args, MEMORY_LIMIT, Some(&container))?;
    let contained = process.contained;
    Ok(Running { stdin: Box::new(stdin), stdout: Box::new(stdout), process: Proc(process), contained })
}

impl Proc {
    /// Some(true) when it ended well, Some(false) when it failed, None while it runs.
    fn try_wait(&mut self) -> std::io::Result<Option<bool>> {
        #[cfg(not(windows))]
        {
            Ok(self.0.try_wait()?.map(|s| s.success()))
        }
        #[cfg(windows)]
        {
            self.0.try_wait()
        }
    }

    fn stop(&mut self) {
        #[cfg(not(windows))]
        {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
        #[cfg(windows)]
        self.0.kill();
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        // No helper outlives a failed preview.
        if matches!(self.try_wait(), Ok(None)) {
            self.stop();
        }
    }
}

/// Run a helper: give it `input`, wait at most `limit`, read at most `max_out` bytes.
/// The helper is stopped on every way out.
#[cfg(test)]
pub fn run(
    cmd: &HelperCmd,
    input: Vec<u8>,
    limit: Duration,
    max_out: usize,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, RunError> {
    run_with(cmd, input, limit, max_out, cancel).map(|(out, _)| out)
}

/// [`run`], and whether the helper was started in the AppContainer.
fn run_with(
    cmd: &HelperCmd,
    input: Vec<u8>,
    limit: Duration,
    max_out: usize,
    cancel: &AtomicBool,
) -> Result<(Vec<u8>, bool), RunError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(RunError::Cancelled);
    }
    let Running { mut stdin, mut stdout, process: mut child, contained } =
        start(cmd).map_err(|e| RunError::Start(e.to_string()))?;

    // Not joined: the helper may stop before reading it all (that shows in its
    // reply), and the write then ends when the pipe closes.
    std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let mut reader = Some(std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = (&mut stdout).take(max_out as u64 + 1).read_to_end(&mut out);
        out
    }));
    let mut out = None;

    let deadline = Instant::now() + limit;
    let ended_well = loop {
        if reader.as_ref().is_some_and(|r| r.is_finished()) {
            let got = reader.take().expect("checked").join().unwrap_or_default();
            if got.len() > max_out {
                child.stop();
                return Err(RunError::TooMuch);
            }
            out = Some(got);
        }
        match child.try_wait() {
            Ok(Some(well)) => break well,
            Ok(None) if cancel.load(Ordering::Relaxed) => {
                child.stop();
                return Err(RunError::Cancelled);
            }
            Ok(None) if Instant::now() >= deadline => {
                child.stop();
                return Err(RunError::TooSlow);
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(15)),
            Err(e) => {
                child.stop();
                return Err(RunError::Wait(e.to_string()));
            }
        }
    };
    let out = match (out, reader) {
        (Some(out), _) => out,
        (None, Some(reader)) => {
            // The helper has ended, so its output ends too, unless something else
            // still holds the pipe; then do not wait for ever.
            let until = Instant::now() + Duration::from_secs(2);
            while !reader.is_finished() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            if !reader.is_finished() {
                return Err(RunError::Wait("its output did not end".into()));
            }
            reader.join().unwrap_or_default()
        }
        (None, None) => Vec::new(),
    };
    if out.len() > max_out {
        return Err(RunError::TooMuch);
    }
    if !ended_well {
        return Err(RunError::Crashed);
    }
    Ok((out, contained))
}

/// Set on drop: the reading pane holds one per PDF it waits for, so closing the
/// mail stops its helpers and frees their turns.
pub struct Cancel(pub Arc<AtomicBool>);

impl Cancel {
    pub fn new() -> Cancel {
        Cancel(Arc::new(AtomicBool::new(false)))
    }
}

impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;

    static NO: AtomicBool = AtomicBool::new(false);

    /// The limit holds for the whole process, so it is set in a copy of the test program.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_helper_has_a_memory_limit() {
        const CHILD: &str = "RUSTLE_TEST_MEMORY_LIMIT";
        if std::env::var_os(CHILD).is_some() {
            drop_rights();
            assert!(Vec::<u8>::new().try_reserve_exact(MEMORY_LIMIT + 1_048_576).is_err(), "no limit");
            assert!(Vec::<u8>::new().try_reserve_exact(1_048_576).is_ok());
            return;
        }
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "pdf::worker::tests::the_helper_has_a_memory_limit"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && said.contains("1 passed"), "{said}");
    }

    fn sh(script: &str) -> HelperCmd {
        HelperCmd { program: "sh".into(), args: vec!["-c".into(), script.into()] }
    }

    #[test]
    fn the_answer_comes_back() {
        let out = run(&sh("cat"), b"hello".to_vec(), Duration::from_secs(10), 100, &NO).unwrap();
        assert_eq!(out, b"hello");
    }

    /// A PDF that makes the reader loop forever must not hold up the preview.
    #[test]
    fn a_helper_that_hangs_is_stopped() {
        let start = Instant::now();
        let err = run(&sh("sleep 30"), Vec::new(), Duration::from_millis(300), 100, &NO).unwrap_err();
        assert_eq!(err, RunError::TooSlow);
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    }

    #[test]
    fn a_helper_that_sends_too_much_is_refused() {
        let err = run(&sh("head -c 5000 /dev/zero"), Vec::new(), Duration::from_secs(10), 1000, &NO).unwrap_err();
        assert_eq!(err, RunError::TooMuch);
    }

    /// Review finding: a helper that kept going after its reply was too big held
    /// the preview until the time limit.
    #[test]
    fn too_much_output_stops_the_helper_at_once() {
        let start = Instant::now();
        let script = "head -c 5000 /dev/zero; trap '' PIPE; sleep 30";
        let err = run(&sh(script), Vec::new(), Duration::from_secs(20), 1000, &NO).unwrap_err();
        assert_eq!(err, RunError::TooMuch);
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    }

    /// Review finding: leaving a mail must stop its helpers, not let them run on
    /// and hold the turns the next mail needs.
    #[test]
    fn a_cancelled_preview_stops_its_helper() {
        let cancel = Cancel::new();
        let flag = cancel.0.clone();
        let start = Instant::now();
        let waiter = std::thread::spawn(move || run(&sh("sleep 30"), Vec::new(), Duration::from_secs(20), 100, &flag));
        std::thread::sleep(Duration::from_millis(200));
        drop(cancel);
        assert_eq!(waiter.join().unwrap().unwrap_err(), RunError::Cancelled);
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    }

    #[test]
    fn a_helper_that_crashes_is_reported() {
        let err = run(&sh("cat >/dev/null; exit 3"), vec![0; 100_000], Duration::from_secs(10), 100, &NO).unwrap_err();
        assert_eq!(err, RunError::Crashed);
    }

    /// Review finding: something else holding the output pipe kept Rustle waiting
    /// after the helper had ended.
    #[test]
    fn an_output_that_does_not_end_is_not_waited_for() {
        let start = Instant::now();
        let err = run(&sh("(sleep 30 &) ; exit 0"), Vec::new(), Duration::from_secs(20), 100, &NO).unwrap_err();
        assert!(matches!(err, RunError::Wait(_)), "{err:?}");
        assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
    }

    #[test]
    fn a_helper_that_ignores_its_input_does_not_block() {
        let out = run(&sh("echo done"), vec![0; 4_000_000], Duration::from_secs(10), 100, &NO).unwrap();
        assert_eq!(out, b"done\n");
    }

    #[test]
    fn a_missing_helper_is_a_start_error() {
        let err = run(
            &HelperCmd { program: "/no/such/rustle".into(), args: Vec::new() },
            Vec::new(),
            Duration::from_secs(1),
            100,
            &NO,
        )
        .unwrap_err();
        assert!(matches!(err, RunError::Start(_)), "{err:?}");
    }
}

/// The same checks with Windows programs, through the job-object start.
#[cfg(test)]
#[cfg(windows)]
mod windows_tests {
    use super::*;
    use std::process::{Command, Stdio};

    static NO: AtomicBool = AtomicBool::new(false);

    fn system(exe: &str, args: &[&str]) -> HelperCmd {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        HelperCmd {
            program: PathBuf::from(root).join("System32").join(exe),
            args: args.iter().map(|a| a.to_string()).collect(),
        }
    }

    #[test]
    fn the_answer_comes_back_through_the_confined_start() {
        let out =
            run(&system("findstr.exe", &["^"]), b"hello\r\n".to_vec(), Duration::from_secs(20), 100, &NO).unwrap();
        assert_eq!(String::from_utf8_lossy(&out).trim(), "hello");
    }

    #[test]
    fn a_helper_that_hangs_is_stopped() {
        let start = Instant::now();
        // A loop that never ends (ping, used before, has no network in the sandbox).
        // /q: no echo of each turn, so it writes nothing.
        let cmd = system("cmd.exe", &["/d", "/q", "/c", "for /l %i in (1,0,2) do rem"]);
        assert_eq!(run(&cmd, Vec::new(), Duration::from_millis(500), 100_000, &NO).unwrap_err(), RunError::TooSlow);
        assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
    }

    #[test]
    fn a_missing_helper_is_a_start_error() {
        let err = run(&system("no-such-rustle.exe", &[]), Vec::new(), Duration::from_secs(1), 100, &NO).unwrap_err();
        assert!(matches!(err, RunError::Start(_)), "{err:?}");
    }

    /// Run `cmd` in the AppContainer and its job; returns what it wrote.
    fn contained(cmd: &HelperCmd) -> Vec<u8> {
        let container = crate::pdf::app_container::Container::for_program(&cmd.program).unwrap();
        let (process, stdin, mut stdout) =
            crate::pdf::sandbox::spawn_confined(&cmd.program, &cmd.args, MEMORY_LIMIT, Some(&container)).unwrap();
        assert!(process.contained);
        drop(stdin);
        let mut out = Vec::new();
        stdout.read_to_end(&mut out).unwrap();
        let start = Instant::now();
        while process.try_wait().unwrap().is_none() {
            assert!(start.elapsed() < Duration::from_secs(20), "the program did not end");
            std::thread::sleep(Duration::from_millis(20));
        }
        out
    }

    /// Rustle's own exe, built next to this test's folder by `cargo test`.
    fn rustle_exe() -> PathBuf {
        // The test exe sits somewhere under target\debug (build\…\out or deps).
        let test = std::env::current_exe().unwrap();
        test.ancestors()
            .map(|dir| dir.join("rustle.exe"))
            .find(|exe| exe.is_file())
            .expect("cargo test builds rustle.exe next to its tests")
    }

    /// Security: the real helper runs in the AppContainer, says so, and still draws.
    #[test]
    fn the_real_helper_draws_inside_the_app_container() {
        let cmd = HelperCmd { program: rustle_exe(), args: vec![WORKER_ARG.to_string()] };
        let input = wire::encode_request(320.0, crate::pdf::tests::sample_pdf());
        let (out, contained) = run_with(&cmd, input, TIME_LIMIT, MAX_REPLY, &NO).unwrap();
        assert!(contained, "started in the container");
        let reply = wire::decode_reply(&out).unwrap();
        assert_eq!(reply.rights, Rights::Contained);
        assert_eq!(reply.result.unwrap().total_pages, 2);
    }

    /// Regression: tests that made the container at the same time failed now and
    /// then with 0x8007000A while Windows built the profile.
    #[test]
    fn the_container_can_be_made_from_many_threads_at_once() {
        let program = system("findstr.exe", &[]).program;
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let program = program.clone();
                std::thread::spawn(move || crate::pdf::app_container::Container::for_program(&program).map(|_| ()))
            })
            .collect();
        for t in threads {
            t.join().unwrap().unwrap();
        }
    }

    /// Security: a program in the container cannot read a file in the user's folders.
    #[test]
    fn a_contained_program_cannot_read_the_users_files() {
        let dir = tempfile::tempdir().unwrap();
        let secret = dir.path().join("secret.txt");
        std::fs::write(&secret, "the-secret-words\r\n").unwrap();
        let path = secret.to_string_lossy().to_string();
        assert!(!path.contains(' '), "the runner's temp folder has no spaces: {path}");
        let mine = {
            let _starting = crate::spawn::lock();
            Command::new(system("findstr.exe", &[]).program).args(["secret", &path]).output().unwrap()
        };
        assert!(String::from_utf8_lossy(&mine.stdout).contains("the-secret-words"), "Rustle itself can read it");
        let out = contained(&system("findstr.exe", &["secret", &path]));
        assert!(!String::from_utf8_lossy(&out).contains("the-secret-words"), "the container read the file");
    }

    /// Security: a program in the container cannot reach a port on this PC.
    #[test]
    fn a_contained_program_cannot_use_the_network() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://127.0.0.1:{}/", listener.local_addr().unwrap().port());
        let curl = system("curl.exe", &["-s", "-m", "3", &url]);
        contained(&curl);
        assert!(listener.accept().is_err(), "the container reached the port");
        // The same program outside the container does connect, so the check works.
        let mut outside = {
            let _starting = crate::spawn::lock();
            Command::new(&curl.program).args(&curl.args).stdout(Stdio::null()).spawn().unwrap()
        };
        let start = Instant::now();
        let connected = loop {
            if listener.accept().is_ok() {
                break true;
            }
            if start.elapsed() > Duration::from_secs(10) {
                break false;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let _ = outside.kill();
        let _ = outside.wait();
        assert!(connected, "curl outside the container should reach the port");
    }
}
