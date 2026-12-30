//! Stopping a run from another thread.
//!
//! A front end that can stop a run makes one [`Stop`] for it, returns clones
//! of it from [`Frontend::stop`](crate::frontend::Frontend::stop) and keeps
//! one. To stop the run it calls [`Stop::raise`] from any thread, and answers
//! the run's open prompt, and any it asks afterwards, with `Cancelled`.
//!
//! The run then ends where it is. The program it is waiting for gets SIGTERM
//! and, [`GRACE`](crate::proc::GRACE) later, SIGKILL, along with all that it
//! started. A download or an unpacking is dropped, and no further step
//! starts. What the run started in the Wine prefix is ended with
//! `wineserver -k`, unless a wineserver was running before the run and so
//! holds the user's programs. The call returns an error for which
//! [`is_cancel`](crate::frontend::is_cancel) is true.
//!
//! Programs of such a run are in process groups of their own. A front end
//! that ends while one is going raises the stop and waits for the call to
//! return, or passes its signal on with [`signal_all`](crate::proc::signal_all).
//!
//! A front end that returns nothing gets [`Stop::never`], and the core waits
//! on programs as if there were no signal.

use std::io::{self, Read, Seek, SeekFrom};
use std::panic::resume_unwind;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::frontend::Cancelled;

/// How often something that waits looks at the signal.
pub const POLL: Duration = Duration::from_millis(20);

/// The signal that ends a run. Clones share it, and it stays raised.
#[derive(Debug, Clone)]
pub struct Stop(Option<Arc<AtomicBool>>);

impl Stop {
    /// One for each run a front end starts.
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self(Some(Arc::default()))
    }

    /// One that nothing can raise, for a caller with no way to stop a run.
    /// The core then waits on programs exactly as it did without a signal.
    pub fn never() -> Self {
        Self(None)
    }

    pub fn can_be_raised(&self) -> bool {
        self.0.is_some()
    }

    /// Safe from any thread, and from a signal handler.
    pub fn raise(&self) {
        if let Some(flag) = &self.0 {
            flag.store(true, Ordering::SeqCst);
        }
    }

    pub fn raised(&self) -> bool {
        self.0
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
    }

    /// The check between two steps of a run.
    pub fn check(&self) -> Result<(), Cancelled> {
        if self.raised() {
            Err(Cancelled)
        } else {
            Ok(())
        }
    }

    pub fn sleep(&self, time: Duration) -> Result<(), Cancelled> {
        if !self.can_be_raised() {
            thread::sleep(time);
            return Ok(());
        }
        let end = Instant::now() + time;
        loop {
            self.check()?;
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            thread::sleep(left.min(POLL));
        }
    }

    /// What a run returns: `Cancelled` once it was stopped, whatever the
    /// steps that were cut short made of it.
    pub fn outcome<T>(&self, result: anyhow::Result<T>) -> anyhow::Result<T> {
        self.check()?;
        result
    }

    /// Runs `work`, which blocks where no signal reaches it, on a thread of
    /// its own. A stop returns at once and leaves that thread to finish, so
    /// `work` must not touch anything the caller cleans up after a cancel.
    pub fn off_thread<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, Cancelled> {
        if !self.can_be_raised() {
            return Ok(work());
        }
        self.check()?;
        let (tx, rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            let _ = tx.send(work());
        });
        loop {
            match rx.recv_timeout(POLL) {
                Ok(done) => return Ok(done),
                Err(RecvTimeoutError::Timeout) => self.check()?,
                Err(RecvTimeoutError::Disconnected) => match worker.join() {
                    Err(panic) => resume_unwind(panic),
                    Ok(()) => unreachable!("the worker ended without a result"),
                },
            }
        }
    }

    /// Wraps `inner` so that reading from it fails once the stop is raised,
    /// which ends a copy or an extraction at its next read.
    pub fn reader<R>(&self, inner: R) -> Stoppable<R> {
        Stoppable {
            inner,
            stop: self.clone(),
        }
    }
}

pub struct Stoppable<R> {
    inner: R,
    stop: Stop,
}

impl<R: Read> Read for Stoppable<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.stop.raised() {
            return Err(io::Error::other(Cancelled));
        }
        self.inner.read(buf)
    }
}

impl<R: Seek> Seek for Stoppable<R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frontend::is_cancel;

    #[test]
    fn clones_share_the_signal() {
        let stop = Stop::new();
        let held = stop.clone();
        assert!(stop.can_be_raised() && !stop.raised());
        assert_eq!(stop.check(), Ok(()));

        thread::spawn(move || held.raise()).join().unwrap();
        assert!(stop.raised());
        assert_eq!(stop.check(), Err(Cancelled));
    }

    #[test]
    fn one_that_cannot_be_raised_never_is() {
        let stop = Stop::never();
        stop.raise();
        assert!(!stop.can_be_raised() && !stop.raised());
        assert_eq!(stop.sleep(Duration::from_millis(1)), Ok(()));
        assert_eq!(stop.off_thread(|| 7), Ok(7));
    }

    #[test]
    fn a_sleep_ends_when_the_signal_is_raised() {
        let stop = Stop::new();
        let held = stop.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            held.raise();
        });
        let started = Instant::now();
        assert_eq!(stop.sleep(Duration::from_secs(60)), Err(Cancelled));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(Stop::new().sleep(Duration::from_millis(30)), Ok(()));
    }

    #[test]
    fn a_stopped_run_is_cancelled_whatever_it_returned() {
        let stop = Stop::new();
        assert!(stop.outcome(Ok(true)).unwrap());
        assert!(!is_cancel(
            &stop.outcome::<()>(Err(anyhow::anyhow!("x"))).unwrap_err()
        ));

        stop.raise();
        assert!(is_cancel(&stop.outcome(Ok(true)).unwrap_err()));
        let failed = stop.outcome::<()>(Err(anyhow::anyhow!("the program was killed")));
        assert!(is_cancel(&failed.unwrap_err()));
    }

    #[test]
    fn blocking_work_is_left_behind_on_a_stop() {
        let stop = Stop::new();
        assert_eq!(stop.off_thread(|| 7), Ok(7));

        let held = stop.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            held.raise();
        });
        let started = Instant::now();
        let slow = stop.off_thread(|| thread::sleep(Duration::from_secs(3)));
        assert_eq!(slow, Err(Cancelled));
        assert!(started.elapsed() < Duration::from_secs(2));
        // Nothing is started once it is raised.
        assert_eq!(stop.off_thread(|| 7), Err(Cancelled));
    }

    #[test]
    fn a_read_fails_once_the_signal_is_raised() {
        let stop = Stop::new();
        let mut reader = stop.reader(io::repeat(1));
        let mut buf = [0u8; 8];
        assert_eq!(reader.read(&mut buf).unwrap(), 8);

        stop.raise();
        assert!(reader.read(&mut buf).is_err());
        assert!(io::copy(&mut stop.reader(io::repeat(1)), &mut io::sink()).is_err());
    }
}
