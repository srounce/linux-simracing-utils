//! lsu-gui: every lsu command in a window. The toolkit's event loop owns the
//! main thread. A job runs on a worker thread and reaches the window only
//! through events posted to that loop.

mod bridge;
mod jobs;
mod model;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use clap::Parser;
use lsu_core::frontend::{is_cancel, Level, Question};
use lsu_core::plugins::Row;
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
    /// Work on the portable install in this folder. The default is the XDG
    /// directories when lsu is on PATH, else ~/linux-simracing-utils
    #[arg(long, env = "TARGET_DIR", value_name = "DIR")]
    target_dir: Option<PathBuf>,

    /// Read the list of published plugins from this file instead of
    /// fetching it, for working on the list
    #[arg(long, env = "LSU_PLUGIN_INDEX", value_name = "FILE")]
    plugin_index: Option<PathBuf>,
}

/// A question the window asks for itself, not for a job.
enum Local {
    Stop,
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
                (2, "OK".to_owned(), String::new(), true)
            }
            Kind::Input { default } => {
                ui.set_prompt_text(default.into());
                (3, "OK".to_owned(), String::new(), true)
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
                (4, "OK".to_owned(), String::new(), true)
            }
        };
        let cancel = match self.local {
            Some(Local::Stop) => "Keep running",
            _ => "Cancel",
        };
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
            Some(Local::Stop) if answer == Answer::Bool(true) => stop_everything(),
            // The job's question was put aside for this one, and is still open.
            Some(Local::Stop) => {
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

    fn ask_to_stop(&mut self, ui: &AppWindow) {
        if self.local.is_some() {
            return;
        }
        // The ticks made so far come back with the job's question.
        if let Some((prompt, _)) = &mut self.asked {
            if let Kind::Select { selected, .. } = &mut prompt.kind {
                selected.clone_from(&self.select);
            }
        }
        self.local = Some(Local::Stop);
        let question = Question::new("Stop the running job?").detail(
            "lsu-gui closes, and what the job started is ended. An install or update stopped half way may need to be run again.",
        );
        self.prompt(ui, Prompt::decide(question, "Stop and close"), "");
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
        ui.set_notice(
            if facts.lsu {
                ""
            } else {
                "The lsu program was not found next to lsu-gui or on PATH. Installing, plugins and launcher repair need it, because launchers and plugins call it."
            }
            .into(),
        );
    }

    /// Asks what `action` still needs to know, over the page its button is
    /// on, and runs it once nothing is open.
    fn start(&mut self, ui: &AppWindow, action: Action) {
        if ui.get_busy() || (action.needs_lsu() && !ui.get_has_lsu()) {
            return;
        }
        match jobs::question(&action, &self.env) {
            Some(prompt) => {
                self.local = Some(Local::Before(action));
                self.prompt(ui, prompt, "");
            }
            None => self.run(ui, action),
        }
    }

    fn run(&mut self, ui: &AppWindow, action: Action) {
        self.back_to = ui.get_page();
        self.recent.clear();
        self.log.clear();
        self.log_stale = false;
        ui.set_log_text("".into());
        ui.set_log(slint::StyledText::default());
        ui.set_summary(ModelRc::default());
        ui.set_progress_text("".into());
        ui.set_progress_known(false);
        ui.set_job_title(action.title().into());
        ui.set_job_state(1);
        ui.set_busy(true);
        ui.set_follow(true);
        ui.set_page(ACTIVITY_PAGE);

        let changes_plugins = action.changes_plugins();
        let (env, replies) = (self.env.clone(), self.replies.clone());
        thread::spawn(move || {
            let bridge = Bridge::new(UiSink(replies.clone()), replies);
            let result = catch_unwind(AssertUnwindSafe(|| jobs::run_action(action, &env, &bridge)));
            let finish = Finish::of(result);
            post(move |app, ui| app.finished(ui, finish, changes_plugins));
        });
    }

    fn finished(&mut self, ui: &AppWindow, finish: Finish, changes_plugins: bool) {
        self.push(Some(finish.level), &finish.text);
        ui.set_job_state(finish.state);
        ui.set_busy(false);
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
                    installed: row.is_some_and(|r| r.installed),
                    library: row.is_some_and(|r| r.library),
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

/// How a job ended, as what the window shows for it.
struct Finish {
    state: i32,
    level: Level,
    text: String,
    backed_out: bool,
}

impl Finish {
    fn of(result: thread::Result<Outcome>) -> Self {
        let (state, level, text) = match &result {
            Ok(Ok(Some(true))) => (2, Level::Success, "Done.".to_owned()),
            Ok(Ok(Some(false))) => (
                3,
                Level::Warn,
                "Finished, but something in it failed. See above.".to_owned(),
            ),
            Ok(Ok(None)) => (5, Level::Info, "Nothing was done.".to_owned()),
            Ok(Err(err)) if is_cancel(err) => (6, Level::Info, "Cancelled.".to_owned()),
            Ok(Err(err)) => (4, Level::Error, format!("{err:#}")),
            Err(_) => (4, Level::Error, "The job crashed.".to_owned()),
        };
        Self {
            state,
            level,
            text,
            backed_out: matches!(result, Ok(Ok(None))),
        }
    }
}

/// Ends lsu-gui and what its job started, which share its process group.
fn stop_everything() {
    // SAFETY: signals this process's own group, which `main` made its own.
    unsafe { libc::kill(0, libc::SIGTERM) };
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

    ui.on_install(|| with_app(|app, ui| app.start(ui, Action::Install { dir: None })));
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
            label: if row.library {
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
    ui.on_stop(|| with_app(|app, ui| app.ask_to_stop(ui)));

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
            if ui.get_busy() {
                app.ask_to_stop(ui);
                response = CloseRequestResponse::KeepWindowShown;
            }
        });
        response
    });
}

fn run(args: Args) -> Result<(), slint::PlatformError> {
    let flag = |name: &str| std::env::var(name).is_ok_and(|v| v == "1");
    let env = Env {
        target: Arc::new(Mutex::new(args.target_dir)),
        plugin_index: args.plugin_index,
        unattended: flag("UNATTENDED"),
        debug: flag("DEBUG"),
    };

    let ui = AppWindow::new()?;
    connect(&ui);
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
    APP.with(|app| app.borrow_mut().take());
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
        Prompt::new(Question::new("Remove them all?").warning(&why), kind)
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
    let args = Args::parse();
    // A group of its own, so stopping a job can signal lsu-gui and what it
    // started without reaching whatever started lsu-gui.
    // SAFETY: changes only this process's own group.
    unsafe { libc::setpgid(0, 0) };

    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("lsu-gui cannot open a window: {err}. In a terminal, use lsu or lsu-tui.");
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
    fn a_job_result_becomes_a_state_and_a_last_line() {
        let finish = Finish::of(Ok(Ok(Some(true))));
        assert_eq!((finish.state, finish.backed_out), (2, false));
        let finish = Finish::of(Ok(Ok(Some(false))));
        assert_eq!((finish.state, finish.level), (3, Level::Warn));
        let finish = Finish::of(Ok(Ok(None)));
        assert_eq!((finish.state, finish.backed_out), (5, true));
        let finish = Finish::of(Ok(Err(anyhow!("inner").context("outer"))));
        assert_eq!((finish.state, finish.text.as_str()), (4, "outer: inner"));
        // A cancel is not a failure, whatever it passed through on the way.
        let cancel = anyhow::Error::from(Cancelled).context("adding demo");
        let finish = Finish::of(Ok(Err(cancel)));
        assert_eq!((finish.state, finish.level), (6, Level::Info));
        assert_eq!(
            (finish.text.as_str(), finish.backed_out),
            ("Cancelled.", false)
        );
        let finish = Finish::of(Err(Box::new("boom")));
        assert_eq!(finish.state, 4);
    }
}
