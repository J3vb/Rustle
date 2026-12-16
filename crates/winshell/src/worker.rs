//! A thread of its own for one Windows object (spell checker, voice, taskbar button).
//!
//! A COM call made on the window's thread can let Windows hand that thread its own
//! window messages while it waits. GPUI is busy with the call at that moment, so it drops
//! those messages ("RefCell already borrowed": a frame or a click is lost). On a thread of
//! its own the object can wait as long as it likes: the window's thread waits on a plain
//! channel, which hands it nothing. The object is also let go on its own thread, never
//! at the very end of the program, where letting go of a COM object can hang it.

use std::sync::mpsc;
use std::time::Duration;

type Job<T> = Box<dyn FnOnce(&T) + Send>;

/// Longest wait for an answer. After it the caller goes on without one.
const ANSWER_WITHIN: Duration = Duration::from_secs(2);

/// Longest wait for the object to be made (the first spell checker takes a moment).
const START_WITHIN: Duration = Duration::from_secs(10);

/// Runs jobs on the object, one at a time, on the object's own thread. Dropping this
/// ends the thread, after the jobs already sent; the object goes with it.
pub(crate) struct Worker<T> {
    jobs: mpsc::Sender<Job<T>>,
}

impl<T: 'static> Worker<T> {
    /// Start a thread named `name` and make the object there. `None` when there is no
    /// object (or no thread, or making it took too long).
    pub(crate) fn start(name: &str, make: impl FnOnce() -> Option<T> + Send + 'static) -> Option<Self> {
        let (jobs, inbox) = mpsc::channel::<Job<T>>();
        let (made, is_made) = mpsc::sync_channel::<bool>(1);
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                #[cfg(windows)]
                crate::com::ensure();
                let Some(object) = make() else {
                    let _ = made.send(false);
                    return;
                };
                let _ = made.send(true);
                while let Ok(job) = inbox.recv() {
                    job(&object);
                }
            })
            .ok()?;
        is_made.recv_timeout(START_WITHIN).ok()?.then_some(Self { jobs })
    }

    /// Run `job` on the object and wait for its answer. `None` when the thread is gone
    /// or the answer did not come in time.
    pub(crate) fn ask<R: Send + 'static>(&self, job: impl FnOnce(&T) -> R + Send + 'static) -> Option<R> {
        let (answer, answered) = mpsc::sync_channel(1);
        self.jobs
            .send(Box::new(move |object| {
                let _ = answer.send(job(object));
            }))
            .ok()?;
        answered.recv_timeout(ANSWER_WITHIN).ok()
    }

    /// Run `job` on the object without waiting for it.
    pub(crate) fn tell(&self, job: impl FnOnce(&T) + Send + 'static) {
        let _ = self.jobs.send(Box::new(job));
    }
}

/// Run one job on a thread of its own and wait for its answer, as [`Worker::ask`].
pub(crate) fn once<R: Send + 'static>(name: &str, job: impl FnOnce() -> R + Send + 'static) -> Option<R> {
    Worker::start(name, || Some(()))?.ask(move |()| job())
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
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !dropped_elsewhere.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(dropped_elsewhere.load(Ordering::SeqCst));
    }

    #[test]
    fn once_gives_the_answer() {
        assert_eq!(once("test-once", || 6 * 7), Some(42));
    }
}
