//! Full-screen frontend. The core calls the `Frontend` methods from the
//! thread doing the work, so a second thread owns the terminal: it draws the
//! shared state and reads keys, and a prompt blocks the caller until that
//! thread sends back the answer.

mod state;

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, IsTerminal, Write};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use lsu_core::frontend::{Frontend, Level, SelectItem, SummaryRow};
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::cursor::Show;
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::Terminal;

use self::state::{Answer, Outcome, Prompt, State};
use crate::cli::Cli;

/// How often the terminal thread looks for keys, signals and new output.
const TICK: Duration = Duration::from_millis(50);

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

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn tty() -> io::Result<File> {
    OpenOptions::new().read(true).write(true).open("/dev/tty")
}

/// Points stdout and stderr at a pipe and stdin at /dev/null, and returns
/// the pipe's read end. Programs the core starts inherit these, so nothing
/// they print lands on the screen and none of them reads the keys.
fn redirect() -> io::Result<File> {
    let mut pipe = [0 as RawFd; 2];
    // SAFETY: `pipe` has room for the two descriptors.
    if unsafe { libc::pipe2(pipe.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(io::Error::last_os_error());
    }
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
        libc::dup2(pipe[1], 1);
        libc::dup2(pipe[1], 2);
        libc::close(pipe[1]);
        Ok(File::from_raw_fd(pipe[0]))
    }
}

/// Puts the terminal and the standard streams back. Safe to call twice and
/// from the panic hook.
fn restore() {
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

struct Shared {
    state: Mutex<State>,
    dirty: AtomicBool,
    stop: AtomicBool,
    /// False once the terminal thread has ended, after which prompts get
    /// their default answer.
    alive: AtomicBool,
    reply: Mutex<Option<Sender<Answer>>>,
}

impl Shared {
    fn update(&self, change: impl FnOnce(&mut State)) {
        change(&mut lock(&self.state));
        self.dirty.store(true, Ordering::SeqCst);
    }
}

/// What the run leaves on the normal screen: its warnings, errors, results
/// and summary, printed the way the plain frontend prints them.
fn print_record(state: &State) {
    let cli = Cli::new();
    for line in state.log() {
        if let Some(level @ (Level::Warn | Level::Error | Level::Success)) = line.level {
            cli.message(level, &line.text);
        }
    }
    if !state.summary().is_empty() {
        cli.summary(state.summary());
    }
}

/// Ends the process the way the signal would have without the TUI. Ctrl-C
/// arrives as a key in raw mode, so it is passed on to everything the run
/// started, as the terminal would have done.
fn interrupt(shared: &Shared, signal: libc::c_int, whole_group: bool) -> ! {
    restore();
    if let Ok(state) = shared.state.try_lock() {
        print_record(&state);
    }
    let _ = writeln!(io::stderr(), "Interrupted.");
    // SAFETY: `restore` reset the signal to its default action.
    unsafe {
        libc::kill(if whole_group { 0 } else { libc::getpid() }, signal);
    }
    thread::sleep(Duration::from_millis(500));
    std::process::exit(128 + signal);
}

fn terminal_loop(
    shared: &Shared,
    mut terminal: Terminal<CrosstermBackend<File>>,
) -> io::Result<()> {
    loop {
        let signal = SIGNAL.swap(0, Ordering::SeqCst);
        if signal != 0 {
            interrupt(shared, signal, false);
        }
        if shared.stop.load(Ordering::SeqCst) {
            return Ok(());
        }

        if event::poll(TICK)? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    let outcome = lock(&shared.state).key(key);
                    match outcome {
                        Some(Outcome::Interrupt) => interrupt(shared, libc::SIGINT, true),
                        Some(Outcome::Answer(answer)) => {
                            if let Some(reply) = lock(&shared.reply).take() {
                                let _ = reply.send(answer);
                            }
                        }
                        None => {}
                    }
                    shared.dirty.store(true, Ordering::SeqCst);
                }
                Event::Resize(..) => shared.dirty.store(true, Ordering::SeqCst),
                _ => {}
            }
        }

        if shared.dirty.swap(false, Ordering::SeqCst) {
            let _drawing = lock(&TERMINAL);
            if ACTIVE.load(Ordering::SeqCst) {
                terminal.draw(|frame| lock(&shared.state).draw(frame))?;
            }
        }
    }
}

pub struct Tui {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    /// Keep the screen up at the end until a key is pressed.
    hold: bool,
}

impl Tui {
    /// Takes over the terminal. `None` when there is no terminal to take
    /// over or it cannot be set up, in which case nothing has changed.
    pub fn start(hold: bool) -> Option<Self> {
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            return None;
        }
        let mut screen = tty().ok()?;
        let output = redirect().ok()?;
        ACTIVE.store(true, Ordering::SeqCst);

        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore();
            hook(info);
        }));
        for signal in SIGNALS {
            let handler = on_signal as extern "C" fn(libc::c_int);
            // SAFETY: the handler only stores to an atomic.
            unsafe { libc::signal(signal, handler as libc::sighandler_t) };
        }

        let terminal = enable_raw_mode()
            .and_then(|()| execute!(screen, EnterAlternateScreen))
            .and_then(|()| Terminal::new(CrosstermBackend::new(screen)));
        let terminal = match terminal {
            Ok(terminal) => terminal,
            Err(_) => {
                restore();
                return None;
            }
        };

        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            dirty: AtomicBool::new(true),
            stop: AtomicBool::new(false),
            alive: AtomicBool::new(true),
            reply: Mutex::new(None),
        });

        // Whatever is printed past the frontend, by the core or a program
        // it starts, joins the log.
        let stray = Arc::clone(&shared);
        thread::spawn(move || {
            let mut reader = BufReader::new(output);
            let mut line = Vec::new();
            while reader.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                let text = String::from_utf8_lossy(&line);
                stray.update(|state| state.push(None, text.trim_end_matches(['\n', '\r'])));
                line.clear();
            }
        });

        let ui = Arc::clone(&shared);
        let thread = thread::spawn(move || {
            let _ = terminal_loop(&ui, terminal);
            ui.alive.store(false, Ordering::SeqCst);
            lock(&ui.reply).take();
        });

        Some(Self {
            shared,
            thread: Some(thread),
            hold,
        })
    }

    /// Shows `prompt` and waits for its answer. `None` when the terminal
    /// thread is gone and nobody can answer.
    fn ask(&self, prompt: Prompt) -> Option<Answer> {
        let (tx, rx) = mpsc::channel();
        *lock(&self.shared.reply) = Some(tx);
        if !self.shared.alive.load(Ordering::SeqCst) {
            return None;
        }
        self.shared.update(|state| state.set_prompt(prompt));
        rx.recv().ok()
    }
}

impl Drop for Tui {
    fn drop(&mut self) {
        // A panic has already put the normal screen back.
        if self.hold && !thread::panicking() {
            self.ask(Prompt::Finished);
        }
        self.shared.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        restore();
        print_record(&lock(&self.shared.state));
    }
}

impl Frontend for Tui {
    fn message(&self, level: Level, text: &str) {
        self.shared.update(|state| state.push(Some(level), text));
    }

    fn confirm(&self, question: &str, default: bool) -> bool {
        let prompt = Prompt::Confirm {
            question: question.to_owned(),
            default,
            yes: default,
        };
        match self.ask(prompt) {
            Some(Answer::Bool(yes)) => yes,
            _ => default,
        }
    }

    fn choose(&self, title: &str, options: &[String], default: usize) -> usize {
        let prompt = Prompt::Choose {
            title: title.to_owned(),
            options: options.to_vec(),
            default,
            cursor: default,
        };
        match self.ask(prompt) {
            Some(Answer::Index(index)) => index,
            _ => default,
        }
    }

    fn input(&self, prompt: &str, default: &str) -> Option<String> {
        let prompt = Prompt::Input {
            prompt: prompt.to_owned(),
            default: default.to_owned(),
            value: String::new(),
        };
        match self.ask(prompt) {
            Some(Answer::Text(text)) => Some(text),
            _ => None,
        }
    }

    fn select(&self, title: &str, items: &[SelectItem], selected: Vec<bool>) -> Vec<bool> {
        let prompt = Prompt::Select {
            title: title.to_owned(),
            items: items.to_vec(),
            initial: selected.clone(),
            selected: selected.clone(),
            cursor: 0,
        };
        match self.ask(prompt) {
            Some(Answer::Flags(flags)) => flags,
            _ => selected,
        }
    }

    fn summary(&self, rows: &[SummaryRow]) {
        self.shared.update(|state| state.set_summary(rows));
    }

    fn output(&self, line: &str) {
        self.shared.update(|state| state.push(None, line));
    }

    fn progress(&self, text: &str, current: Option<u64>, total: Option<u64>) {
        self.shared
            .update(|state| state.set_progress(text, current, total));
    }
}
