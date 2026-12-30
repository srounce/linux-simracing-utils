//! lsu-tui: every lsu command behind menus. The main thread owns the
//! terminal, draws and reads keys. An action runs on a worker thread and
//! reaches the screen only through the shared view.

mod app;
mod handle;
mod jobs;
mod term;
mod theme;
mod view;

use std::io;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use clap::Parser;
use lsu_core::frontend::{is_cancel, Level};
use lsu_core::plugins::Row;
use ratatui::crossterm::event::{self, Event, KeyEvent, KeyEventKind};

use crate::app::{Action, App, Plugins, Request, Screen};
use crate::handle::{Handle, Shared};
use crate::jobs::Env;
use crate::term::lock;
use crate::view::{Answer, Outcome, Prompt, State};

/// How often the main thread looks for keys, signals and finished work.
const TICK: Duration = Duration::from_millis(50);

/// How often the screen is drawn again for the spinner alone.
const SPIN: Duration = Duration::from_millis(100);

#[derive(Parser)]
#[command(
    name = "lsu-tui",
    version,
    about = "Full-screen interface to lsu, the sim racing utilities for Linux"
)]
struct Args {
    /// Work on the portable install in this folder. The default is the XDG
    /// directories when lsu is on PATH, else ~/linux-simracing-utils
    #[arg(long, env = "TARGET_DIR", value_name = "DIR")]
    target_dir: Option<PathBuf>,

    /// Read the list of published plugins from this file instead of
    /// fetching it, for working on the list
    #[arg(long, env = "LSU_PLUGIN_INDEX", value_name = "FILE")]
    plugin_index: Option<PathBuf>,
}

/// Work a thread has finished.
enum Done {
    Job {
        result: thread::Result<Result<Option<bool>>>,
        changes_plugins: bool,
    },
    /// The plugin list, with the number of the load that read it.
    Plugins(u64, Result<(Vec<Row>, Option<String>), String>),
}

struct Tui {
    app: App,
    env: Env,
    shared: Arc<Shared>,
    done: Sender<Done>,
    /// An action is running, and the log screen is its.
    running: bool,
    /// Counts plugin list loads, so a stale one is told from the newest.
    load: u64,
    quit: bool,
}

impl Tui {
    fn start(&mut self, action: Action) {
        if self.app.plugins == Plugins::Loading {
            self.app
                .set_notice("Still reading the plugin list. Try again in a moment.");
            return;
        }
        *lock(&self.shared.view) = State::titled(&action.title());
        self.shared.begin();
        self.app.open_log();
        self.app.has_log = true;
        self.running = true;

        let changes_plugins = action.changes_plugins();
        let job = jobs::build(action, self.env.clone());
        let shared = Arc::clone(&self.shared);
        let done = self.done.clone();
        thread::spawn(move || {
            let handle = Handle(shared);
            let result = catch_unwind(AssertUnwindSafe(|| job(&handle)));
            let _ = done.send(Done::Job {
                result,
                changes_plugins,
            });
        });
    }

    fn load_plugins(&mut self) {
        self.load += 1;
        self.app.plugins = Plugins::Loading;
        let (load, env, done) = (self.load, self.env.clone(), self.done.clone());
        thread::spawn(move || {
            let _ = done.send(Done::Plugins(load, jobs::load_plugins(&env)));
        });
    }

    fn finished(&mut self, done: Done) {
        match done {
            Done::Plugins(load, _) if load != self.load => {}
            Done::Plugins(_, Ok((rows, problem))) => {
                self.app.set_plugins(rows);
                if let Some(problem) = problem {
                    self.app.set_notice(&problem);
                }
            }
            Done::Plugins(_, Err(why)) => self.app.plugins = Plugins::Failed(why),
            Done::Job {
                result,
                changes_plugins,
            } => {
                self.running = false;
                let backed_out = matches!(result, Ok(Ok(None)));
                let (level, text) = match result {
                    Ok(Ok(Some(true))) => (Level::Success, "Done.".to_owned()),
                    Ok(Ok(Some(false))) => (
                        Level::Warn,
                        "Finished, but something in it failed. See above.".to_owned(),
                    ),
                    Ok(Ok(None)) => (Level::Info, "Nothing was done.".to_owned()),
                    Ok(Err(err)) if is_cancel(&err) => (Level::Info, "Cancelled.".to_owned()),
                    Ok(Err(err)) => (Level::Error, format!("{err:#}")),
                    Err(_) => (
                        Level::Error,
                        "The action crashed. Its message is above.".to_owned(),
                    ),
                };
                let worked = match level {
                    Level::Success => Some(true),
                    Level::Info => None,
                    _ => Some(false),
                };
                self.shared.update(|view| {
                    view.push(Some(level), &text);
                    view.finish(worked);
                });
                self.app.facts = jobs::facts(&self.env);
                self.app.apps_changed();
                if backed_out {
                    self.app.close_log();
                } else if changes_plugins {
                    self.app.plugins_changed();
                }
            }
        }
    }

    fn key(&mut self, key: KeyEvent) {
        if self.app.screen() != &Screen::Log {
            match self.app.key(key) {
                Some(Request::Quit) => self.quit = true,
                Some(Request::OpenLog) => {
                    self.shared.update(|view| view.set_prompt(Prompt::Finished));
                    self.app.open_log();
                }
                Some(Request::Run(action)) => self.start(action),
                None => {}
            }
            return;
        }
        let outcome = lock(&self.shared.view).key(key);
        match outcome {
            Some(Outcome::Interrupt) if self.running => term::die(libc::SIGINT, true),
            Some(Outcome::Interrupt) => self.quit = true,
            Some(Outcome::Answer(Answer::Closed)) => self.app.close_log(),
            Some(Outcome::Answer(answer)) => self.shared.answer(answer),
            None => {}
        }
    }

    fn run(
        &mut self,
        screen: &mut term::Screen,
        finished: &mpsc::Receiver<Done>,
    ) -> io::Result<()> {
        let mut dirty = true;
        let mut drawn = Instant::now();
        while !self.quit {
            while let Ok(done) = finished.try_recv() {
                self.finished(done);
                dirty = true;
            }
            if self.app.wants_apps() {
                self.app.set_apps(jobs::apps(&self.env));
                dirty = true;
            }
            if self.app.wants_plugins() && !self.running {
                self.load_plugins();
                dirty = true;
            }

            if event::poll(TICK)? {
                match event::read()? {
                    Event::Key(key) if key.kind == KeyEventKind::Press => {
                        self.key(key);
                        dirty = true;
                    }
                    Event::Resize(..) => dirty = true,
                    _ => {}
                }
            }

            dirty |= self.shared.dirty.swap(false, Ordering::SeqCst);
            // The spinner turns while something is being waited for.
            let waiting = self.running || self.app.plugins == Plugins::Loading;
            if waiting && drawn.elapsed() >= SPIN {
                dirty = true;
            }
            if dirty {
                drawn = Instant::now();
                term::draw(screen, |frame| {
                    if self.app.screen() == &Screen::Log {
                        lock(&self.shared.view).draw(frame);
                    } else {
                        self.app.draw(frame);
                    }
                })?;
                dirty = false;
            }
        }
        Ok(())
    }
}

fn main() -> ExitCode {
    let args = Args::parse();
    theme::init();
    let flag = |name: &str| std::env::var(name).is_ok_and(|v| v == "1");
    let env = Env {
        target: Arc::new(Mutex::new(args.target_dir)),
        plugin_index: args.plugin_index,
        unattended: flag("UNATTENDED"),
        debug: flag("DEBUG"),
    };

    let (mut screen, capture) = match term::start() {
        Ok(started) => started,
        Err(err) => {
            eprintln!("lsu-tui cannot take over the terminal: {err}. For scripts, use lsu.");
            return ExitCode::FAILURE;
        }
    };

    let shared = Arc::new(Shared::default());
    // Whatever is printed past the frontend, by the core or a program it
    // starts, joins the log.
    let stray = Arc::clone(&shared);
    term::follow(capture, move |line| {
        stray.update(|view| view.push(None, line));
    });

    let (done, finished) = mpsc::channel();
    let mut tui = Tui {
        app: App::new(jobs::facts(&env)),
        env,
        shared,
        done,
        running: false,
        load: 0,
        quit: false,
    };
    let result = tui.run(&mut screen, &finished);
    term::restore();

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("lsu-tui: {err}");
            ExitCode::FAILURE
        }
    }
}
