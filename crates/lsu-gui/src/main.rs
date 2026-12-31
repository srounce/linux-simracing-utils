//! lsu-gui: every lsu command in a window. The toolkit's event loop owns the
//! main thread. A job runs on a worker thread and reaches the window only
//! through events posted to that loop.

mod bridge;
mod jobs;
mod model;
mod signals;
mod texts;
#[cfg(test)]
mod translated;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use clap::Parser;
use lsu_core::frontend::{is_cancel, Level, Question};
use lsu_core::i18n::Picker;
use lsu_core::plugins::Row;
use lsu_core::stop::Stop;
use lsu_core::tr;
use slint::{CloseRequestResponse, ComponentHandle, ModelRc, SharedString, VecModel};

use crate::bridge::{Answer, Bridge, Event, Kind, Prompt, Replies, Sink};
use crate::jobs::{Action, Env, Outcome};
use crate::model::Shown;

slint::include_modules!();

/// The log keeps this many lines, dropping the oldest.
const LOG_LINES: usize = 10_000;
const ACTIVITY_PAGE: i32 = 4;
/// How many of the job's last messages a question with no detail repeats.
const CONTEXT_LINES: usize = 4;

#[derive(Parser)]
#[command(
    name = "lsu-gui",
    version,
    about = "Graphical interface to lsu, the sim racing utilities for Linux"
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

/// A question the window asks for itself, not for a job.
enum Local {
    /// Whether to stop the running job, and with `quit` close the window too.
    Stop { quit: bool },
    /// What the action needs to know before its job starts.
    Before(Action),
}

struct App {
    ui: slint::Weak<AppWindow>,
    env: Env,
    replies: Replies,
    log: VecDeque<(i32, String)>,
    /// Whether the log has lines the window does not show yet.
    log_stale: bool,
    /// The plugin list as the core gave it, and as it is shown.
    rows: Vec<Row>,
    shown: Vec<Shown>,
    /// The names of the prefix's apps, in the order the window lists them.
    apps: Vec<String>,
    /// Counts plugin list loads, so a stale one is told from the newest.
    load: u64,
    local: Option<Local>,
    /// The question a job is waiting on, with what the job said before it.
    asked: Option<(Prompt, String)>,
    /// The ticks of the select dialog that is open.
    select: Vec<bool>,
    /// What the job said since its last question. A question is often only
    /// its last line, and the dialog covers the log that holds the rest.
    recent: Vec<String>,
    /// The page a job was started from, to return to if it does nothing.
    back_to: i32,
    job: Job,
    language: Picker,
}

thread_local! {
    /// Only the event loop's thread touches the window and this.
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Runs `f` on the event loop's thread with the app and its window.
fn with_app(f: impl FnOnce(&mut App, &AppWindow)) {
    APP.with(|app| {
        if let Some(app) = app.borrow_mut().as_mut() {
            if let Some(ui) = app.ui.upgrade() {
                f(app, &ui);
            }
        }
    });
}

/// Posts `f` to the event loop from any thread. False when the loop is gone.
fn post(f: impl FnOnce(&mut App, &AppWindow) + Send + 'static) -> bool {
    slint::invoke_from_event_loop(move || with_app(f)).is_ok()
}

struct UiSink(Replies);

impl Sink for UiSink {
    fn send(&self, event: Event) {
        if !post(move |app, ui| app.event(ui, event)) {
            self.0.abandon();
        }
    }
}

impl App {
    fn push(&mut self, level: Option<Level>, text: &str) {
        if level == Some(Level::Heading) && !self.log.is_empty() {
            self.log.push_back((model::line_kind(level), String::new()));
        }
        for line in text.lines() {
            let line = model::clean(line);
            if level.is_some_and(|l| l != Level::Heading) && !line.is_empty() {
                self.recent.push(line.clone());
            }
            self.log.push_back((model::line_kind(level), line));
        }
        let old = self.recent.len().saturating_sub(CONTEXT_LINES);
        self.recent.drain(..old);
        let excess = self.log.len().saturating_sub(LOG_LINES);
        self.log.drain(..excess);
        self.log_stale = true;
    }

    /// Laying out the whole log is too slow to do for every line.
    fn show_log(&mut self, ui: &AppWindow) {
        if std::mem::take(&mut self.log_stale) {
            let lines: Vec<&str> = self.log.iter().map(|(_, line)| line.as_str()).collect();
            ui.set_log_text(lines.join("\n").into());
            let markup: Vec<String> = self
                .log
                .iter()
                .map(|(kind, line)| model::markup(*kind, line))
                .collect();
            // Every line is escaped, so a failure would be a fault in Slint.
            let styled = slint::StyledText::from_markdown(&markup.join("\n"))
                .unwrap_or_else(|_| slint::StyledText::from_plain_text(&lines.join("\n")));
            ui.set_log(styled);
            ui.invoke_log_appended();
        }
    }

    fn event(&mut self, ui: &AppWindow, event: Event) {
        match event {
            Event::Line(level, text) => self.push(level, &text),
            Event::Progress {
                text,
                current,
                total,
            } => {
                let fraction = model::fraction(current, total);
                ui.set_progress_text(model::clean(&text).into());
                ui.set_progress_known(fraction.is_some());
                ui.set_progress(fraction.unwrap_or(0.0));
            }
            Event::Summary(rows) => {
                let rows: Vec<SummaryLine> = rows
                    .into_iter()
                    .map(|(name, text, level)| SummaryLine {
                        name: name.into(),
                        text: text.into(),
                        kind: model::line_kind(Some(level)),
                    })
                    .collect();
                ui.set_summary(ModelRc::new(VecModel::from(rows)));
                // The summary takes room from the log, which moves its end.
                ui.invoke_log_appended();
            }
            // Asked just before the stop, which answered it already.
            Event::Prompt(_) if self.job.stopping() => {}
            Event::Prompt(prompt) => {
                // A job's question replaces one the window was asking.
                self.local = None;
                // A question with no detail of its own leans on what the job
                // just said, which the dialog covers.
                let said = std::mem::take(&mut self.recent);
                let context = if prompt.detail.is_empty() {
                    said.join("\n")
                } else {
                    String::new()
                };
                self.asked = Some((prompt.clone(), context.clone()));
                self.prompt(ui, prompt, &context);
            }
        }
    }

    /// Opens the dialog for `prompt`, in place of any that is open.
    fn prompt(&mut self, ui: &AppWindow, prompt: Prompt, context: &str) {
        let (kind, ok, no, default_ok) = match prompt.kind {
            Kind::Confirm { yes, no, default } => (1, yes, no, default),
            Kind::Choose { options, default } => {
                let options: Vec<SharedString> = options.iter().map(Into::into).collect();
                ui.set_prompt_options(ModelRc::new(VecModel::from(options)));
                ui.set_prompt_index(default as i32);
                (2, texts::ok().to_owned(), String::new(), true)
            }
            Kind::Input { default } => {
                ui.set_prompt_text(default.into());
                (3, texts::ok().to_owned(), String::new(), true)
            }
            Kind::Select { items, selected } => {
                let rows: Vec<SelectRow> = items
                    .into_iter()
                    .zip(&selected)
                    .map(|((label, status, description), checked)| SelectRow {
                        label: label.into(),
                        status: status.into(),
                        description: description.into(),
                        checked: *checked,
                    })
                    .collect();
                self.select = selected;
                ui.set_prompt_items(ModelRc::new(VecModel::from(rows)));
                (4, texts::ok().to_owned(), String::new(), true)
            }
        };
        let cancel = texts::cancel(matches!(self.local, Some(Local::Stop { .. })));
        ui.set_prompt_title(prompt.text.into());
        ui.set_prompt_detail(prompt.detail.into());
        ui.set_prompt_warn(prompt.warn);
        ui.set_prompt_context(context.into());
        ui.set_prompt_ok(ok.into());
        ui.set_prompt_no(no.into());
        ui.set_prompt_cancel(cancel.into());
        ui.set_prompt_default_ok(default_ok);
        ui.set_prompt_kind(kind);
        ui.invoke_show_prompt();
    }

    fn close_prompt(&mut self, ui: &AppWindow) {
        ui.invoke_hide_prompt();
        ui.set_prompt_kind(0);
    }

    fn answer(&mut self, ui: &AppWindow, answer: Answer) {
        self.close_prompt(ui);
        match self.local.take() {
            Some(Local::Stop { quit }) if answer == Answer::Bool(true) => {
                self.asked = None;
                self.job.stop(&self.replies, quit);
                ui.set_stopping(self.job.stopping());
                show_status(ui);
            }
            // The job's question was put aside for this one, and is still open.
            Some(Local::Stop { .. }) => {
                if let Some((prompt, context)) = self.asked.clone() {
                    self.prompt(ui, prompt, &context);
                }
            }
            // A cancel leaves the page as it was, with nothing started.
            Some(Local::Before(action)) => {
                if let Some(action) = jobs::answered(action, answer) {
                    self.start(ui, action);
                }
            }
            None => {
                self.asked = None;
                self.replies.answer(answer);
            }
        }
    }

    /// Asks whether to stop the running job, and with `quit` to close the
    /// window once it has.
    fn ask_to_stop(&mut self, ui: &AppWindow, quit: bool) {
        // The ticks made so far come back with the job's question.
        if let (None, Some((prompt, _))) = (&self.local, &mut self.asked) {
            if let Kind::Select { selected, .. } = &mut prompt.kind {
                selected.clone_from(&self.select);
            }
        }
        self.local = Some(Local::Stop { quit });
        self.prompt(ui, stop_prompt(quit, &ui.get_job_title()), "");
    }

    /// False when the window must stay for the job that is running.
    fn close(&mut self, ui: &AppWindow) -> bool {
        match self.job.close() {
            Close::Now => return true,
            Close::Ask => self.ask_to_stop(ui, true),
            Close::Wait => {}
        }
        false
    }

    fn refresh_facts(&mut self, ui: &AppWindow) {
        let facts = jobs::facts(&self.env);
        ui.set_installed(facts.installed);
        ui.set_has_lsu(facts.lsu);
        ui.set_folder(facts.folder.into());
        ui.set_layout_kind(facts.layout.into());
        ui.set_wine(facts.wine.into());
        ui.set_winecarte(facts.winecarte.into());
        let details: Vec<Fact> = facts
            .details
            .into_iter()
            .map(|(name, value)| Fact {
                name: name.into(),
                value: value.into(),
            })
            .collect();
        ui.set_details(ModelRc::new(VecModel::from(details)));
        ui.set_notice(texts::notice(facts.lsu).into());
        show_status(ui);
    }

    /// Asks what `action` still needs to know, over the page its button is
    /// on, and runs it once nothing is open.
    fn start(&mut self, ui: &AppWindow, action: Action) {
        if ui.get_busy() || (action.needs_lsu() && !ui.get_has_lsu()) {
            return;
        }
        match jobs::question(&action) {
            Some(prompt) => {
                self.local = Some(Local::Before(action));
                self.prompt(ui, prompt, "");
            }
            None => self.run(ui, action),
        }
    }

    /// Shows the Log page, emptied, for a job called `title`.
    fn open_log(&mut self, ui: &AppWindow, title: &str) {
        self.back_to = ui.get_page();
        self.recent.clear();
        self.log.clear();
        self.log_stale = false;
        ui.set_log_text("".into());
        ui.set_log(slint::StyledText::default());
        ui.set_summary(ModelRc::default());
        ui.set_progress_text("".into());
        ui.set_progress_known(false);
        ui.set_job_title(title.into());
        ui.set_job_state(1);
        show_status(ui);
        ui.set_busy(true);
        ui.set_follow(true);
        ui.set_page(ACTIVITY_PAGE);
    }

    /// Saves the language picked in the list. A change is said at the foot
    /// of the window, and a failure is shown as a failed job is.
    fn pick_language(&mut self, ui: &AppWindow, index: i32) {
        let (saved, shown) = picked_language(&self.language, index);
        ui.set_language(shown);
        match saved {
            Ok(Some(line)) => {
                ui.set_status(line.into());
                ui.set_status_of_job(false);
            }
            Ok(None) => {}
            Err(err) => {
                self.open_log(ui, texts::language());
                self.finished(ui, Finish::of(Ok(Err(err)), false), false);
            }
        }
    }

    fn run(&mut self, ui: &AppWindow, action: Action) {
        self.open_log(ui, &action.title());

        let changes_plugins = action.changes_plugins();
        let (env, replies) = (self.env.clone(), self.replies.clone());
        let stop = Stop::new();
        let thread = {
            let stop = stop.clone();
            thread::spawn(move || {
                let bridge = Bridge::new(UiSink(replies.clone()), replies, stop.clone());
                let result =
                    catch_unwind(AssertUnwindSafe(|| jobs::run_action(action, &env, &bridge)));
                let finish = Finish::of(result, stop.raised());
                post(move |app, ui| app.finished(ui, finish, changes_plugins));
            })
        };
        self.job.begin(stop, thread);
    }

    fn finished(&mut self, ui: &AppWindow, finish: Finish, changes_plugins: bool) {
        self.push(Some(finish.level), &finish.text);
        ui.set_job_state(finish.state);
        ui.set_busy(false);
        ui.set_stopping(false);
        let quit = self.job.end();
        self.local = None;
        self.asked = None;
        self.close_prompt(ui);
        self.refresh_facts(ui);
        // Any job may have saved or removed shortcuts.
        self.load_apps(ui);
        if finish.backed_out {
            ui.set_page(self.back_to);
        } else if changes_plugins {
            self.load_plugins(ui);
        }
        if quit {
            let _ = ui.hide();
        }
    }

    fn load_apps(&mut self, ui: &AppWindow) {
        self.apps = jobs::apps(&self.env);
        let names: Vec<slint::SharedString> = self.apps.iter().map(Into::into).collect();
        ui.set_apps(ModelRc::new(VecModel::from(names)));
    }

    fn start_app(&mut self, ui: &AppWindow, index: i32) {
        let name = usize::try_from(index).ok().and_then(|i| self.apps.get(i));
        if let Some(name) = name.cloned() {
            self.start(ui, Action::AppStart { name });
        }
    }

    fn load_plugins(&mut self, ui: &AppWindow) {
        if !ui.get_installed() {
            return;
        }
        self.load += 1;
        ui.set_plugins_state(1);
        let (load, env) = (self.load, self.env.clone());
        thread::spawn(move || {
            let result = jobs::load_plugins(&env);
            post(move |app, ui| {
                if load == app.load {
                    app.set_plugins(ui, result);
                }
            });
        });
    }

    fn set_plugins(&mut self, ui: &AppWindow, result: Result<(Vec<Row>, Option<String>), String>) {
        let (rows, problem) = match result {
            Ok(read) => read,
            Err(why) => {
                ui.set_plugins_problem(why.into());
                ui.set_plugins_state(3);
                return;
            }
        };
        let selected = self.selected(ui).map(|row| row.name.clone());
        let shown = model::shown(&rows);
        let list: Vec<PluginRow> = shown
            .iter()
            .map(|line| {
                let row = line.row.map(|i| &rows[i]);
                let actions: Vec<PluginAction> = row
                    .map(|row| row.actions.as_slice())
                    .unwrap_or_default()
                    .iter()
                    .map(|(name, description)| PluginAction {
                        name: name.into(),
                        description: description.into(),
                    })
                    .collect();
                PluginRow {
                    label: line.label.as_str().into(),
                    state: line.state.as_str().into(),
                    id: row.map(|r| r.name.as_str()).unwrap_or_default().into(),
                    installed: row.is_some_and(|r| r.installed()),
                    library: row.is_some_and(|r| r.library()),
                    header: row.is_none(),
                    tone: line.tone as i32,
                    actions: ModelRc::new(VecModel::from(actions)),
                }
            })
            .collect();
        ui.set_selected(model::reselect(&shown, &rows, selected.as_deref()));
        ui.set_plugins(ModelRc::new(VecModel::from(list)));
        ui.set_plugins_problem(problem.unwrap_or_default().into());
        ui.set_plugins_state(2);
        self.rows = rows;
        self.shown = shown;
    }

    fn row(&self, index: i32) -> Option<&Row> {
        let line = self.shown.get(usize::try_from(index).ok()?)?;
        self.rows.get(line.row?)
    }

    fn selected(&self, ui: &AppWindow) -> Option<&Row> {
        self.row(ui.get_selected())
    }
}

/// The question whether to stop the job called `title`, and with `quit` to
/// close the window too.
fn stop_prompt(quit: bool, title: &str) -> Prompt {
    if quit {
        let question = Question::new(tr!("Stop the running job and quit?"));
        Prompt::decide(question, tr!("button" => "Stop and quit"))
    } else {
        // Asks whether to stop the job whose title is in the quotes.
        let text = tr!("Stop \"{title}\"?", title);
        let question = Question::new(&text).detail(tr!("Changes already made will not be undone."));
        Prompt::decide(question, texts::stop())
    }
}

/// Words how the job stands, after anything that wording is made from changed.
fn show_status(ui: &AppWindow) {
    let (state, stopping) = (ui.get_job_state(), ui.get_stopping());
    ui.set_job_result(texts::job_result(state, stopping).into());
    let status = texts::status(state, stopping, &ui.get_job_title(), ui.get_has_lsu());
    ui.set_status(status.into());
    ui.set_status_of_job(true);
}

/// Saves the entry at `index` of the language list. Gives the line to show,
/// if the setting changed, and the entry that is saved now.
fn picked_language(picker: &Picker, index: i32) -> (anyhow::Result<Option<String>>, i32) {
    let saved = match usize::try_from(index) {
        Ok(entry) => picker.pick(entry, "lsu-gui"),
        Err(_) => Ok(None),
    };
    (saved, picker.current() as i32)
}

/// How a job ended, as what the window shows for it.
struct Finish {
    state: i32,
    level: Level,
    text: String,
    backed_out: bool,
}

impl Finish {
    /// `stopped` is whether the window stopped the job, which the core
    /// reports as it does a cancelled question.
    fn of(result: thread::Result<Outcome>, stopped: bool) -> Self {
        let (state, level, text) = match &result {
            Ok(Ok(Some(true))) => (2, Level::Success, tr!("Done.").to_owned()),
            Ok(Ok(Some(false))) => (
                3,
                Level::Warn,
                tr!("Finished with errors. See above.").to_owned(),
            ),
            Ok(Ok(None)) => (5, Level::Info, tr!("No changes made.").to_owned()),
            Ok(Err(err)) if is_cancel(err) && stopped => {
                (7, Level::Info, tr!("Stopped.").to_owned())
            }
            Ok(Err(err)) if is_cancel(err) => (6, Level::Info, tr!("Cancelled.").to_owned()),
            Ok(Err(err)) => (4, Level::Error, format!("{err:#}")),
            Err(_) => (4, Level::Error, tr!("Job crashed. See above.").to_owned()),
        };
        Self {
            state,
            level,
            text,
            backed_out: matches!(result, Ok(Ok(None))),
        }
    }
}

/// What a request to close the window leads to.
#[derive(Debug, PartialEq)]
enum Close {
    Now,
    /// A job is running, so the user is asked first.
    Ask,
    /// The job is stopping, and the window closes once it has.
    Wait,
}

/// The job that is running, if one is, and what the window asked of it.
#[derive(Default)]
struct Job {
    stop: Option<Stop>,
    thread: Option<JoinHandle<()>>,
    /// Close the window when the job returns.
    quit: bool,
}

impl Job {
    fn begin(&mut self, stop: Stop, thread: JoinHandle<()>) {
        *self = Self {
            stop: Some(stop),
            thread: Some(thread),
            quit: false,
        };
    }

    fn stopping(&self) -> bool {
        self.stop.as_ref().is_some_and(Stop::raised)
    }

    /// Ends the job where it is. The core takes up to a few seconds over it.
    fn stop(&mut self, replies: &Replies, quit: bool) {
        if let Some(stop) = &self.stop {
            stop.raise();
            self.quit |= quit;
            // The question the job waits at, if any. It is asked no other.
            replies.answer(Answer::Cancelled);
        }
    }

    fn close(&mut self) -> Close {
        if self.stop.is_none() {
            Close::Now
        } else if self.stopping() {
            self.quit = true;
            Close::Wait
        } else {
            Close::Ask
        }
    }

    /// The job returned. True when the window is to close now.
    fn end(&mut self) -> bool {
        self.stop = None;
        std::mem::take(&mut self.quit)
    }

    /// For when the window is gone: programs of a job outlive lsu-gui
    /// unless the job is stopped and waited for.
    fn finish(mut self, replies: &Replies) {
        self.stop(replies, true);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn tool(id: &str) -> Option<Action> {
    let program = |name: &str| Action::WineProgram(vec![name.to_owned()]);
    Some(match id {
        "winecfg" => program("winecfg"),
        "regedit" => program("regedit"),
        "wine-command" => Action::WineCommand,
        "stop-wineserver" => Action::StopWineserver { confirmed: false },
        "hidraw-list" => Action::HidrawList,
        "hidraw-add" => Action::HidrawAdd {
            vid: None,
            pid: None,
        },
        "hidraw-remove" => Action::HidrawRemove,
        "fix-launchers" => Action::FixLaunchers,
        "migrate" => Action::Migrate,
        "self-update-check" => Action::SelfUpdate { check: true },
        "self-update" => Action::SelfUpdate { check: false },
        _ => return None,
    })
}

fn connect(ui: &AppWindow) {
    /// Starts the action `make` builds from the row a button belongs to.
    fn for_row(index: i32, make: impl FnOnce(&Row) -> Action) {
        with_app(|app, ui| {
            if let Some(action) = app.row(index).map(make) {
                app.start(ui, action);
            }
        });
    }

    ui.on_install(|| with_app(|app, ui| app.start(ui, Action::Install)));
    ui.on_reload_plugins(|| with_app(|app, ui| app.load_plugins(ui)));
    ui.on_plugin_add(|index| {
        for_row(index, |row| Action::PluginAdd {
            name: row.name.clone(),
        });
    });
    ui.on_plugin_add_source(|| {
        let action = Action::PluginAddSource {
            source: None,
            link: None,
        };
        with_app(|app, ui| app.start(ui, action));
    });
    ui.on_plugin_update(|index| {
        if index < 0 {
            with_app(|app, ui| app.start(ui, Action::PluginUpdate { name: None }));
        } else {
            for_row(index, |row| Action::PluginUpdate {
                name: Some(row.name.clone()),
            });
        }
    });
    ui.on_plugin_move(|index| {
        for_row(index, |row| Action::PluginMove {
            base: row.base.clone(),
            reference: None,
        });
    });
    ui.on_plugin_remove(|index| {
        for_row(index, |row| Action::PluginRemove {
            name: row.name.clone(),
            label: if row.library() {
                format!("{} {}", row.id, row.label)
            } else {
                row.label.clone()
            },
            confirmed: false,
        });
    });
    ui.on_plugin_do(|index, action, ask_args| {
        for_row(index, |row| Action::PluginDo {
            name: row.name.clone(),
            action: action.to_string(),
            args: (!ask_args).then(Vec::new),
        });
    });
    ui.on_reload_apps(|| with_app(|app, ui| app.load_apps(ui)));
    ui.on_app_start(|index| with_app(|app, ui| app.start_app(ui, index)));
    ui.on_tool(|id| {
        if let Some(action) = tool(&id) {
            with_app(|app, ui| app.start(ui, action));
        }
    });
    ui.on_language_picked(|index| with_app(|app, ui| app.pick_language(ui, index)));
    ui.on_stop(|| with_app(|app, ui| app.ask_to_stop(ui, false)));

    ui.on_answer_bool(|yes| with_app(|app, ui| app.answer(ui, Answer::Bool(yes))));
    ui.on_answer_index(|index| {
        let answer = usize::try_from(index).map_or(Answer::Cancelled, Answer::Index);
        with_app(|app, ui| app.answer(ui, answer));
    });
    ui.on_answer_text(|text| {
        with_app(|app, ui| app.answer(ui, Answer::Text(text.to_string())));
    });
    ui.on_answer_flags(|| {
        with_app(|app, ui| {
            let flags = std::mem::take(&mut app.select);
            app.answer(ui, Answer::Flags(flags));
        });
    });
    ui.on_answer_cancel(|| with_app(|app, ui| app.answer(ui, Answer::Cancelled)));
    ui.on_select_toggled(|index, checked| {
        with_app(|app, _| {
            if let Some(flag) = usize::try_from(index)
                .ok()
                .and_then(|i| app.select.get_mut(i))
            {
                *flag = checked;
            }
        });
    });

    // Closing mid-job would leave the job's programs running with nothing
    // to show them, so it is asked about first.
    ui.window().on_close_requested(|| {
        let mut response = CloseRequestResponse::HideWindow;
        with_app(|app, ui| {
            if !app.close(ui) {
                response = CloseRequestResponse::KeepWindowShown;
            }
        });
        response
    });
}

fn run(args: Args) -> Result<(), slint::PlatformError> {
    // Without it the signal still ends lsu-gui, and leaves a job's programs.
    let _ = signals::listen(&signals::FATAL, |signal| signals::die(signal));
    let flag = |name: &str| std::env::var(name).is_ok_and(|v| v == "1");
    let env = Env {
        target: Arc::new(Mutex::new(args.target_dir)),
        plugin_index: args.plugin_index,
        unattended: flag("UNATTENDED"),
        debug: flag("DEBUG"),
    };

    let ui = AppWindow::new()?;
    ui.global::<Tr>().set_t(texts::texts());
    connect(&ui);
    let language = lsu_core::i18n::picker();
    let languages: Vec<SharedString> = language.entries().iter().map(Into::into).collect();
    ui.set_languages(ModelRc::new(VecModel::from(languages)));
    ui.set_language(language.current() as i32);
    let log_timer = slint::Timer::default();
    log_timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(100),
        || with_app(|app, ui| app.show_log(ui)),
    );

    APP.with(|app| {
        *app.borrow_mut() = Some(App {
            ui: ui.as_weak(),
            env,
            replies: Replies::default(),
            log: VecDeque::new(),
            log_stale: false,
            rows: Vec::new(),
            shown: Vec::new(),
            apps: Vec::new(),
            load: 0,
            local: None,
            asked: None,
            select: Vec::new(),
            recent: Vec::new(),
            back_to: 0,
            job: Job::default(),
            language,
        });
    });
    with_app(|app, ui| {
        app.refresh_facts(ui);
        app.load_apps(ui);
        app.load_plugins(ui);
    });

    #[cfg(debug_assertions)]
    show_test_dialog();

    let result = ui.run();
    if let Some(app) = APP.with(|app| app.borrow_mut().take()) {
        app.job.finish(&app.replies);
    }
    result
}

/// Opens a dialog no job of a stub install reaches, to look at it in a debug
/// build. `long` gives a warning too long to show whole.
#[cfg(debug_assertions)]
fn show_test_dialog() {
    let Some(which) = std::env::var_os("LSU_GUI_SHOW_SELECT") else {
        return;
    };
    let item = |label: &str, status: &str, description: &str| {
        (label.to_owned(), status.to_owned(), description.to_owned())
    };
    let prompt = if which == "long" {
        let lines: Vec<String> = (1..=30)
            .map(|n| format!("  plugin-{n}@example.org/plugins/plugin-{n}"))
            .collect();
        let why = format!(
            "base is needed by these installed plugins:\n{}\nRemoving base removes them too.",
            lines.join("\n")
        );
        let kind = Kind::Confirm {
            yes: "Yes".to_owned(),
            no: "No".to_owned(),
            default: false,
        };
        Prompt::new(
            Question::new("Remove all listed plugins?").warning(&why),
            kind,
        )
    } else {
        let kind = Kind::Select {
            items: vec![
                item("SimHub", "9.7.2", "Dashboards, bass shakers and wind"),
                item("CrewChief", "not installed", "A spotter and race engineer"),
                item("Pit House", "not installed", "Settings for Moza hardware"),
            ],
            selected: vec![true, false, true],
        };
        Prompt::new(
            Question::new("Programs to install").detail("Each is a plugin of its own."),
            kind,
        )
    };
    slint::Timer::single_shot(Duration::from_millis(300), move || {
        with_app(|app, ui| app.event(ui, Event::Prompt(prompt)));
    });
}

fn main() -> ExitCode {
    lsu_core::i18n::init();
    let args = Args::parse();
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!(
                "{}",
                tr!(
                    "lsu-gui: cannot open a window: {err}. Use lsu or lsu-tui in a terminal.",
                    err
                )
            );
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;
    use lsu_core::frontend::Cancelled;

    use super::*;

    #[test]
    fn every_tool_button_maps_to_an_action() {
        for id in [
            "winecfg",
            "regedit",
            "wine-command",
            "stop-wineserver",
            "hidraw-list",
            "hidraw-add",
            "hidraw-remove",
            "fix-launchers",
            "migrate",
            "self-update-check",
            "self-update",
        ] {
            assert!(tool(id).is_some(), "{id} does nothing");
        }
        assert!(tool("nope").is_none());
        // Each id the window sends is one of the above.
        let ui = include_str!("../ui/app.slint");
        for call in ui.split("root.tool(\"").skip(1) {
            let id = call.split('"').next().unwrap();
            assert!(
                tool(id).is_some(),
                "app.slint sends {id}, which does nothing"
            );
        }
    }

    #[test]
    fn the_language_list_shows_what_is_saved_and_saves_what_is_picked() {
        let dir = tempfile::tempdir().unwrap();
        let conf = dir.path().join("config/lsu.conf");
        std::fs::create_dir(dir.path().join("po")).unwrap();
        let named = "msgctxt \"language name\"\nmsgid \"English\"\nmsgstr \"Deutsch\"\n";
        std::fs::write(dir.path().join("po/de.po"), named).unwrap();
        let picker = lsu_core::i18n::Sources {
            env: &|_| None,
            conf: conf.clone(),
            embedded: &[],
            override_dir: dir.path().join("po"),
        }
        .picker();
        assert_eq!(picker.entries(), ["System default", "English", "Deutsch"]);
        assert_eq!(picker.current(), 0);

        // The entry that is set already, and one the list does not have.
        for index in [0, -1, 3] {
            let (saved, shown) = picked_language(&picker, index);
            assert_eq!((saved.unwrap(), shown), (None, 0));
        }
        assert!(!conf.exists());

        let (saved, shown) = picked_language(&picker, 2);
        assert_eq!(
            saved.unwrap().unwrap(),
            "Language set to Deutsch. The change takes effect when lsu-gui is restarted."
        );
        assert_eq!(shown, 2);
        assert_eq!(std::fs::read_to_string(&conf).unwrap(), "LSU_LANG=de\n");

        let (saved, shown) = picked_language(&picker, 0);
        assert!(saved
            .unwrap()
            .unwrap()
            .starts_with("Language set to System default."));
        assert_eq!(shown, 0);
        assert_eq!(std::fs::read_to_string(&conf).unwrap(), "");

        // A setting that cannot be saved leaves the list where it was.
        std::fs::remove_file(&conf).unwrap();
        std::fs::create_dir(&conf).unwrap();
        let (saved, shown) = picked_language(&picker, 1);
        let finish = Finish::of(Ok(Err(saved.unwrap_err())), false);
        assert_eq!(finish.state, 4);
        assert!(finish.text.starts_with("Cannot write "), "{}", finish.text);
        assert_eq!(shown, 0);
    }

    #[test]
    fn a_job_result_becomes_a_state_and_a_last_line() {
        let of = |result| Finish::of(result, false);
        let finish = Finish::of(Ok(Ok(Some(true))), false);
        assert_eq!((finish.state, finish.backed_out), (2, false));
        let finish = of(Ok(Ok(Some(false))));
        assert_eq!((finish.state, finish.level), (3, Level::Warn));
        let finish = of(Ok(Ok(None)));
        assert_eq!((finish.state, finish.backed_out), (5, true));
        let finish = of(Ok(Err(anyhow!("inner").context("outer"))));
        assert_eq!((finish.state, finish.text.as_str()), (4, "outer: inner"));
        // A cancel is not a failure, whatever it passed through on the way.
        let cancel = anyhow::Error::from(Cancelled).context("adding demo");
        let finish = of(Ok(Err(cancel)));
        assert_eq!((finish.state, finish.level), (6, Level::Info));
        assert_eq!(
            (finish.text.as_str(), finish.backed_out),
            ("Cancelled.", false)
        );
        let finish = of(Err(Box::new("boom")));
        assert_eq!(finish.state, 4);
    }

    #[test]
    fn a_job_the_window_stopped_reads_stopped_and_not_cancelled() {
        let cancel = || Ok(Err(anyhow::Error::from(Cancelled).context("adding demo")));
        let finish = Finish::of(cancel(), true);
        assert_eq!((finish.state, finish.level), (7, Level::Info));
        assert_eq!(
            (finish.text.as_str(), finish.backed_out),
            ("Stopped.", false)
        );
        assert_eq!(Finish::of(cancel(), false).text, "Cancelled.");
        // A job that ended some other way before the stop reached it.
        assert_eq!(Finish::of(Ok(Ok(Some(true))), true).state, 2);
        assert_eq!(Finish::of(Ok(Err(anyhow!("no disk"))), true).state, 4);
    }

    /// A job that waits at a question, then asks another.
    fn asking(replies: &Replies) -> (Job, std::sync::mpsc::Receiver<[Result<bool, Cancelled>; 2]>) {
        struct Nowhere;
        impl Sink for Nowhere {
            fn send(&self, _event: Event) {}
        }
        let stop = Stop::new();
        let bridge = Bridge::new(Nowhere, replies.clone(), stop.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = thread::spawn(move || {
            use lsu_core::frontend::Frontend;
            let answers = ["One?", "Two?"].map(|q| bridge.confirm(q.into(), true));
            let _ = tx.send(answers);
        });
        let mut job = Job::default();
        job.begin(stop, thread);
        (job, rx)
    }

    #[test]
    fn stopping_cancels_the_open_question_and_lasts_until_the_job_returns() {
        let replies = Replies::default();
        let (mut job, answers) = asking(&replies);
        assert!(!job.stopping());
        job.stop(&replies, false);
        assert!(job.stopping());
        // The stop may land before the job asks or while it waits.
        assert_eq!(answers.recv().unwrap(), [Err(Cancelled), Err(Cancelled)]);
        assert!(job.stopping(), "only the job's return ends the stopping");
        assert!(!job.end(), "the window stays");
        assert!(!job.stopping());
        // Nothing is running, so there is nothing to stop.
        job.stop(&replies, true);
        assert!(!job.stopping() && !job.end());
    }

    #[test]
    fn closing_the_window_asks_while_a_job_runs_and_waits_while_it_stops() {
        let mut job = Job::default();
        assert_eq!(job.close(), Close::Now);

        let replies = Replies::default();
        let (mut job, answers) = asking(&replies);
        assert_eq!(job.close(), Close::Ask);
        assert_eq!(job.close(), Close::Ask, "asking changes nothing");
        // Stop and quit.
        job.stop(&replies, true);
        assert_eq!(job.close(), Close::Wait);
        let _ = answers.recv().unwrap();
        assert!(job.end(), "the window closes once the job is back");
        assert_eq!(job.close(), Close::Now);

        // Stopped to stay, then closed while stopping.
        let (mut job, _answers) = asking(&replies);
        job.stop(&replies, false);
        assert_eq!(job.close(), Close::Wait);
        assert!(job.end());

        // Left to finish by itself, the answer to the question is not to quit.
        let (mut job, answers) = asking(&replies);
        assert_eq!(job.close(), Close::Ask);
        while !replies.answer(Answer::Bool(true)) {
            thread::yield_now();
        }
        while !replies.answer(Answer::Bool(false)) {
            thread::yield_now();
        }
        assert_eq!(answers.recv().unwrap(), [Ok(true), Ok(false)]);
        assert!(!job.end());
    }

    #[test]
    fn a_window_that_is_gone_stops_its_job_and_waits_for_it() {
        let replies = Replies::default();
        let (job, answers) = asking(&replies);
        job.finish(&replies);
        assert_eq!(
            answers.try_recv().unwrap(),
            [Err(Cancelled), Err(Cancelled)]
        );
    }
}
