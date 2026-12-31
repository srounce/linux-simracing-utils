//! lsu-tui: every lsu command behind menus. The main thread owns the
//! terminal, draws and reads keys. An action runs on a worker thread and
//! reaches the screen only through the shared view.

mod app;
mod handle;
mod jobs;
mod term;
mod theme;
#[cfg(test)]
mod translated;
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
use lsu_core::tr;
use ratatui::crossterm::event::{self, Event, KeyEvent, KeyEventKind};

use crate::app::{Action, App, Plugins, Request, Screen};
use crate::handle::{Handle, Shared};
use crate::jobs::{Env, Job};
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
    about = "Terminal interface to lsu, the sim racing utilities for Linux"
)]
struct Args {
    /// Use the portable install in DIR. Default: the XDG directories, or
    /// ~/linux-simracing-utils if only that contains an install.
    #[arg(long, env = "TARGET_DIR", value_name = "DIR")]
    target_dir: Option<PathBuf>,

    /// Read the plugin list from this file instead of downloading it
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
                .set_notice(tr!("The plugin list is still loading."));
            return;
        }
        let (title, changes_plugins) = (action.title(), action.changes_plugins());
        let job = jobs::build(action, self.env.clone());
        self.launch(&title, changes_plugins, job);
    }

    /// Runs `job` on a thread of its own, with the log screen as its view.
    fn launch(&mut self, title: &str, changes_plugins: bool, job: Job) {
        *lock(&self.shared.view) = State::titled(title);
        self.shared.begin();
        self.app.open_log();
        self.app.has_log = true;
        self.running = true;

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
                // The core ends a stopped action as it does a cancelled question.
                let stopped = self.shared.stopped()
                    && match &result {
                        Ok(Ok(None)) => true,
                        Ok(Err(err)) => is_cancel(err),
                        _ => false,
                    };
                let backed_out = !stopped && matches!(result, Ok(Ok(None)));
                let said = |level, text: &str| (level, text.to_owned());
                let (level, text) = match result {
                    _ if stopped => said(Level::Info, tr!("Stopped.")),
                    Ok(Ok(Some(true))) => said(Level::Success, tr!("Done.")),
                    Ok(Ok(Some(false))) => {
                        said(Level::Warn, tr!("Finished with errors. See above."))
                    }
                    Ok(Ok(None)) => said(Level::Info, tr!("No changes made.")),
                    Ok(Err(err)) if is_cancel(&err) => said(Level::Info, tr!("Cancelled.")),
                    Ok(Err(err)) => (Level::Error, format!("{err:#}")),
                    Err(_) => said(Level::Error, tr!("Job crashed. See above.")),
                };
                let worked = match level {
                    Level::Success => Some(true),
                    Level::Info => None,
                    _ => Some(false),
                };
                self.shared.update(|view| {
                    view.push(Some(level), &text);
                    if stopped {
                        view.finish_stopped();
                    } else {
                        view.finish(worked);
                    }
                });
                self.app.facts = jobs::facts(&self.env);
                self.app.apps_changed();
                let notice = lock(&self.env.notice).take();
                if let Some(notice) = &notice {
                    self.app.set_notice(notice);
                }
                if backed_out || notice.is_some() {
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
            Some(Outcome::Stop) if self.running => self.shared.stop(),
            Some(Outcome::Stop) => {}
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
    lsu_core::i18n::init();
    let args = Args::parse();
    theme::init();
    let flag = |name: &str| std::env::var(name).is_ok_and(|v| v == "1");
    let env = Env {
        target: Arc::new(Mutex::new(args.target_dir)),
        plugin_index: args.plugin_index,
        unattended: flag("UNATTENDED"),
        debug: flag("DEBUG"),
        language: lsu_core::i18n::picker(),
        notice: Arc::default(),
    };

    let (mut screen, capture) = match term::start() {
        Ok(started) => started,
        Err(err) => {
            eprintln!(
                "{}",
                tr!(
                    "lsu-tui requires an interactive terminal: {err}. Use lsu in scripts.",
                    err
                )
            );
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

#[cfg(test)]
mod tests {
    use lsu_core::frontend::Frontend;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::{KeyCode, KeyModifiers};
    use ratatui::Terminal;

    use super::*;

    fn tui(dir: &tempfile::TempDir) -> (Tui, mpsc::Receiver<Done>) {
        let env = Env {
            target: Arc::new(Mutex::new(Some(dir.path().to_owned()))),
            plugin_index: None,
            unattended: false,
            debug: false,
            language: jobs::picker_in(dir.path()),
            notice: Arc::default(),
        };
        let (done, finished) = mpsc::channel();
        let tui = Tui {
            app: App::new(jobs::facts(&env)),
            env,
            shared: Arc::new(Shared::default()),
            done,
            running: false,
            load: 0,
            quit: false,
        };
        (tui, finished)
    }

    fn typed(tui: &mut Tui, keys: &str) {
        for c in keys.chars() {
            tui.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
    }

    fn screen(tui: &Tui) -> String {
        let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
        terminal
            .draw(|frame| lock(&tui.shared.view).draw(frame))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        buffer.content().iter().map(|cell| cell.symbol()).collect()
    }

    /// Waits for the job to end and shows how it went.
    fn end(tui: &mut Tui, finished: &mpsc::Receiver<Done>) -> String {
        let done = finished.recv_timeout(Duration::from_secs(10)).unwrap();
        tui.finished(done);
        screen(tui)
    }

    /// A job that waits on a program in the core.
    fn sleeper() -> Job {
        Box::new(|ui: &dyn Frontend| {
            let mut sleep = std::process::Command::new("sleep");
            lsu_core::proc::status(sleep.arg("60"), &ui.stop())??;
            Ok(Some(true))
        })
    }

    #[test]
    fn s_stops_the_job_once_confirmed_and_the_log_stays_open() {
        let dir = tempfile::tempdir().unwrap();
        let (mut tui, finished) = tui(&dir);
        tui.launch("Nap", false, sleeper());

        typed(&mut tui, "s");
        let asked = screen(&tui);
        assert!(asked.contains("Stop the running job?"), "{asked}");
        assert!(
            asked.contains("Changes already made will not be undone."),
            "{asked}"
        );

        typed(&mut tui, "n");
        assert!(!screen(&tui).contains("Stop the running job?"));
        thread::sleep(Duration::from_millis(100));
        assert!(tui.running && !tui.shared.stopped());
        assert!(finished.try_recv().is_err());

        typed(&mut tui, "sy");
        let ended = end(&mut tui, &finished);
        assert_eq!(ended.matches("Stopped.").count(), 2, "{ended}");
        assert!(ended.contains("○ Stopped."), "{ended}");
        assert!(!ended.contains("Cancelled."), "{ended}");
        assert!(!tui.running && !tui.quit);
        assert_eq!(tui.app.screen(), &Screen::Log);

        // Nothing is left to stop, and the log closes as after any job.
        typed(&mut tui, "s");
        assert!(!screen(&tui).contains("Stop the running job?"));
        typed(&mut tui, "q");
        assert_ne!(tui.app.screen(), &Screen::Log);
    }

    fn press(tui: &mut Tui, code: KeyCode) {
        tui.key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    /// The rows of the menu that is up.
    fn menu(tui: &Tui) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| tui.app.draw(frame)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let row = |y| (0..80).map(|x| buffer[(x, y)].symbol()).collect();
        (0..24).map(row).collect()
    }

    /// Opens the language list from the Tools menu and waits for it.
    fn ask_language(tui: &mut Tui) -> String {
        press(tui, KeyCode::Enter);
        assert_eq!(tui.app.screen(), &Screen::Log);
        while !lock(&tui.shared.view).asking() {
            thread::sleep(Duration::from_millis(1));
        }
        screen(tui)
    }

    #[test]
    fn the_language_is_picked_from_a_list_and_saved() {
        let dir = tempfile::tempdir().unwrap();
        let conf = dir.path().join("lsu.conf");
        std::fs::create_dir(dir.path().join("po")).unwrap();
        let named = "msgctxt \"language name\"\nmsgid \"English\"\nmsgstr \"Deutsch\"\n";
        std::fs::write(dir.path().join("po/de.po"), named).unwrap();
        let (mut tui, finished) = tui(&dir);

        typed(&mut tui, "jjj");
        press(&mut tui, KeyCode::Enter);
        assert_eq!(tui.app.screen(), &Screen::Tools);
        let rows = menu(&tui);
        let at = |label: &str| rows.iter().rposition(|row| row.contains(label));
        let entry = |row: &String| row.starts_with("    ") && !row.trim().is_empty();
        let last = rows.iter().rposition(entry).unwrap();
        assert_eq!(at("  Language..."), Some(last), "{rows:#?}");
        assert!(at("  Update lsu") < at("  Language..."), "{rows:#?}");

        press(&mut tui, KeyCode::End);
        let rows = menu(&tui).join("\n");
        assert!(rows.contains("▌ Language..."), "{rows}");
        assert!(
            rows.contains("Set the language of lsu, lsu-tui and lsu-gui."),
            "{rows}"
        );

        // The list starts at what is saved, which is nothing yet.
        let asked = ask_language(&mut tui);
        let at = |text: &str| {
            asked
                .find(text)
                .unwrap_or_else(|| panic!("{text}: {asked}"))
        };
        assert!(at("Language") < at("System default"));
        assert!(at("System default") < at("English") && at("English") < at("Deutsch"));
        press(&mut tui, KeyCode::Enter);
        tui.finished(finished.recv_timeout(Duration::from_secs(10)).unwrap());
        assert_eq!(tui.app.screen(), &Screen::Tools);
        assert!(!conf.exists());
        assert!(!menu(&tui).join("\n").contains("Language set"));

        ask_language(&mut tui);
        press(&mut tui, KeyCode::Down);
        press(&mut tui, KeyCode::Down);
        press(&mut tui, KeyCode::Enter);
        tui.finished(finished.recv_timeout(Duration::from_secs(10)).unwrap());
        assert_eq!(std::fs::read_to_string(&conf).unwrap(), "LSU_LANG=de\n");
        assert_eq!(tui.app.screen(), &Screen::Tools);
        let rows = menu(&tui).join("\n");
        let line = "! Language set to Deutsch. The change takes effect when lsu-tui is ";
        assert!(
            rows.contains(line) && rows.contains("  restarted. "),
            "{rows}"
        );

        // The saved language is under the cursor, and esc leaves it saved.
        let asked = ask_language(&mut tui);
        assert!(asked.contains("▌ 3) Deutsch"), "{asked}");
        press(&mut tui, KeyCode::Esc);
        tui.finished(finished.recv_timeout(Duration::from_secs(10)).unwrap());
        assert_eq!(tui.app.screen(), &Screen::Tools);
        assert_eq!(std::fs::read_to_string(&conf).unwrap(), "LSU_LANG=de\n");
        assert!(!menu(&tui).join("\n").contains("Language set"));
    }

    #[test]
    fn a_language_that_cannot_be_saved_is_an_error_in_the_log() {
        let dir = tempfile::tempdir().unwrap();
        let (mut tui, finished) = tui(&dir);
        // A directory stands where lsu.conf would be written.
        std::fs::create_dir(dir.path().join("lsu.conf")).unwrap();
        typed(&mut tui, "jjj");
        press(&mut tui, KeyCode::Enter);
        press(&mut tui, KeyCode::End);
        ask_language(&mut tui);
        press(&mut tui, KeyCode::Down);
        press(&mut tui, KeyCode::Enter);
        let ended = end(&mut tui, &finished);
        assert!(ended.contains("Cannot write "), "{ended}");
        assert_eq!(tui.app.screen(), &Screen::Log);
    }

    #[test]
    fn a_cancelled_question_is_still_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let (mut tui, finished) = tui(&dir);
        let job: Job = Box::new(|ui: &dyn Frontend| {
            ui.input("Name".into(), "")?;
            Ok(Some(true))
        });
        tui.launch("Ask", false, job);
        while !lock(&tui.shared.view).asking() {
            thread::sleep(Duration::from_millis(1));
        }

        // At a question `s` is a letter.
        typed(&mut tui, "s");
        assert!(!screen(&tui).contains("Stop the running job?"));
        assert!(!tui.shared.stopped());

        tui.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        let ended = end(&mut tui, &finished);
        assert!(ended.contains("Cancelled."), "{ended}");
        assert!(ended.contains("○ Finished."), "{ended}");
        assert!(!ended.contains("Stopped."), "{ended}");
    }
}
