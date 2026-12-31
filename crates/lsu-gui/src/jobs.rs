//! What each button does: the questions to ask before it starts, then a job
//! for a worker thread. A job's own questions go through the frontend it is
//! given, so they show up as dialogs.
//! This follows lsu-tui's jobs, which ought to move into lsu-core.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use lsu_core::frontend::{Frontend, Level, Question};
use lsu_core::layout::{self, Kind};
use lsu_core::plugins::{NeedsForce, Plugins, Refresh, Row, Source};
use lsu_core::{action, apps, hidraw, install, migrate, run, self_update, session, tr};

use crate::bridge::{self, lock, Answer, Ask, Prompt, Quiet};
use crate::texts;

/// What a button starts. A field that is `None` or false is asked for before
/// the job starts, see `question`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Install,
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
        let fixed = |title: &str| title.to_owned();
        match self {
            // A job title names the job that is running, at the top of its log.
            Action::Install => fixed(tr!("job title" => "Install or update")),
            Action::PluginAdd { name } => tr!("job title" => "Add {name}", name = id(name)),
            Action::PluginAddSource { .. } => {
                fixed(tr!("job title" => "Add plugin from URL or path"))
            }
            Action::PluginUpdate { name: Some(name) } => {
                tr!("job title" => "Update {name}", name = id(name))
            }
            Action::PluginUpdate { name: None } => fixed(tr!("job title" => "Update all plugins")),
            Action::PluginMove { base, .. } => {
                tr!("job title" => "Switch {name} to another branch or tag", name = id(base))
            }
            Action::PluginRemove { label, .. } => tr!("job title" => "Remove {name}", name = label),
            Action::PluginDo { name, action, .. } => format!("{}: {action}", id(name)),
            Action::AppStart { name } => tr!("job title" => "Start {name}", name),
            Action::WineProgram(args) => {
                tr!("job title" => "Start {name}", name = args.join(" "))
            }
            Action::WineCommand => fixed(tr!("job title" => "Run Wine command")),
            Action::StopWineserver { .. } => fixed(tr!("job title" => "Stop wineserver")),
            Action::HidrawList => fixed(tr!("job title" => "List hidraw devices")),
            Action::HidrawAdd { .. } => fixed(tr!("job title" => "Add hidraw device")),
            Action::HidrawRemove => fixed(tr!("job title" => "Remove hidraw device")),
            Action::FixLaunchers => fixed(tr!("job title" => "Repair desktop launchers")),
            Action::Migrate => fixed(tr!("job title" => "Migrate to XDG directories")),
            Action::SelfUpdate { check: true } => fixed(tr!("job title" => "Check for updates")),
            Action::SelfUpdate { check: false } => fixed(tr!("job title" => "Update lsu")),
        }
    }

    /// The plugin list is read again once the job is done.
    pub fn changes_plugins(&self) -> bool {
        matches!(
            self,
            Action::Install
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
pub fn question(action: &Action) -> Option<Prompt> {
    let input = |text: &str, detail: &str, default: &str| {
        let default = default.to_owned();
        Prompt::new(
            Question::new(text).detail(detail),
            bridge::Kind::Input { default },
        )
    };
    Some(match action {
        Action::PluginAddSource { source: None, .. } => input(
            // Asks where to get a plugin from. The answer is typed under it.
            tr!("Plugin source"),
            tr!("Git URL (optionally with #branch or #tag), URL or path of a .tar.gz, .tar.xz or .zip archive, or path of a directory."),
            "",
        ),
        Action::PluginAddSource { link: None, .. } => Prompt::new(
            Question::new(tr!("Symlink the directory instead of copying?")).detail(tr!(
                "Changes to a symlinked directory take effect without an update."
            )),
            bridge::Kind::Confirm {
                // Answers the question whether to symlink a directory or to copy it.
                yes: tr!("button" => "Symlink").to_owned(),
                // Copies the directory of a plugin. The other answer symlinks it.
                no: tr!("button" => "Copy").to_owned(),
                default: false,
            },
        ),
        Action::PluginMove {
            reference: None, ..
        } => input(tr!("Branch or tag to switch to"), "", ""),
        Action::PluginRemove {
            label,
            confirmed: false,
            ..
        } => Prompt::decide(
            Question::new(&tr!("Remove {label}?", label)).detail(tr!(
                "The plugin files and unused dependencies will be removed."
            )),
            tr!("button" => "Remove"),
        ),
        Action::PluginDo {
            action, args: None, ..
        } => input(&tr!("Arguments for {action}", action), "", ""),
        Action::WineCommand => input(
            tr!("Wine command"),
            tr!("e.g. notepad or control"),
            "",
        ),
        Action::StopWineserver { confirmed: false } => Prompt::decide(
            Question::new(tr!("Stop wineserver?")).detail(tr!(
                "All programs running in the Wine prefix will be stopped."
            )),
            texts::stop(),
        ),
        Action::HidrawAdd { vid: None, .. } => input(
            // The vendor ID of a USB device, which the user is asked to type.
            tr!("Vendor ID"),
            tr!("4 hex digits as shown by lsusb, e.g. 1209"),
            "",
        ),
        Action::HidrawAdd { pid: None, .. } => {
            input(tr!("Product ID"), tr!("e.g. ffb0"), "")
        }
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

fn install(env: &Env, ui: &dyn Frontend) -> Outcome {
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
pub fn remove(ui: &impl Ask, label: &str, run: impl Fn(bool) -> Result<bool>) -> Outcome {
    // Goes ahead when the plugin to remove is needed by other plugins, which are removed too.
    ui.agree_as(tr!("button" => "Remove all"));
    let err = match run(false) {
        Ok(removed) => return Ok(Some(removed)),
        Err(err) => err,
    };
    let Some(needs) = err.downcast_ref::<NeedsForce>() else {
        return Err(err);
    };
    // The error with its context, without the advice to pass a flag.
    let causes: Vec<String> = err
        .chain()
        .map(|cause| match cause.downcast_ref::<NeedsForce>() {
            Some(needs) => needs.why.clone(),
            None => cause.to_string(),
        })
        .collect();
    let text = causes.join(": ");
    ui.message(Level::Error, &text);
    // Asked after the remove step of a plugin failed.
    let question = tr!("Remove {label} anyway?", label);
    let manual = tr!("Installed files require manual removal.");
    let detail = format!("{}\n{manual}", needs.why);
    let anyway = tr!("button" => "Remove anyway");
    if ui.decide(Question::new(&question).warning(&detail), anyway) {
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
        &tr!("Started. Output written to {log}", log = log.display()),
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
        &tr!(
            "Started {name}. Output written to {log}",
            name = app.name,
            log = log.display()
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
                ui.message(Level::Info, tr!("No hidraw devices."));
                return Ok(Some(true));
            }
            if list_or_remove == Action::HidrawList {
                ui.message(Level::Plain, &devices.join("\n"));
                return Ok(Some(true));
            }
            let Some((vid, pid)) = ui
                .pick(tr!("Device to remove"), &devices)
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
        Action::Install => install(env, ui),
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
            ui.message(Level::Success, tr!("Stopped wineserver."));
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
            // Stands where the install directory would be when it cannot be worked out.
            folder: tr!("value" => "cannot be read").to_owned(),
            ..Facts::default()
        };
    };
    // A value is what stands beside the name of a field. This one stands
    // where the version of Wine or Winecarte would be.
    let missing = || tr!("value" => "not installed").to_owned();

    let on_path = lsu.is_some() && layout::on_path();
    let mut details = vec![
        (
            // The path of the settings file.
            tr!("field" => "Settings").to_owned(),
            layout.conf().display().to_string(),
        ),
        (
            "lsu".to_owned(),
            match &lsu {
                // Said of the lsu program. PATH is the environment variable.
                Some(exe) if on_path => tr!("value" => "{exe}, on PATH", exe = exe.display()),
                Some(exe) => tr!("value" => "{exe}, not on PATH", exe = exe.display()),
                // Said of the lsu program, where its path would be.
                None => tr!("value" => "not found").to_owned(),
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
            // How the install is laid out: in the XDG directories, or in one directory.
            Kind::Xdg => tr!("value" => "XDG directories"),
            Kind::Portable => tr!("value" => "Portable, everything in one directory"),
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
        assert!(Action::Install.needs_lsu());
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
        let with_advice = format!("{why} Use --force.");
        Err(anyhow::Error::from(NeedsForce { why, with_advice }).context("removing demo"))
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
            ["Remove Demo anyway? [Remove anyway] Demo's remove step failed (exit 1). It stays installed.\nInstalled files require manual removal."]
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
    fn asking(mut action: Action, answers: &[Answer]) -> (Vec<String>, Option<Action>) {
        let mut asked = Vec::new();
        let mut answers = answers.iter().cloned();
        while let Some(prompt) = question(&action) {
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
        let (asked, start) = asking(remove.clone(), &[Answer::Bool(true)]);
        assert_eq!(asked, ["Remove Demo?"]);
        assert!(matches!(
            start,
            Some(Action::PluginRemove {
                confirmed: true,
                ..
            })
        ));
        assert_eq!(asking(remove.clone(), &[Answer::Cancelled]).1, None);
        // An unconfirmed remove that reaches a job removes nothing.
        let outcome = run_action(remove, &env, &Quiet::default());
        assert_eq!(outcome.unwrap(), None);

        // Only a folder can be linked, and Cancel there adds nothing.
        let add = Action::PluginAddSource {
            source: None,
            link: None,
        };
        let folder = dir.path().display().to_string();
        let (asked, start) = asking(add.clone(), &[text(&folder), Answer::Bool(true)]);
        assert_eq!(asked.len(), 2);
        assert_eq!(
            start,
            Some(Action::PluginAddSource {
                source: Some(folder.clone()),
                link: Some(true)
            })
        );
        let (asked, start) = asking(add.clone(), &[text(" https://example.org/p ")]);
        assert_eq!(asked, ["Plugin source"]);
        assert_eq!(
            start,
            Some(Action::PluginAddSource {
                source: Some("https://example.org/p".into()),
                link: Some(false)
            })
        );
        assert_eq!(
            asking(add.clone(), &[text(&folder), Answer::Cancelled]).1,
            None
        );
        assert_eq!(asking(add, &[text("  ")]).1, None);

        let add = Action::HidrawAdd {
            vid: None,
            pid: None,
        };
        let (asked, start) = asking(add.clone(), &[text("1209"), text("ffb0")]);
        assert_eq!(asked, ["Vendor ID", "Product ID"]);
        assert_eq!(
            start,
            Some(Action::HidrawAdd {
                vid: Some("1209".into()),
                pid: Some("ffb0".into())
            })
        );
        assert_eq!(asking(add, &[text("1209"), Answer::Cancelled]).1, None);

        let (_, start) = asking(Action::WineCommand, &[text("reg query 'a b'")]);
        let args = ["reg", "query", "a b"].map(str::to_owned).to_vec();
        assert_eq!(start, Some(Action::WineProgram(args)));
        assert_eq!(asking(Action::WineCommand, &[text("")]).1, None);

        let act = Action::PluginDo {
            name: "demo".into(),
            action: "ask".into(),
            args: None,
        };
        let (asked, start) = asking(act, &[text("")]);
        assert_eq!(asked, ["Arguments for ask"]);
        assert!(
            matches!(start, Some(Action::PluginDo { args: Some(args), .. }) if args.is_empty())
        );

        let stop = Action::StopWineserver { confirmed: false };
        assert_eq!(
            asking(stop.clone(), &[Answer::Bool(true)]).1,
            Some(Action::StopWineserver { confirmed: true })
        );
        assert_eq!(asking(stop, &[Answer::Cancelled]).1, None);

        // Nothing is asked for a button that needs no answer.
        assert_eq!(question(&Action::Install), None);
        assert_eq!(question(&Action::HidrawRemove), None);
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
        assert!(err.to_string().contains("No app named 'Pit House'"));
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
