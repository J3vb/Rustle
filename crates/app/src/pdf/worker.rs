//! PDF previews in a helper process. Rustle starts itself again with
//! `--pdf-worker`; that copy drops its rights, reads one PDF from stdin, writes the
//! drawn pages to stdout and stops. A PDF that hangs, eats memory or crashes the
//! reader only takes the helper down, never Rustle.

use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use tracing::{debug, info_span, warn};

use super::{MAX_BYTES, PdfPreview, render_preview, wire};

/// The argument that starts Rustle as a PDF helper.
pub const WORKER_ARG: &str = "--pdf-worker";
/// How long one PDF may take before its helper is stopped.
pub const TIME_LIMIT: Duration = Duration::from_secs(20);
/// Most memory a helper may use (Windows enforces it).
#[cfg_attr(not(windows), allow(dead_code))]
pub const MEMORY_LIMIT: usize = 1024 * 1_048_576;
/// Most bytes a helper may send back: every page at the pixel cap as 4 bytes a
/// pixel (a PNG that does not compress at all), plus room for the headers.
const MAX_REPLY: usize = super::MAX_PAGES * super::MAX_PAGE_PIXELS as usize * 4 + 1_048_576;
/// Helpers that may run at the same time, so a mail with many PDFs cannot fill memory.
const AT_ONCE: usize = 2;

/// The helper's side. Returns the process exit code.
pub fn run_worker() -> i32 {
    let sandboxed = drop_rights();
    let mut input = Vec::new();
    let read = std::io::stdin().lock().take((MAX_BYTES + 5) as u64).read_to_end(&mut input);
    let result = if cfg!(windows) && !sandboxed {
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
    let reply = wire::encode_reply(sandboxed, &result);
    let mut out = std::io::stdout().lock();
    match out.write_all(&reply).and_then(|_| out.flush()) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

/// Lower this process's rights before it reads anything from the PDF.
fn drop_rights() -> bool {
    #[cfg(windows)]
    {
        super::sandbox::lower_own_rights()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Why a helper gave no usable answer.
#[derive(Debug, PartialEq)]
pub enum RunError {
    Start(String),
    TooSlow,
    TooMuch,
    Crashed,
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
            RunError::Cancelled => write!(f, "the preview was no longer needed"),
        }
    }
}

/// Draw a PDF in a helper process: Rustle's own exe with [`WORKER_ARG`]. Blocks;
/// call it from a thread of its own, holding a [`Turn`]. Setting `cancel` stops
/// the helper.
pub fn preview_isolated(data: Vec<u8>, width: f32, _turn: &Turn, cancel: &AtomicBool) -> Result<PdfPreview, String> {
    let _span = info_span!("pdf_helper", bytes = data.len()).entered();
    let exe = std::env::current_exe().map_err(|e| format!("could not find Rustle itself ({e})"))?;
    let mut cmd = Command::new(exe);
    cmd.arg(WORKER_ARG);
    let out = run(cmd, wire::encode_request(width, data), TIME_LIMIT, MAX_REPLY, cancel).map_err(|e| {
        if e != RunError::Cancelled {
            warn!(error = %e, "PDF helper failed");
        }
        e.to_string()
    })?;
    let reply = wire::decode_reply(&out)?;
    if cfg!(windows) && !reply.sandboxed {
        warn!("the PDF helper could not lower its rights; preview refused");
        return Err("could not lock down the PDF reader".into());
    }
    debug!(sandboxed = reply.sandboxed, "PDF helper answered");
    reply.result
}

/// Run a helper: give it `input`, wait at most `limit`, read at most `max_out` bytes.
/// The helper is stopped on every way out.
pub fn run(
    mut cmd: Command,
    input: Vec<u8>,
    limit: Duration,
    max_out: usize,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, RunError> {
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = Stopper(cmd.spawn().map_err(|e| RunError::Start(e.to_string()))?);
    // The helper waits for its input, so it can do nothing before the limits are on.
    #[cfg(windows)]
    let _job = super::sandbox::confine(&child.0, MEMORY_LIMIT).map_err(|e| RunError::Start(e.to_string()))?;

    let mut stdin = child.0.stdin.take().expect("piped");
    let writer = std::thread::spawn(move || {
        // The helper may stop before reading it all; that shows in its reply.
        let _ = stdin.write_all(&input);
    });
    let mut stdout = child.0.stdout.take().expect("piped");
    let mut reader = Some(std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = (&mut stdout).take(max_out as u64 + 1).read_to_end(&mut out);
        out
    }));
    let mut out = None;

    let deadline = Instant::now() + limit;
    let status = loop {
        if reader.as_ref().is_some_and(|r| r.is_finished()) {
            let got = reader.take().expect("checked").join().unwrap_or_default();
            if got.len() > max_out {
                child.stop();
                return Err(RunError::TooMuch);
            }
            out = Some(got);
        }
        match child.0.try_wait() {
            Ok(Some(status)) => break status,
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
                return Err(RunError::Start(e.to_string()));
            }
        }
    };
    let out = match (out, reader) {
        (Some(out), _) => out,
        (None, Some(reader)) => reader.join().unwrap_or_default(),
        (None, None) => Vec::new(),
    };
    let _ = writer.join();
    if out.len() > max_out {
        return Err(RunError::TooMuch);
    }
    if !status.success() {
        return Err(RunError::Crashed);
    }
    Ok(out)
}

/// Stops the child when dropped, so no helper outlives a failed preview.
struct Stopper(Child);

impl Stopper {
    fn stop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for Stopper {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            self.stop();
        }
    }
}

/// A turn to work on a PDF. Only [`AT_ONCE`] exist at a time, so a mail with many
/// big PDFs holds at most that many in memory; the rest wait before loading theirs.
pub struct Turn;

static RUNNING: Mutex<usize> = Mutex::new(0);
static FREED: Condvar = Condvar::new();

impl Turn {
    /// Wait for a turn. None when `cancel` is set while waiting.
    pub fn enter(cancel: &AtomicBool) -> Option<Turn> {
        let mut n = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        while *n >= AT_ONCE {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            n = FREED.wait_timeout(n, Duration::from_millis(100)).unwrap_or_else(|e| e.into_inner()).0;
        }
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        *n += 1;
        Some(Turn)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        *RUNNING.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        FREED.notify_one();
    }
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    static NO: AtomicBool = AtomicBool::new(false);

    fn sh(script: &str) -> Command {
        let mut c = Command::new("sh");
        c.args(["-c", script]);
        c
    }

    #[test]
    fn the_answer_comes_back() {
        let out = run(sh("cat"), b"hello".to_vec(), Duration::from_secs(10), 100, &NO).unwrap();
        assert_eq!(out, b"hello");
    }

    /// A PDF that makes the reader loop forever must not hold up the preview.
    #[test]
    fn a_helper_that_hangs_is_stopped() {
        let start = Instant::now();
        let err = run(sh("sleep 30"), Vec::new(), Duration::from_millis(300), 100, &NO).unwrap_err();
        assert_eq!(err, RunError::TooSlow);
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    }

    #[test]
    fn a_helper_that_sends_too_much_is_refused() {
        let err = run(sh("head -c 5000 /dev/zero"), Vec::new(), Duration::from_secs(10), 1000, &NO).unwrap_err();
        assert_eq!(err, RunError::TooMuch);
    }

    /// Review finding: a helper that kept going after its reply was too big held
    /// the preview until the time limit.
    #[test]
    fn too_much_output_stops_the_helper_at_once() {
        let start = Instant::now();
        let script = "head -c 5000 /dev/zero; trap '' PIPE; sleep 30";
        let err = run(sh(script), Vec::new(), Duration::from_secs(20), 1000, &NO).unwrap_err();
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
        let waiter = std::thread::spawn(move || run(sh("sleep 30"), Vec::new(), Duration::from_secs(20), 100, &flag));
        std::thread::sleep(Duration::from_millis(200));
        drop(cancel);
        assert_eq!(waiter.join().unwrap().unwrap_err(), RunError::Cancelled);
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    }

    #[test]
    fn a_cancelled_wait_for_a_turn_gives_up() {
        let flag = AtomicBool::new(true);
        assert!(Turn::enter(&flag).is_none());
    }

    #[test]
    fn a_helper_that_crashes_is_reported() {
        let err = run(sh("cat >/dev/null; exit 3"), vec![0; 100_000], Duration::from_secs(10), 100, &NO).unwrap_err();
        assert_eq!(err, RunError::Crashed);
    }

    #[test]
    fn a_helper_that_ignores_its_input_does_not_block() {
        let out = run(sh("echo done"), vec![0; 4_000_000], Duration::from_secs(10), 100, &NO).unwrap();
        assert_eq!(out, b"done\n");
    }

    #[test]
    fn a_missing_helper_is_a_start_error() {
        let err = run(Command::new("/no/such/rustle"), Vec::new(), Duration::from_secs(1), 100, &NO).unwrap_err();
        assert!(matches!(err, RunError::Start(_)), "{err:?}");
    }
}
