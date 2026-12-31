//! Taking over the terminal and giving it back, whatever way the program
//! ends.

use std::fs::{File, OpenOptions};
use std::io::{self, IsTerminal, Write as _};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, RawFd};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use lsu_core::tr;
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::cursor::Show;
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::Terminal;

pub type Screen = Terminal<CrosstermBackend<File>>;

/// The terminal is in raw mode on the alternate screen.
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// Held while drawing, so the screen is not restored in the middle of a frame.
static TERMINAL: Mutex<()> = Mutex::new(());
/// The process's own stdin, stdout and stderr while they are redirected.
static SAVED: [AtomicI32; 3] = [AtomicI32::new(-1), AtomicI32::new(-1), AtomicI32::new(-1)];
/// A signal that arrived and has not been acted on yet.
static SIGNAL: AtomicI32 = AtomicI32::new(0);

const SIGNALS: [libc::c_int; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];

extern "C" fn on_signal(signal: libc::c_int) {
    SIGNAL.store(signal, Ordering::SeqCst);
}

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn tty() -> io::Result<File> {
    OpenOptions::new().read(true).write(true).open("/dev/tty")
}

/// Points stdout and stderr at a file and stdin at /dev/null, and returns a
/// handle that reads what gets written. Programs the core starts inherit
/// these, so nothing they print lands on the screen and none reads the keys.
/// A file, not a pipe: Wine processes outlive this program, and a write to a
/// pipe nobody reads any more would kill them.
fn redirect() -> io::Result<File> {
    let capture = tempfile::NamedTempFile::new()?;
    let writer = OpenOptions::new().append(true).open(capture.path())?;
    let reader = File::open(capture.path())?;
    let null = File::open("/dev/null")?;

    for (fd, saved) in SAVED.iter().enumerate() {
        // SAFETY: duplicates a standard descriptor, closed again on exec.
        let copy = unsafe { libc::fcntl(fd as RawFd, libc::F_DUPFD_CLOEXEC, 3) };
        if copy < 0 {
            return Err(io::Error::last_os_error());
        }
        saved.store(copy, Ordering::SeqCst);
    }
    // SAFETY: every descriptor here is open and owned by this function.
    unsafe {
        libc::dup2(null.as_raw_fd(), 0);
        libc::dup2(writer.as_raw_fd(), 1);
        libc::dup2(writer.as_raw_fd(), 2);
    }
    Ok(reader)
}

/// Calls `line` with each line written to the captured stdout and stderr,
/// for as long as the program runs.
pub fn follow(mut capture: File, line: impl Fn(&str) + Send + 'static) {
    use std::io::Read as _;

    thread::spawn(move || {
        let mut pending = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match capture.read(&mut chunk) {
                Ok(0) | Err(_) => thread::sleep(Duration::from_millis(50)),
                Ok(n) => {
                    pending.extend_from_slice(&chunk[..n]);
                    while let Some(end) = pending.iter().position(|&b| b == b'\n') {
                        let text = String::from_utf8_lossy(&pending[..end]).into_owned();
                        line(text.trim_end_matches('\r'));
                        pending.drain(..=end);
                    }
                }
            }
        }
    });
}

/// Puts the terminal and the standard streams back. Safe to call twice and
/// from the panic hook.
pub fn restore() {
    if !ACTIVE.swap(false, Ordering::SeqCst) {
        return;
    }
    let _drawing = TERMINAL.try_lock();
    if let Ok(mut tty) = tty() {
        let _ = execute!(tty, LeaveAlternateScreen, Show);
    }
    let _ = disable_raw_mode();
    for (fd, saved) in SAVED.iter().enumerate() {
        let copy = saved.swap(-1, Ordering::SeqCst);
        if copy >= 0 {
            // SAFETY: `copy` is the duplicate `redirect` made of `fd`.
            unsafe {
                libc::dup2(copy, fd as RawFd);
                libc::close(copy);
            }
        }
    }
    for signal in SIGNALS {
        // SAFETY: back to the default action.
        unsafe { libc::signal(signal, libc::SIG_DFL) };
    }
}

/// Puts the terminal back into raw mode whenever something takes it out. A
/// Wine console program started by an action can reach the terminal on its
/// own and switch it back to line mode, after which keys would be echoed and
/// Ctrl-C would arrive as a signal.
fn keep_raw() {
    let Ok(tty) = tty() else {
        return;
    };
    let mut raw = MaybeUninit::<libc::termios>::uninit();
    // SAFETY: `raw` is only read once tcgetattr has filled it in.
    let raw = unsafe {
        if libc::tcgetattr(tty.as_raw_fd(), raw.as_mut_ptr()) != 0 {
            return;
        }
        raw.assume_init()
    };
    thread::spawn(move || {
        while ACTIVE.load(Ordering::SeqCst) {
            let mut now = raw;
            // SAFETY: both structures are valid for the calls.
            unsafe {
                if libc::tcgetattr(tty.as_raw_fd(), &mut now) == 0
                    && now.c_lflag != raw.c_lflag
                    && ACTIVE.load(Ordering::SeqCst)
                {
                    libc::tcsetattr(tty.as_raw_fd(), libc::TCSANOW, &raw);
                }
            }
            thread::sleep(Duration::from_millis(100));
        }
    });
}

/// Takes over the terminal. Returns the screen to draw on and the captured
/// output of everything the program starts. On an error nothing has changed.
pub fn start() -> io::Result<(Screen, File)> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(io::Error::other("stdin or stdout is not a terminal"));
    }
    let mut screen = tty()?;
    let capture = redirect()?;
    ACTIVE.store(true, Ordering::SeqCst);

    // A panic on the thread that draws ends the program, so the terminal is
    // put back first. One in a worker is reported in the log by that thread.
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if thread::current().name() == Some("main") {
            restore();
        }
        hook(info);
    }));
    for signal in SIGNALS {
        let handler = on_signal as extern "C" fn(libc::c_int);
        // SAFETY: the handler only stores to an atomic.
        unsafe { libc::signal(signal, handler as libc::sighandler_t) };
    }
    // Acted on from a thread of its own: the one that reads keys can be
    // stuck in a read on a terminal that has gone away.
    thread::spawn(|| loop {
        let signal = SIGNAL.swap(0, Ordering::SeqCst);
        if signal != 0 {
            die(signal, false);
        }
        thread::sleep(Duration::from_millis(50));
    });

    let terminal = enable_raw_mode()
        .and_then(|()| execute!(screen, EnterAlternateScreen))
        .and_then(|()| Terminal::new(CrosstermBackend::new(screen)));
    match terminal {
        Ok(terminal) => {
            keep_raw();
            Ok((terminal, capture))
        }
        Err(err) => {
            restore();
            Err(err)
        }
    }
}

/// Draws one frame, unless the terminal has been given back.
pub fn draw(screen: &mut Screen, frame: impl FnOnce(&mut ratatui::Frame)) -> io::Result<()> {
    let _drawing = lock(&TERMINAL);
    if ACTIVE.load(Ordering::SeqCst) {
        screen.draw(frame)?;
    }
    Ok(())
}

/// Restores the terminal and ends the process the way `signal` would have
/// without the TUI. Ctrl-C arrives as a key in raw mode, so with
/// `whole_group` it is passed on to everything the action started, as the
/// terminal would have done.
pub fn die(signal: libc::c_int, whole_group: bool) -> ! {
    restore();
    let interrupted = tr!("Interrupted.");
    // The terminal may be gone, and a failed write must not stop the exit.
    let _ = writeln!(io::stderr(), "{interrupted}");
    // The programs of a running action are in process groups of their own,
    // which a signal from the terminal does not reach.
    if signal != libc::SIGTERM {
        lsu_core::proc::signal_all(signal);
    }
    // SAFETY: `restore` reset the signal to its default action.
    unsafe {
        libc::kill(if whole_group { 0 } else { libc::getpid() }, signal);
    }
    thread::sleep(Duration::from_millis(500));
    std::process::exit(128 + signal);
}
