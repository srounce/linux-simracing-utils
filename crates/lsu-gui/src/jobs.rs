//! What each button does: the questions to ask before it starts, then a job
//! for a worker thread. A job's own questions go through the frontend it is
//! given, so they show up as dialogs.
//! This follows lsu-tui's jobs, which ought to move into lsu-core.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use lsu_core::frontend::{Frontend, Level, Question};
use lsu_core::layout::{self, Choice, Kind};
use lsu_core::plugins::{NeedsForce, Plugins, Refresh, Row, Source};
use lsu_core::{action, apps, hidraw, install, migrate, run, self_update, session};

use crate::bridge::{self, lock, Answer, Ask, Prompt, Quiet};

/// What a button starts. A field that is `None` or false is asked for before
/// the job starts, see `question`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// `dir` is the folder to install in, when that is the user's to pick.
    Install {
        dir: Option<String>,
    },
    PluginAdd {
        name: String,
    },
    /// `link` is asked only when the source is a folder.
    PluginAddSource {
        source: Option<String>,
        link: Option<bool>,
    },
    /// Every installed plugin when none is named.
    PluginUpdate {
        name: Option<String>,
    },
    /// To another branch or tag.
    PluginMove {
        base: String,
        reference: Option<String>,
    },
    PluginRemove {
        name: String,
        label: String,
        confirmed: bool,
    },
    PluginDo {
        name: String,
        action: String,
        args: Option<Vec<String>>,
    },
    /// An app of the prefix, by the name it is listed under.
    AppStart {
        name: String,
    },
    WineProgram(Vec<String>),
    /// Becomes a `WineProgram` once its command line is typed.
    WineCommand,
    StopWineserver {
        confirmed: bool,
    },
    HidrawList,
    HidrawAdd {
        vid: Option<String>,
        pid: Option<String>,
    },
    HidrawRemove,
    FixLaunchers,
    Migrate,
    SelfUpdate {
        check: bool,
    },
}

impl Action {
    pub fn title(&self) -> String {
        // A full identity is too long for a heading, its id says enough.
        let id = |name: &str| name.split('@').next().unwrap_or(name).to_owned();
        match self {
            Action::Install { .. } => "Install or update".to_owned(),
            Action::PluginAdd { name } => format!("Add {}", id(name)),
            Action::PluginAddSource { .. } => "Add a plugin from a source".to_owned(),
            Action::PluginUpdate { name: Some(name) } => format!("Update {}", id(name)),
            Action::PluginUpdate { name: None } => "Update all plugins".to_owned(),
            Action::PluginMove { base, .. } => {
                format!("Move {} to another branch or tag", id(base))
            }
            Action::PluginRemove { label, .. } => format!("Remove {label}"),
            Action::PluginDo { name, action, .. } => format!("{} {action}", id(name)),
            Action::AppStart { name } => format!("Start {name}"),
            Action::WineProgram(args) => format!("Start {}", args.join(" ")),
            Action::WineCommand => "Run a Wine program".to_owned(),
            Action::StopWineserver { .. } => "Stop the wineserver".to_owned(),
            Action::HidrawList => "Hidraw devices".to_owned(),
            Action::HidrawAdd { .. } => "Add a hidraw device".to_owned(),
            Action::HidrawRemove => "Remove a hidraw device".to_owned(),
            Action::FixLaunchers => "Repair desktop launchers".to_owned(),
            Action::Migrate => "Move the install into the XDG directories".to_owned(),
            Action::SelfUpdate { check: true } => "Check for a newer lsu".to_owned(),
            Action::SelfUpdate { check: false } => "Update lsu".to_owned(),
        }
    }

    /// The plugin list is read again once the job is done.
    pub fn changes_plugins(&self) -> bool {
        matches!(
            self,
            Action::Install { .. }
                | Action::PluginAdd { .. }
                | Action::PluginAddSource { .. }
                | Action::PluginUpdate { .. }
                | Action::PluginMove { .. }
                | Action::PluginRemove { .. }
                | Action::Migrate
        )
    }

    /// Launchers, plugins and winehub call `lsu`, so these cannot run without it.
    pub fn needs_lsu(&self) -> bool {
        self.changes_plugins()
            || matches!(
                self,
                Action::PluginDo { .. } | Action::AppStart { .. } | Action::FixLaunchers
            )
    }
}

/// `Ok(None)` when the job found nothing to do or the user backed out of a
/// question of its own, `Ok(Some(false))` when it ran and something failed.
pub type Outcome = Result<Option<bool>>;

/// What every job needs to know about this run of lsu-gui.
#[derive(Clone)]
pub struct Env {
    /// The portable folder to work on, when one was named or chosen. Shared,
    /// because an install can choose it and a migration ends it.
    pub target: Arc<Mutex<Option<PathBuf>>>,
    pub plugin_index: Option<PathBuf>,
    pub unattended: bool,
    pub debug: bool,
}

impl Env {
    pub fn target(&self) -> Option<PathBuf> {
        lock(&self.target).clone()
    }

    fn options(&self) -> action::Options {
        action::Options {
            target_dir: self.target(),
            plugin_index: self.plugin_index.clone(),
            unattended: self.unattended,
            debug: self.debug,
        }
    }
}

/// Splits a command line into words. Single and double quotes group words.
/// A backslash is an ordinary character, as these lines hold Windows paths.
pub fn words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut quote = None;
    for c in text.chars() {
        match (c, quote) {
            ('\'' | '"', None) => {
                quote = Some(c);
                started = true;
            }
            (c, Some(q)) if c == q => quote = None,
            (c, None) if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            (c, _) => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(word);
    }
    words
}

/// What to ask before `action` can start, if anything is still open. The
/// window asks it over the page the button is on, and no job runs meanwhile.
pub fn question(action: &Action, env: &Env) -> Option<Prompt> {
    let input = |text: &str, detail: &str, default: &str| {
        let default = default.to_owned();
        Prompt::new(
            Question::new(text).detail(detail),
            bridge::Kind::Input { default },
        )
    };
    Some(match action {
        // Without lsu on PATH the folder of a first install is the user's to pick.
        Action::Install { dir: None } => {
            let (layout, choice) = layout::resolve(env.target().as_deref()).ok()?;
            if choice != Choice::DefaultPortable || layout.is_install() || env.unattended {
                return None;
            }
            input("Install directory", "", &layout.target.display().to_string())
        }
        Action::PluginAddSource { source: None, .. } => input(
            "Plugin source",
            "A git URL (with #branch-or-tag if wanted), the URL or path of a .tar.gz, .tar.xz or .zip, or the path of a folder.",
            "",
        ),
        Action::PluginAddSource { link: None, .. } => Prompt::new(
            Question::new("Link the folder instead of copying it?")
                .detail("Edits to a linked folder take effect without an update."),
            bridge::Kind::Confirm {
                yes: "Link".to_owned(),
                no: "Copy".to_owned(),
                default: false,
            },
        ),
        Action::PluginMove {
            reference: None, ..
        } => input("Branch or tag to move to", "", ""),
        Action::PluginRemove {
            label,
            confirmed: false,
            ..
        } => Prompt::decide(
            Question::new(&format!("Remove {label}?")).detail(
                "Its remove step runs first, then the plugin is deleted. Plugins installed only because it needed them go too.",
            ),
            "Remove",
        ),
        Action::PluginDo {
            action, args: None, ..
        } => input(&format!("Arguments for {action}"), "", ""),
        Action::WineCommand => input("Wine command line", "For example notepad or control.", ""),
        Action::StopWineserver { confirmed: false } => Prompt::decide(
            Question::new("Stop the wineserver?")
                .detail("This ends every program running in the prefix."),
            "Stop",
        ),
        Action::HidrawAdd { vid: None, .. } => input(
            "Vendor ID",
            "4 hex digits as lsusb shows them, for example 1209.",
            "",
        ),
        Action::HidrawAdd { pid: None, .. } => input("Product ID", "For example ffb0.", ""),
        _ => return None,
    })
}

/// `action` with the `answer` to its `question` filled in. `None` when the
/// answer leaves nothing to start, as a cancel or an empty line does.
pub fn answered(action: Action, answer: Answer) -> Option<Action> {
    let typed = match &answer {
        Answer::Text(text) => Some(text.trim().to_owned()).filter(|text| !text.is_empty()),
        _ => None,
    };
    Some(match (action, answer) {
        (Action::Install { dir: None }, Answer::Text(dir)) => Action::Install { dir: Some(dir) },
        (Action::PluginAddSource { source: None, .. }, _) => {
            let source = typed?;
            let folder = source.strip_prefix("file://").unwrap_or(&source);
            let link = (!Path::new(folder).is_dir()).then_some(false);
            Action::PluginAddSource {
                source: Some(source),
                link,
            }
        }
        (Action::PluginAddSource { source, link: None }, Answer::Bool(link)) => {
            Action::PluginAddSource {
                source,
                link: Some(link),
            }
        }
        (
            Action::PluginMove {
                base,
                reference: None,
            },
            _,
        ) => Action::PluginMove {
            base,
            reference: Some(typed?),
        },
        (
            Action::PluginRemove {
                name,
                label,
                confirmed: false,
            },
            Answer::Bool(true),
        ) => Action::PluginRemove {
            name,
            label,
            confirmed: true,
        },
        (
            Action::PluginDo {
                name,
                action,
                args: None,
            },
            Answer::Text(line),
        ) => Action::PluginDo {
            name,
            action,
            args: Some(words(&line)),
        },
        (Action::WineCommand, Answer::Text(line)) => Some(words(&line))
            .filter(|args| !args.is_empty())
            .map(Action::WineProgram)?,
        (Action::StopWineserver { confirmed: false }, Answer::Bool(true)) => {
            Action::StopWineserver { confirmed: true }
        }
        (Action::HidrawAdd { vid: None, pid }, _) => Action::HidrawAdd {
            vid: Some(typed?),
            pid,
        },
        (Action::HidrawAdd { vid, pid: None }, _) => Action::HidrawAdd {
            vid,
            pid: Some(typed?),
        },
        _ => return None,
    })
}

fn install(env: &Env, ui: &dyn Frontend, dir: Option<String>) -> Outcome {
    let (layout, choice) = layout::resolve(env.target().as_deref())?;
    if choice == Choice::DefaultPortable {
        let dir = dir
            .filter(|dir| !dir.trim().is_empty())
            .unwrap_or_else(|| layout.target.display().to_string());
        *lock(&env.target) = Some(layout::normalise_target(Path::new(&dir))?);
    }
    let ok = install::run(
        install::Options {
            target_dir: env.target(),
            plugin_index: env.plugin_index.clone(),
            unattended: env.unattended,
            debug: env.debug,
        },
        ui,
    )?;
    Ok(Some(ok))
}

/// Removes with `run`, which is told whether to force it. Forcing is offered
/// only once a remove has failed for want of it.
fn remove(ui: &impl Ask, label: &str, run: impl Fn(bool) -> Result<bool>) -> Outcome {
    // The core's warning that other plugins need this one.
    ui.agree_as("Remove all");
    let err = match run(false) {
        Ok(removed) => return Ok(Some(removed)),
        Err(err) => err,
    };
    let Some(needs) = err.downcast_ref::<NeedsForce>() else {
        return Err(err);
    };
    // Without the advice to pass a command line flag.
    let text = format!("{err:#}").replace(&needs.to_string(), &needs.why);
    ui.message(Level::Error, &text);
    let question = format!("Delete {label} anyway?");
    let detail = format!(
        "{}\nWhat it installed in the Wine prefix may stay behind.",
        needs.why
    );
    if ui.decide(Question::new(&question).warning(&detail), "Delete anyway") {
        run(true).map(Some)
    } else {
        // A stop answers the question too, and is not a failed remove.
        ui.stop().check()?;
        Ok(Some(false))
    }
}

fn start_wine(env: &Env, ui: &dyn Frontend, args: &[String]) -> Outcome {
    let layout = session::installed(env.target().as_deref())?;
    let args: Vec<OsString> = args.iter().map(OsString::from).collect();
    let log = run::spawn_detached(&layout, &args)?;
    ui.message(
        Level::Success,
        &format!(
            "Started. It runs on its own from here, and its output goes to {}",
            log.display()
        ),
    );
    Ok(Some(true))
}

fn start_app(env: &Env, ui: &dyn Frontend, name: &str) -> Outcome {
    let layout = session::installed(env.target().as_deref())?;
    let list = apps::list(&layout);
    let app = apps::find(&list, name)?;
    let log = apps::start(&layout, app, &[])?;
    ui.message(
        Level::Success,
        &format!(
            "Started {}. It runs on its own from here, and its output goes to {}",
            app.name,
            log.display()
        ),
    );
    Ok(Some(true))
}

fn hidraw_job(env: &Env, ui: &impl Ask, action: Action) -> Outcome {
    let layout = session::installed(env.target().as_deref())?;
    let session = session::open(layout, ui, env.unattended, env.debug)?;
    let ctx = &session.ctx;

    let (change, vid, pid) = match action {
        Action::HidrawAdd {
            vid: Some(vid),
            pid: Some(pid),
        } => (hidraw::Action::Add, vid, pid),
        Action::HidrawAdd { .. } => return Ok(None),
        list_or_remove => {
            let devices = hidraw::list(ctx)?;
            if devices.is_empty() {
                ui.message(Level::Info, "No device is read through hidraw.");
                return Ok(Some(true));
            }
            if list_or_remove == Action::HidrawList {
                ui.message(Level::Plain, &devices.join("\n"));
                return Ok(Some(true));
            }
            let Some((vid, pid)) = ui
                .pick("Remove which device?", &devices)
                .and_then(|i| devices.get(i))
                .and_then(|device| device.split_once(':'))
            else {
                ui.stop().check()?;
                return Ok(None);
            };
            (hidraw::Action::Remove, vid.to_owned(), pid.to_owned())
        }
    };
    hidraw::run(ctx, change, &vid, &pid)?;
    Ok(Some(true))
}

/// Runs `action`, whose questions from `question` are all answered. One
/// that still has something open does nothing.
pub fn run_action(action: Action, env: &Env, ui: &impl Ask) -> Outcome {
    let plugins = |command| action::run(env.options(), command, ui).map(Some);
    match action {
        Action::Install { dir } => install(env, ui, dir),
        Action::PluginAdd { name } => plugins(action::Command::Add {
            plugin: name,
            link: false,
            yes: false,
        }),
        Action::PluginAddSource {
            source: Some(plugin),
            link: Some(link),
        } => plugins(action::Command::Add {
            plugin,
            link,
            yes: false,
        }),
        Action::PluginUpdate { name } => plugins(action::Command::Update {
            plugins: name.into_iter().collect(),
        }),
        Action::PluginMove {
            base,
            reference: Some(reference),
        } => plugins(action::Command::Update {
            plugins: vec![format!("{base}#{reference}")],
        }),
        Action::PluginRemove {
            name,
            label,
            confirmed: true,
        } => remove(ui, &label, |force| {
            let command = action::Command::Remove {
                plugin: name.clone(),
                force,
                yes: false,
            };
            action::run(env.options(), command, ui)
        }),
        Action::PluginDo {
            name,
            action,
            args: Some(args),
        } => plugins(action::Command::Do {
            plugin: name,
            action: Some(action),
            args,
        }),
        Action::AppStart { name } => start_app(env, ui, &name),
        Action::WineProgram(args) => start_wine(env, ui, &args),
        Action::StopWineserver { confirmed: true } => {
            let layout = session::installed(env.target().as_deref())?;
            run::stop_wineserver(&layout)?;
            ui.message(Level::Success, "The wineserver is stopped.");
            Ok(Some(true))
        }
        Action::HidrawList | Action::HidrawAdd { .. } | Action::HidrawRemove => {
            hidraw_job(env, ui, action)
        }
        Action::FixLaunchers => {
            let layout = session::installed(env.target().as_deref())?;
            run::update_launchers(layout, ui, false)?;
            Ok(Some(true))
        }
        Action::Migrate => {
            let from = migrate::source(env.target().as_deref())?;
            migrate::run(from, ui, env.unattended)?;
            *lock(&env.target) = None;
            Ok(Some(true))
        }
        Action::SelfUpdate { check } => {
            // With `check`, false only says that a newer release exists.
            let ok = self_update::run(ui, check)?;
            Ok(Some(ok || check))
        }
        Action::PluginAddSource { .. }
        | Action::PluginMove { .. }
        | Action::PluginRemove { .. }
        | Action::PluginDo { .. }
        | Action::WineCommand
        | Action::StopWineserver { .. } => Ok(None),
    }
}

/// The plugin list, read without showing anything. Each plugin is asked for
/// its status, so this runs off the event loop's thread. Comes with the first
/// warning the read gave, if any.
pub fn load_plugins(env: &Env) -> Result<(Vec<Row>, Option<String>), String> {
    let quiet = Quiet::default();
    let rows = (|| -> Result<Vec<Row>> {
        let layout = session::installed(env.target().as_deref())?;
        let session = session::open(layout, &quiet, true, false)?;
        let source = Source::new(env.plugin_index.clone());
        let plugins = Plugins::open(&session.ctx, source, Refresh::IfMissing)?;
        Ok(plugins.rows())
    })();
    let problem = lock(&quiet.problems).first().cloned();
    rows.map(|rows| (rows, problem))
        .map_err(|err| format!("{err:#}"))
}

/// The names of the apps in the prefix, none without an install.
pub fn apps(env: &Env) -> Vec<String> {
    session::installed(env.target().as_deref())
        .map(|layout| apps::list(&layout))
        .unwrap_or_default()
        .into_iter()
        .map(|app| app.name)
        .collect()
}

fn version_file(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

/// What the window shows about the install as it is now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    pub installed: bool,
    /// The lsu program was found, so launchers and plugins can call it.
    pub lsu: bool,
    pub folder: String,
    pub layout: String,
    pub wine: String,
    pub winecarte: String,
    /// Name and value of everything else worth showing.
    pub details: Vec<(String, String)>,
}

pub fn facts(env: &Env) -> Facts {
    let lsu = layout::lsu_exe();
    let Ok((layout, _)) = layout::resolve(env.target().as_deref()) else {
        return Facts {
            lsu: lsu.is_some(),
            folder: "the install folder cannot be read".to_owned(),
            ..Facts::default()
        };
    };
    let missing = || "not installed".to_owned();

    let mut details = vec![
        ("Settings".to_owned(), layout.conf().display().to_string()),
        (
            "lsu".to_owned(),
            match &lsu {
                Some(exe) if layout::on_path() => format!("{}, on PATH", exe.display()),
                Some(exe) => format!("{}, not on PATH", exe.display()),
                None => "not found".to_owned(),
            },
        ),
        ("lsu-gui".to_owned(), env!("CARGO_PKG_VERSION").to_owned()),
    ];
    for (name, value) in session::env(&layout) {
        details.push((name.to_owned(), value));
    }

    Facts {
        installed: layout.is_install(),
        lsu: lsu.is_some(),
        folder: layout.target.display().to_string(),
        layout: match layout.kind {
            Kind::Xdg => "XDG directories",
            Kind::Portable => "Portable, everything in one folder",
        }
        .to_owned(),
        wine: version_file(&layout.wine_dir().join(".wine-version")).unwrap_or_else(missing),
        winecarte: version_file(&layout.bin.join(".winecarte-version")).unwrap_or_else(missing),
        details,
    }
}

#[cfg(test)]
mod tests {
    use lsu_core::frontend::Cancelled;

    use super::*;

    #[test]
    fn splits_a_command_line_into_words() {
        assert_eq!(words("notepad"), ["notepad"]);
        assert_eq!(
            words(r"  reg  query 'HKCU\Software' /s "),
            ["reg", "query", r"HKCU\Software", "/s"]
        );
        assert_eq!(
            words(r#"start "C:\Program Files\x.exe" "" C:\a\b"#),
            ["start", r"C:\Program Files\x.exe", "", r"C:\a\b"]
        );
        assert!(words("   ").is_empty());
    }

    #[test]
    fn work_that_calls_lsu_is_marked() {
        assert!(Action::Install { dir: None }.needs_lsu());
        assert!(Action::FixLaunchers.needs_lsu());
        assert!(Action::PluginDo {
            name: "x".into(),
            action: "status".into(),
            args: None,
        }
        .needs_lsu());
        assert!(Action::AppStart { name: "x".into() }.needs_lsu());
        assert!(!Action::AppStart { name: "x".into() }.changes_plugins());
        assert!(!Action::StopWineserver { confirmed: false }.needs_lsu());
        assert!(!Action::SelfUpdate { check: true }.needs_lsu());
        assert!(!Action::HidrawList.changes_plugins());
    }

    /// Answers each `decide` with the next answer given, and keeps what it
    /// was asked and told.
    #[derive(Default)]
    struct Script {
        answers: Mutex<Vec<bool>>,
        asked: Mutex<Vec<String>>,
        said: Mutex<Vec<String>>,
    }

    impl Script {
        fn answering(answers: &[bool]) -> Self {
            Self {
                answers: Mutex::new(answers.to_vec()),
                ..Self::default()
            }
        }
    }

    impl Frontend for Script {
        fn message(&self, _level: Level, text: &str) {
            lock(&self.said).push(text.to_owned());
        }

        fn confirm(&self, _question: Question, default: bool) -> Result<bool, Cancelled> {
            Ok(default)
        }

        fn choose(
            &self,
            _question: Question,
            _options: &[String],
            default: usize,
        ) -> Result<usize, Cancelled> {
            Ok(default)
        }

        fn input(&self, _question: Question, _default: &str) -> Result<Option<String>, Cancelled> {
            Ok(None)
        }

        fn select(
            &self,
            _question: Question,
            _items: &[lsu_core::frontend::SelectItem],
            selected: Vec<bool>,
        ) -> Result<Vec<bool>, Cancelled> {
            Ok(selected)
        }

        fn summary(&self, _rows: &[lsu_core::frontend::SummaryRow]) {}

        fn output(&self, _line: &str) {}

        fn progress(&self, _text: &str, _current: Option<u64>, _total: Option<u64>) {}
    }

    impl Ask for Script {
        fn decide(&self, question: Question, yes: &str) -> bool {
            lock(&self.asked).push(format!("{} [{yes}] {}", question.text, question.detail));
            lock(&self.answers).remove(0)
        }

        fn pick(&self, _title: &str, _options: &[String]) -> Option<usize> {
            None
        }

        fn agree_as(&self, yes: &str) {
            lock(&self.said).push(format!("agree as {yes}"));
        }
    }

    /// Runs `remove` on a plugin whose unforced remove gives `first`. Gives
    /// the outcome and the `force` of each remove that ran.
    fn removing(ui: &Script, first: fn() -> Result<bool>) -> (Outcome, Vec<bool>) {
        let runs = Mutex::new(Vec::new());
        let outcome = remove(ui, "Demo", |force| {
            lock(&runs).push(force);
            if force {
                Ok(true)
            } else {
                first()
            }
        });
        let runs = lock(&runs).clone();
        (outcome, runs)
    }

    fn step_failed() -> Result<bool> {
        let why = "Demo's remove step failed (exit 1). It stays installed.".to_owned();
        Err(anyhow::Error::from(NeedsForce { why }).context("removing demo"))
    }

    #[test]
    fn a_remove_that_works_asks_nothing_more() {
        let ui = Script::default();
        let (outcome, runs) = removing(&ui, || Ok(true));
        assert_eq!(outcome.unwrap(), Some(true));
        assert_eq!(runs, [false]);
        assert!(lock(&ui.asked).is_empty());
        assert_eq!(*lock(&ui.said), ["agree as Remove all"]);
    }

    #[test]
    fn forcing_is_offered_only_after_a_remove_failed_for_want_of_it() {
        let ui = Script::answering(&[true]);
        let (outcome, runs) = removing(&ui, step_failed);
        assert_eq!(outcome.unwrap(), Some(true));
        assert_eq!(runs, [false, true]);
        assert_eq!(
            *lock(&ui.asked),
            ["Delete Demo anyway? [Delete anyway] Demo's remove step failed (exit 1). It stays installed.\nWhat it installed in the Wine prefix may stay behind."]
        );
        // The log gets the failure without the advice to pass a flag.
        assert_eq!(
            lock(&ui.said)[1],
            "removing demo: Demo's remove step failed (exit 1). It stays installed."
        );

        // Declining leaves the plugin, and the job counts as failed.
        let ui = Script::answering(&[false]);
        let (outcome, runs) = removing(&ui, step_failed);
        assert_eq!(outcome.unwrap(), Some(false));
        assert_eq!(runs, [false]);

        // Another failure is not asked about, and neither is a cancel.
        for other in [
            (|| Err(anyhow::anyhow!("No installed plugin is called 'demo'."))) as fn() -> _,
            || Err(Cancelled.into()),
        ] {
            let ui = Script::default();
            let (outcome, runs) = removing(&ui, other);
            assert!(outcome.is_err());
            assert_eq!(runs, [false]);
            assert!(lock(&ui.asked).is_empty());
        }
    }

    fn env(dir: &Path) -> Env {
        Env {
            target: Arc::new(Mutex::new(Some(dir.to_owned()))),
            plugin_index: None,
            unattended: false,
            debug: false,
        }
    }

    /// Answers the questions of `action` in turn. Gives each question's text
    /// and what is left to start.
    fn asking(mut action: Action, env: &Env, answers: &[Answer]) -> (Vec<String>, Option<Action>) {
        let mut asked = Vec::new();
        let mut answers = answers.iter().cloned();
        while let Some(prompt) = question(&action, env) {
            asked.push(prompt.text);
            match answered(action, answers.next().unwrap()) {
                Some(next) => action = next,
                None => return (asked, None),
            }
        }
        (asked, Some(action))
    }

    #[test]
    fn what_a_button_needs_to_know_is_asked_before_its_job() {
        let dir = tempfile::tempdir().unwrap();
        let env = env(dir.path());
        let text = |text: &str| Answer::Text(text.to_owned());

        let remove = Action::PluginRemove {
            name: "demo".into(),
            label: "Demo".into(),
            confirmed: false,
        };
        let (asked, start) = asking(remove.clone(), &env, &[Answer::Bool(true)]);
        assert_eq!(asked, ["Remove Demo?"]);
        assert!(matches!(
            start,
            Some(Action::PluginRemove {
                confirmed: true,
                ..
            })
        ));
        assert_eq!(asking(remove.clone(), &env, &[Answer::Cancelled]).1, None);
        // An unconfirmed remove that reaches a job removes nothing.
        let outcome = run_action(remove, &env, &Quiet::default());
        assert_eq!(outcome.unwrap(), None);

        // Only a folder can be linked, and Cancel there adds nothing.
        let add = Action::PluginAddSource {
            source: None,
            link: None,
        };
        let folder = dir.path().display().to_string();
        let (asked, start) = asking(add.clone(), &env, &[text(&folder), Answer::Bool(true)]);
        assert_eq!(asked.len(), 2);
        assert_eq!(
            start,
            Some(Action::PluginAddSource {
                source: Some(folder.clone()),
                link: Some(true)
            })
        );
        let (asked, start) = asking(add.clone(), &env, &[text(" https://example.org/p ")]);
        assert_eq!(asked, ["Plugin source"]);
        assert_eq!(
            start,
            Some(Action::PluginAddSource {
                source: Some("https://example.org/p".into()),
                link: Some(false)
            })
        );
        assert_eq!(
            asking(add.clone(), &env, &[text(&folder), Answer::Cancelled]).1,
            None
        );
        assert_eq!(asking(add, &env, &[text("  ")]).1, None);

        let add = Action::HidrawAdd {
            vid: None,
            pid: None,
        };
        let (asked, start) = asking(add.clone(), &env, &[text("1209"), text("ffb0")]);
        assert_eq!(asked, ["Vendor ID", "Product ID"]);
        assert_eq!(
            start,
            Some(Action::HidrawAdd {
                vid: Some("1209".into()),
                pid: Some("ffb0".into())
            })
        );
        assert_eq!(
            asking(add, &env, &[text("1209"), Answer::Cancelled]).1,
            None
        );

        let (_, start) = asking(Action::WineCommand, &env, &[text("reg query 'a b'")]);
        let args = ["reg", "query", "a b"].map(str::to_owned).to_vec();
        assert_eq!(start, Some(Action::WineProgram(args)));
        assert_eq!(asking(Action::WineCommand, &env, &[text("")]).1, None);

        let act = Action::PluginDo {
            name: "demo".into(),
            action: "ask".into(),
            args: None,
        };
        let (asked, start) = asking(act, &env, &[text("")]);
        assert_eq!(asked, ["Arguments for ask"]);
        assert!(
            matches!(start, Some(Action::PluginDo { args: Some(args), .. }) if args.is_empty())
        );

        let stop = Action::StopWineserver { confirmed: false };
        assert_eq!(
            asking(stop.clone(), &env, &[Answer::Bool(true)]).1,
            Some(Action::StopWineserver { confirmed: true })
        );
        assert_eq!(asking(stop, &env, &[Answer::Cancelled]).1, None);

        // A folder that was named is not asked for, and neither is anything
        // of a button that needs no answer.
        assert_eq!(question(&Action::Install { dir: None }, &env), None);
        assert_eq!(question(&Action::HidrawRemove, &env), None);
    }

    #[test]
    fn apps_are_the_shortcuts_of_an_install() {
        const MENU: &str = "pfx/drive_c/ProgramData/Microsoft/Windows/Start Menu/Programs";
        let dir = tempfile::tempdir().unwrap();
        let env = env(dir.path());
        let menu = dir.path().join(MENU).join("SimHub");
        std::fs::create_dir_all(&menu).unwrap();
        for name in ["SimHub.lnk", "Uninstall SimHub.lnk", "CrewChief.lnk"] {
            std::fs::write(menu.join(name), "").unwrap();
        }
        // The shortcuts of a folder that is not an install are not offered.
        assert!(apps(&env).is_empty());

        std::fs::write(dir.path().join("pfx/system.reg"), "").unwrap();
        assert_eq!(apps(&env), ["CrewChief", "SimHub"]);
        assert_eq!(
            Action::AppStart {
                name: "SimHub".into()
            }
            .title(),
            "Start SimHub"
        );

        // A name that has gone from the prefix starts nothing.
        let gone = Action::AppStart {
            name: "Pit House".into(),
        };
        let err = run_action(gone, &env, &Quiet::default()).unwrap_err();
        assert!(err.to_string().contains("No app is named Pit House"));
    }

    #[test]
    fn facts_of_a_folder_with_no_install() {
        let dir = tempfile::tempdir().unwrap();
        let env = env(dir.path());
        let facts = facts(&env);
        assert!(!facts.installed);
        assert_eq!(facts.folder, dir.path().display().to_string());
        assert_eq!(facts.wine, "not installed");
        assert!(facts.layout.starts_with("Portable"));
    }
}
