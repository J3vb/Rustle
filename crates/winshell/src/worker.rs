//! A thread of its own for one Windows object (spell checker, voice, taskbar button).
//!
//! A COM call made on the window's thread can let Windows hand that thread its own
//! window messages while it waits. GPUI is busy with the call at that moment, so it drops
//! those messages ("RefCell already borrowed": a frame or a click is lost). On a thread of
//! its own the object can wait as long as it likes: the window's thread waits on a plain
//! channel, which hands it nothing. The thread is in COM's free-threaded apartment, so
//! it never has to handle window messages itself. The object is also let go on its own
//! thread, and that is waited for: never at the very end of the program, where letting go
//! of a COM object can hang it.

#[cfg(any(windows, test))]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

type Job<T> = Box<dyn FnOnce(&T) + Send>;

/// Longest wait for an answer. After it the caller goes on without one.
const ANSWER_WITHIN: Duration = Duration::from_secs(2);

/// Longest wait for the object to be made (the first spell checker takes a moment).
const START_WITHIN: Duration = Duration::from_secs(10);

/// Longest wait, when the worker goes, for its thread to let go of the object.
const END_WITHIN: Duration = Duration::from_secs(2);

/// Runs jobs on the object, one at a time, on the object's own thread. Dropping this
/// ends the thread, after the jobs already sent, and waits (a little) until the object
/// is let go there.
pub(crate) struct Worker<T> {
    /// `None` only while dropping.
    jobs: Option<mpsc::Sender<Job<T>>>,
    /// Win32 auto-reset event signaled when a job is queued or the channel closes so
    /// single-threaded COM workers sleep in `MsgWaitForMultipleObjects` without polling.
    #[cfg(windows)]
    wake: Option<Arc<WakeEvent>>,
    /// Closes when the thread has let go of the object.
    ended: mpsc::Receiver<()>,
    /// Asked jobs that ran out of time and still run: later questions get no answer at
    /// once instead of waiting behind them. Guarded by a mutex so timeout marking and
    /// completion decrement cannot race or underflow.
    late: Arc<Mutex<usize>>,
    /// True while the worker thread is still running.
    #[cfg(any(windows, test))]
    alive: Arc<AtomicBool>,
    name: String,
}

/// Where one asked job is: running, answered in time, or given up on.
const RUNNING: u8 = 0;
const DONE: u8 = 1;
const GIVEN_UP: u8 = 2;

/// Ensures `late` is decremented even if a timed-out job panics while unwinding.
struct FinishGuard {
    status: Arc<AtomicU8>,
    late: Arc<Mutex<usize>>,
}

impl Drop for FinishGuard {
    fn drop(&mut self) {
        let mut late = self.late.lock().unwrap_or_else(|e| e.into_inner());
        if self.status.swap(DONE, Ordering::SeqCst) == GIVEN_UP {
            *late = late.saturating_sub(1);
        }
    }
}

#[cfg(any(windows, test))]
struct AliveGuard(Arc<AtomicBool>);

#[cfg(any(windows, test))]
impl Drop for AliveGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

#[cfg(windows)]
struct WakeEvent(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
#[expect(unsafe_code, reason = "Win32 event handles are thread-safe kernel objects closed on final Drop")]
// SAFETY: Win32 event handles may be signaled/waited on across threads; closed only in Drop.
unsafe impl Send for WakeEvent {}

#[cfg(windows)]
#[expect(unsafe_code, reason = "Win32 event handles are thread-safe kernel objects closed on final Drop")]
// SAFETY: Win32 event handles may be signaled/waited on concurrently; closed only in Drop.
unsafe impl Sync for WakeEvent {}

#[cfg(windows)]
impl WakeEvent {
    fn new() -> Option<Arc<Self>> {
        use windows::Win32::System::Threading::CreateEventW;
        use windows::core::PCWSTR;
        // SAFETY: anonymous auto-reset event with default security attributes.
        #[expect(unsafe_code, reason = "creates an anonymous Win32 auto-reset event")]
        let handle = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }.ok()?;
        Some(Arc::new(Self(handle)))
    }

    fn signal(&self) {
        use windows::Win32::System::Threading::SetEvent;
        // SAFETY: `self.0` is an open Win32 event handle owned by this `Arc`.
        #[expect(unsafe_code, reason = "signals this worker's Win32 wake event")]
        unsafe {
            let _ = SetEvent(self.0);
        }
    }
}

#[cfg(windows)]
impl Drop for WakeEvent {
    fn drop(&mut self) {
        use windows::Win32::Foundation::CloseHandle;
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an owned Win32 handle not closed elsewhere.
            #[expect(unsafe_code, reason = "closes this worker's Win32 wake event")]
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

#[cfg(windows)]
fn pump_messages() {
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage};
    let mut msg = MSG::default();
    // SAFETY: plain message pump for this worker's own STA thread; `msg` lives on the stack.
    #[expect(unsafe_code, reason = "pumps COM STA messages on this worker thread")]
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(windows)]
fn wait_for_wake_or_message(wake: &WakeEvent) {
    use windows::Win32::System::Threading::INFINITE;
    use windows::Win32::UI::WindowsAndMessaging::{MsgWaitForMultipleObjects, QS_ALLINPUT};
    let handles = [wake.0];
    // SAFETY: `wake.0` stays open for the duration of the wait; `QS_ALLINPUT` wakes on any message.
    #[expect(unsafe_code, reason = "sleeps until a job event or STA window message arrives")]
    unsafe {
        let _ = MsgWaitForMultipleObjects(Some(&handles), false, INFINITE, QS_ALLINPUT);
    }
}

impl<T: 'static> Worker<T> {
    /// Start a thread named `name` and make the object there. `None` when there is no
    /// object (or no thread, or making it took too long).
    pub(crate) fn start(name: &str, make: impl FnOnce() -> Option<T> + Send + 'static) -> Option<Self> {
        Self::spawn(name, false, make)
    }

    /// As [`Worker::start`], for an object Windows only makes in a single-threaded
    /// apartment (the taskbar's). Pumps pending Win32 messages between jobs so COM
    /// marshaling never stalls.
    #[cfg(windows)]
    pub(crate) fn start_single_threaded(name: &str, make: impl FnOnce() -> Option<T> + Send + 'static) -> Option<Self> {
        Self::spawn(name, true, make)
    }

    fn spawn(name: &str, single_threaded: bool, make: impl FnOnce() -> Option<T> + Send + 'static) -> Option<Self> {
        let (jobs, inbox) = mpsc::channel::<Job<T>>();
        let (made, is_made) = mpsc::sync_channel::<bool>(1);
        let (end, ended) = mpsc::sync_channel::<()>(0);
        #[cfg(windows)]
        let wake = if single_threaded { WakeEvent::new() } else { None };
        #[cfg(windows)]
        let wake_for_thread = wake.clone();
        #[cfg(any(windows, test))]
        let alive = Arc::new(AtomicBool::new(true));
        #[cfg(any(windows, test))]
        let alive_for_thread = Arc::clone(&alive);
        let spawned = std::thread::Builder::new().name(name.into()).spawn(move || {
            // Drop order (reverse): `object` -> `_com` (`CoUninitialize`) -> `_alive` -> `_end`.
            let _end = end;
            #[cfg(any(windows, test))]
            let _alive = AliveGuard(alive_for_thread);
            #[cfg(windows)]
            let _com = if single_threaded { crate::com::init_sta() } else { crate::com::init_mta() };
            #[cfg(not(windows))]
            let _ = single_threaded;
            let Some(object) = make() else {
                let _ = made.send(false);
                return;
            };
            let _ = made.send(true);
            #[cfg(windows)]
            if single_threaded {
                if let Some(wake) = wake_for_thread {
                    'sta: loop {
                        pump_messages();
                        loop {
                            match inbox.try_recv() {
                                Ok(job) => {
                                    job(&object);
                                    pump_messages();
                                }
                                Err(mpsc::TryRecvError::Empty) => break,
                                Err(mpsc::TryRecvError::Disconnected) => break 'sta,
                            }
                        }
                        wait_for_wake_or_message(&wake);
                    }
                } else {
                    loop {
                        pump_messages();
                        match inbox.recv_timeout(Duration::from_millis(50)) {
                            Ok(job) => job(&object),
                            Err(mpsc::RecvTimeoutError::Timeout) => continue,
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                }
                pump_messages();
                return;
            }
            while let Ok(job) = inbox.recv() {
                job(&object);
            }
        });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, name, "could not start a worker thread");
            return None;
        }
        match is_made.recv_timeout(START_WITHIN) {
            Ok(true) => Some(Self {
                jobs: Some(jobs),
                #[cfg(windows)]
                wake,
                ended,
                late: Arc::new(Mutex::new(0)),
                #[cfg(any(windows, test))]
                alive,
                name: name.into(),
            }),
            Ok(false) => None,
            Err(_) => {
                tracing::warn!(name, "a Windows part took too long to start; going on without it");
                None
            }
        }
    }

    /// True while the worker thread has not exited.
    #[cfg(any(windows, test))]
    pub(crate) fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    /// Run `job` on the object and wait for its answer. `None` when the thread is gone,
    /// the answer did not come in time, or an earlier question still has not been
    /// answered (then at once: a stuck Windows part never holds the window twice).
    pub(crate) fn ask<R: Send + 'static>(&self, job: impl FnOnce(&T) -> R + Send + 'static) -> Option<R> {
        self.ask_within(ANSWER_WITHIN, job)
    }

    /// As [`Worker::ask`], with a wait of `within` (for a question asked often, where no
    /// answer has a sensible meaning).
    pub(crate) fn ask_within<R: Send + 'static>(
        &self,
        within: Duration,
        job: impl FnOnce(&T) -> R + Send + 'static,
    ) -> Option<R> {
        if self.late_count() > 0 {
            return None;
        }
        let (answer, answered) = mpsc::sync_channel(1);
        let status = Arc::new(AtomicU8::new(RUNNING));
        let guard = FinishGuard { status: status.clone(), late: self.late.clone() };
        let sent = self.send(Box::new(move |object| {
            let _guard = guard;
            let _ = answer.send(job(object));
        }));
        if !sent {
            return None;
        }
        match answered.recv_timeout(within) {
            Ok(got) => Some(got),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                // Worker exited or job panicked; never poison `late`.
                None
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let mut late = self.late.lock().unwrap_or_else(|e| e.into_inner());
                if status.load(Ordering::SeqCst) == RUNNING {
                    status.store(GIVEN_UP, Ordering::SeqCst);
                    *late += 1;
                    drop(late);
                    tracing::warn!(name = %self.name, "a Windows part did not answer in time");
                    None
                } else {
                    drop(late);
                    // Answered just now, after all.
                    answered.try_recv().ok()
                }
            }
        }
    }

    /// Run `job` on the object without waiting for it.
    pub(crate) fn tell(&self, job: impl FnOnce(&T) + Send + 'static) {
        self.send(Box::new(job));
    }

    /// Hand a job to the thread. False when the thread is gone.
    fn send(&self, job: Job<T>) -> bool {
        let sent = self.jobs.as_ref().is_some_and(|jobs| jobs.send(job).is_ok());
        #[cfg(windows)]
        if sent && let Some(wake) = &self.wake {
            wake.signal();
        }
        sent
    }
}

impl<T> Worker<T> {
    fn late_count(&self) -> usize {
        *self.late.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl<T> Drop for Worker<T> {
    fn drop(&mut self) {
        self.jobs = None;
        #[cfg(windows)]
        if let Some(wake) = &self.wake {
            wake.signal();
        }
        if self.late_count() > 0 {
            // Stuck: waiting would only hold the window once more. The thread lets go of
            // the object on its own once its jobs are done.
            tracing::warn!(name = %self.name, "a stuck Windows part is left to stop on its own");
            return;
        }
        if let Err(mpsc::RecvTimeoutError::Timeout) = self.ended.recv_timeout(END_WITHIN) {
            tracing::warn!(name = %self.name, "a Windows part did not stop in time");
        }
    }
}

/// Run one job on a thread of its own and wait for its answer: as long as making a
/// worker's object may take, as the job may be the first use of a Windows part.
pub(crate) fn once<R: Send + 'static>(name: &str, job: impl FnOnce() -> R + Send + 'static) -> Option<R> {
    let (answer, answered) = mpsc::sync_channel(1);
    let worker = Worker::start(name, move || {
        let _ = answer.send(job());
        Some(())
    })?;
    drop(worker);
    answered.try_recv().ok()
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    #[test]
    fn jobs_run_on_the_objects_own_thread_in_order() {
        let worker = Worker::start("test-worker", || Some(Cell::new(0))).unwrap();
        let here = std::thread::current().id();
        assert_ne!(worker.ask(|_| std::thread::current().id()), Some(here));
        worker.tell(|n| n.set(n.get() + 1));
        worker.tell(|n| n.set(n.get() * 10));
        assert_eq!(worker.ask(|n| n.get()), Some(10), "told jobs ran first, in order");
    }

    #[test]
    fn after_a_late_answer_later_questions_do_not_wait_until_it_is_done() {
        let worker = Worker::start("test-worker", || Some(())).unwrap();
        let (go, wait) = mpsc::channel::<()>();
        assert_eq!(worker.ask(move |_| wait.recv().is_ok()), None, "first question runs late");
        let started = std::time::Instant::now();
        assert_eq!(worker.ask(|_| 1), None);
        assert!(started.elapsed() < Duration::from_millis(500), "no second wait");
        go.send(()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while worker.late_count() > 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(worker.ask(|_| 2), Some(2), "answers again once the late one is done");
    }

    #[test]
    fn disconnected_worker_does_not_poison_late_counter() {
        let worker = Worker::start("test-panic", || Some(())).unwrap();
        assert!(worker.is_alive());
        let got: Option<()> = worker.ask(|_| panic!("boom"));
        assert_eq!(got, None);
        assert_eq!(worker.late_count(), 0, "Disconnected must not increment late");
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while worker.is_alive() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!worker.is_alive());
    }

    #[test]
    fn rapid_timeout_and_completion_never_underflows_late() {
        let worker = Worker::start("test-race", || Some(())).unwrap();
        for _ in 0..50 {
            let _ = worker.ask_within(Duration::from_micros(50), |_| {
                std::thread::sleep(Duration::from_micros(60));
                1u32
            });
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while worker.late_count() > 0 && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(worker.late_count(), 0);
        }
        assert_eq!(worker.ask(|_| 7), Some(7));
    }

    #[test]
    fn no_object_means_no_worker() {
        assert!(Worker::<()>::start("test-worker", || None).is_none());
    }

    #[test]
    fn a_slow_job_does_not_hold_the_caller_forever() {
        let worker = Worker::start("test-worker", || Some(())).unwrap();
        let started = std::time::Instant::now();
        assert_eq!(worker.ask(|_| std::thread::sleep(ANSWER_WITHIN * 2)), None);
        assert!(started.elapsed() < ANSWER_WITHIN * 2);
    }

    #[test]
    fn the_object_is_let_go_on_its_own_thread_when_the_worker_goes() {
        struct Noted(Arc<AtomicBool>, std::thread::ThreadId);
        impl Drop for Noted {
            fn drop(&mut self) {
                self.0.store(std::thread::current().id() != self.1, Ordering::SeqCst);
            }
        }
        let dropped_elsewhere = Arc::new(AtomicBool::new(false));
        let (noted, here) = (dropped_elsewhere.clone(), std::thread::current().id());
        let worker = Worker::start("test-worker", move || Some(Noted(noted, here))).unwrap();
        drop(worker);
        assert!(dropped_elsewhere.load(Ordering::SeqCst), "let go before the drop returned");
    }

    #[test]
    fn once_gives_the_answer() {
        assert_eq!(once("test-once", || 6 * 7), Some(42));
    }

    #[test]
    fn once_waits_longer_than_an_ordinary_answer() {
        let slow = || {
            std::thread::sleep(ANSWER_WITHIN + Duration::from_millis(300));
            "slow first start"
        };
        assert_eq!(once("test-once", slow), Some("slow first start"));
    }
}
