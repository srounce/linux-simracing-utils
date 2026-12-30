//! Ending lsu-gui on a signal without leaving a job's programs behind.

use std::fs::File;
use std::io::{self, Read as _};
use std::os::fd::FromRawFd as _;
use std::sync::atomic::{AtomicI32, Ordering};
use std::thread;
use std::time::Duration;

/// The signals that end lsu-gui from outside.
pub const FATAL: [libc::c_int; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];

/// The pipe end the handler writes the number of a caught signal to.
static WAKE: AtomicI32 = AtomicI32::new(-1);

extern "C" fn on_signal(signal: libc::c_int) {
    let byte = signal as u8;
    // SAFETY: write(2) is all a handler may safely do here, and errno is
    // put back for the code the signal interrupted.
    unsafe {
        let errno = libc::__errno_location();
        let saved = *errno;
        libc::write(WAKE.load(Ordering::SeqCst), (&raw const byte).cast(), 1);
        *errno = saved;
    }
}

/// Calls `act` with each of `signals` that arrives, on a thread of its own
/// and not in the handler. For one caller in the process.
pub fn listen(
    signals: &[libc::c_int],
    act: impl Fn(libc::c_int) + Send + 'static,
) -> io::Result<()> {
    let mut ends = [0; 2];
    // SAFETY: `ends` has room for the two descriptors, which no program
    // started later inherits.
    if unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both ends were just opened and are owned from here on.
    let mut caught = unsafe {
        // A full pipe must not block the handler.
        libc::fcntl(ends[1], libc::F_SETFL, libc::O_NONBLOCK);
        File::from_raw_fd(ends[0])
    };
    WAKE.store(ends[1], Ordering::SeqCst);

    thread::Builder::new()
        .name("signals".to_owned())
        .spawn(move || {
            let mut byte = [0u8; 1];
            while caught.read_exact(&mut byte).is_ok() {
                act(libc::c_int::from(byte[0]));
            }
        })?;
    for &signal in signals {
        // What started lsu-gui chose that, as nohup does for SIGHUP.
        if ignored(signal) {
            continue;
        }
        let handler = on_signal as extern "C" fn(libc::c_int);
        // SAFETY: the handler only writes to the pipe.
        unsafe { libc::signal(signal, handler as libc::sighandler_t) };
    }
    Ok(())
}

fn ignored(signal: libc::c_int) -> bool {
    // SAFETY: with no new action this only reads the current one.
    unsafe {
        let mut now = std::mem::zeroed::<libc::sigaction>();
        libc::sigaction(signal, std::ptr::null(), &mut now) == 0
            && now.sa_sigaction == libc::SIG_IGN
    }
}

/// Passes `signal` on to the programs of the running job, which are in
/// process groups of their own, and ends lsu-gui as the signal would have.
pub fn die(signal: libc::c_int) -> ! {
    lsu_core::proc::signal_all(signal);
    // A shell starts its background programs with SIGINT ignored.
    if signal != libc::SIGTERM {
        lsu_core::proc::signal_all(libc::SIGTERM);
    }
    // SAFETY: back to the default action, which the signal then takes.
    unsafe {
        libc::signal(signal, libc::SIG_DFL);
        libc::kill(libc::getpid(), signal);
    }
    thread::sleep(Duration::from_millis(500));
    std::process::exit(128 + signal);
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn a_caught_signal_reaches_the_listener_outside_the_handler() {
        let (seen, signals) = mpsc::channel();
        listen(&[libc::SIGUSR1], move |signal| {
            let _ = seen.send((signal, thread::current().name().map(str::to_owned)));
        })
        .unwrap();
        for _ in 0..2 {
            // SAFETY: the signal is caught, so it does not end the tests.
            unsafe { libc::raise(libc::SIGUSR1) };
            let (signal, thread) = signals.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(signal, libc::SIGUSR1);
            assert_eq!(thread.as_deref(), Some("signals"));
        }
    }
}
