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

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::mpsc;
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
    /// Closes when the thread has let go of the object.
    ended: mpsc::Receiver<()>,
    /// Asked jobs that ran out of time and still run: later questions get no answer at
    /// once instead of waiting behind them.
    late: Arc<AtomicUsize>,
    name: String,
}

/// Where one asked job is: running, answered in time, or given up on.
const RUNNING: u8 = 0;
const DONE: u8 = 1;
const GIVEN_UP: u8 = 2;

impl<T: 'static> Worker<T> {
    /// Start a thread named `name` and make the object there. `None` when there is no
    /// object (or no thread, or making it took too long).
    pub(crate) fn start(name: &str, make: impl FnOnce() -> Option<T> + Send + 'static) -> Option<Self> {
        Self::spawn(name, false, make)
    }

    /// As [`Worker::start`], for an object Windows only makes in a single-threaded
    /// apartment (the taskbar's). Its jobs are only calls out of the thread; nothing
    /// calls into it, so it needs no window messages.
    #[cfg(windows)]
    pub(crate) fn start_single_threaded(name: &str, make: impl FnOnce() -> Option<T> + Send + 'static) -> Option<Self> {
        Self::spawn(name, true, make)
    }

    fn spawn(name: &str, single_threaded: bool, make: impl FnOnce() -> Option<T> + Send + 'static) -> Option<Self> {
        let (jobs, inbox) = mpsc::channel::<Job<T>>();
        let (made, is_made) = mpsc::sync_channel::<bool>(1);
        let (end, ended) = mpsc::sync_channel::<()>(0);
        let spawned = std::thread::Builder::new().name(name.into()).spawn(move || {
            // Dropped last: after the object.
            let _end = end;
            #[cfg(windows)]
            if single_threaded {
                crate::com::ensure();
            } else {
                crate::com::join_free_threaded();
            }
            #[cfg(not(windows))]
            let _ = single_threaded;
            let Some(object) = make() else {
                let _ = made.send(false);
                return;
            };
            let _ = made.send(true);
            while let Ok(job) = inbox.recv() {
                job(&object);
            }
        });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, name, "could not start a worker thread");
            return None;
        }
        match is_made.recv_timeout(START_WITHIN) {
            Ok(true) => Some(Self { jobs: Some(jobs), ended, late: Arc::default(), name: name.into() }),
            Ok(false) => None,
            Err(_) => {
                tracing::warn!(name, "a Windows part took too long to start; going on without it");
                None
            }
        }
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
        if self.late.load(Ordering::SeqCst) > 0 {
            return None;
        }
        let (answer, answered) = mpsc::sync_channel(1);
        let state = Arc::new(AtomicU8::new(RUNNING));
        let (job_state, late) = (state.clone(), self.late.clone());
        let sent = self.send(Box::new(move |object| {
            let _ = answer.send(job(object));
            if job_state.compare_exchange(RUNNING, DONE, Ordering::SeqCst, Ordering::SeqCst).is_err() {
                late.fetch_sub(1, Ordering::SeqCst);
            }
        }));
        if !sent {
            return None;
        }
        match answered.recv_timeout(within) {
            Ok(got) => Some(got),
            Err(_) => {
                if state.compare_exchange(RUNNING, GIVEN_UP, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                    self.late.fetch_add(1, Ordering::SeqCst);
                    tracing::warn!(name = %self.name, "a Windows part did not answer in time");
                    None
                } else {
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
        self.jobs.as_ref().is_some_and(|jobs| jobs.send(job).is_ok())
    }
}

impl<T> Drop for Worker<T> {
    fn drop(&mut self) {
        self.jobs = None;
        if self.late.load(Ordering::SeqCst) > 0 {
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
        while worker.late.load(Ordering::SeqCst) > 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(worker.ask(|_| 2), Some(2), "answers again once the late one is done");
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
