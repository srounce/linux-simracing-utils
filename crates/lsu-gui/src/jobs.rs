//! What each button does, as a job for a worker thread. A job asks its own
//! questions through the frontend it is given, so they show up as dialogs.
//! This follows lsu-tui's jobs, which ought to move into lsu-core.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use lsu_core::frontend::{Frontend, Level};
use lsu_core::layout::{self, Choice, Kind};
use lsu_core::plugins::{Plugins, Refresh, Row, Source};
use lsu_core::{action, apps, hidraw, install, migrate, run, self_update, session};

use crate::bridge::{lock, Quiet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Install,
    PluginAdd {
        name: String,
    },
    PluginAddSource,
    /// Every installed plugin when none is named.
    PluginUpdate {
        name: Option<String>,
    },
    /// To another branch or tag, which is asked for.
    PluginMove {
        base: String,
    },
    PluginRemove {
        name: String,
        label: String,
    },
    PluginDo {
        name: String,
        action: String,
        ask_args: bool,
    },
    /// An app of the prefix, by the name it is listed under.
    AppStart {
        name: String,
    },
    WineProgram(Vec<String>),
    /// A command line that is asked for.
    WineCommand,
    StopWineserver,
    HidrawList,
    HidrawAdd,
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
            Action::Install => "Install or update".to_owned(),
            Action::PluginAdd { name } => format!("Add {}", id(name)),
            Action::PluginAddSource => "Add a plugin from a source".to_owned(),
            Action::PluginUpdate { name: Some(name) } => format!("Update {}", id(name)),
            Action::PluginUpdate { name: None } => "Update all plugins".to_owned(),
            Action::PluginMove { base } => format!("Move {} to another branch or tag", id(base)),
            Action::PluginRemove { label, .. } => format!("Remove {label}"),
            Action::PluginDo { name, action, .. } => format!("{} {action}", id(name)),
            Action::AppStart { name } => format!("Start {name}"),
            Action::WineProgram(args) => format!("Start {}", args.join(" ")),
            Action::WineCommand => "Run a Wine program".to_owned(),
            Action::StopWineserver => "Stop the wineserver".to_owned(),
            Action::HidrawList => "Hidraw devices".to_owned(),
            Action::HidrawAdd => "Add a hidraw device".to_owned(),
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
            Action::Install
                | Action::PluginAdd { .. }
                | Action::PluginAddSource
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

/// `Ok(None)` when the user backed out before anything was done,
/// `Ok(Some(false))` when it ran and something in it failed.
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

/// An answer the user typed, or `None` when they left it empty.
fn typed(ui: &dyn Frontend, prompt: &str) -> Option<String> {
    ui.input(prompt, "")
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

fn install(env: &Env, ui: &dyn Frontend) -> Outcome {
    let (layout, choice) = layout::resolve(env.target().as_deref())?;
    // Without lsu on PATH the folder is the user's to pick, once.
    if choice == Choice::DefaultPortable {
        let default = layout.target.display().to_string();
        let dir = if layout.is_install() || env.unattended {
            default
        } else {
            ui.input("Install directory", &default).unwrap_or(default)
        };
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

fn add_source(env: &Env, ui: &dyn Frontend) -> Outcome {
    let Some(source) = typed(
        ui,
        "Plugin source: a git URL (with #branch-or-tag if wanted), the URL or path of a .tar.gz, .tar.xz or .zip, or the path of a folder",
    ) else {
        return Ok(None);
    };
    let folder = source.strip_prefix("file://").unwrap_or(&source);
    let link = Path::new(folder).is_dir()
        && ui.confirm(
            "Link the folder instead of copying it, so edits to it take effect without an update?",
            false,
        );
    let command = action::Command::Add {
        plugin: source,
        link,
        yes: false,
    };
    action::run(env.options(), command, ui).map(Some)
}

fn remove(env: &Env, ui: &dyn Frontend, name: String, label: &str) -> Outcome {
    let options = [
        "Cancel".to_owned(),
        format!("Remove {label}"),
        format!("Remove {label} even if its remove step fails"),
    ];
    let force = match ui.choose(&format!("Remove the {label} plugin?"), &options, 0) {
        1 => false,
        2 => true,
        _ => return Ok(None),
    };
    let command = action::Command::Remove {
        plugin: name,
        force,
    };
    action::run(env.options(), command, ui).map(Some)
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

fn hidraw_job(env: &Env, ui: &dyn Frontend, action: &Action) -> Outcome {
    let layout = session::installed(env.target().as_deref())?;
    let session = session::open(layout, ui, env.unattended, env.debug)?;
    let ctx = &session.ctx;

    let (change, vid, pid) = match action {
        Action::HidrawAdd => {
            let Some(vid) = typed(ui, "Vendor ID, 4 hex digits as lsusb shows them, e.g. 1209")
            else {
                return Ok(None);
            };
            let Some(pid) = typed(ui, "Product ID, e.g. ffb0") else {
                return Ok(None);
            };
            (hidraw::Action::Add, vid, pid)
        }
        list_or_remove => {
            let devices = hidraw::list(ctx)?;
            if devices.is_empty() {
                ui.message(Level::Info, "No device is read through hidraw.");
                return Ok(Some(true));
            }
            if *list_or_remove == Action::HidrawList {
                ui.message(Level::Plain, &devices.join("\n"));
                return Ok(Some(true));
            }
            let mut options = vec!["Cancel".to_owned()];
            options.extend(devices.iter().cloned());
            let picked = ui.choose("Remove which device?", &options, 0);
            let Some((vid, pid)) = picked
                .checked_sub(1)
                .and_then(|i| devices.get(i))
                .and_then(|device| device.split_once(':'))
            else {
                return Ok(None);
            };
            (hidraw::Action::Remove, vid.to_owned(), pid.to_owned())
        }
    };
    hidraw::run(ctx, change, &vid, &pid)?;
    Ok(Some(true))
}

pub fn run_action(action: Action, env: &Env, ui: &dyn Frontend) -> Outcome {
    let plugins = |command| action::run(env.options(), command, ui).map(Some);
    match action {
        Action::Install => install(env, ui),
        Action::PluginAdd { name } => plugins(action::Command::Add {
            plugin: name,
            link: false,
            yes: false,
        }),
        Action::PluginAddSource => add_source(env, ui),
        Action::PluginUpdate { name } => plugins(action::Command::Update {
            plugins: name.into_iter().collect(),
        }),
        Action::PluginMove { base } => match typed(ui, "Branch or tag to move to") {
            Some(reference) => plugins(action::Command::Update {
                plugins: vec![format!("{base}#{reference}")],
            }),
            None => Ok(None),
        },
        Action::PluginRemove { name, label } => remove(env, ui, name, &label),
        Action::PluginDo {
            name,
            action,
            ask_args,
        } => {
            let args = if ask_args {
                let prompt = format!("Arguments for {action}");
                words(&ui.input(&prompt, "").unwrap_or_default())
            } else {
                Vec::new()
            };
            plugins(action::Command::Do {
                plugin: name,
                action: Some(action),
                args,
            })
        }
        Action::AppStart { name } => start_app(env, ui, &name),
        Action::WineProgram(args) => start_wine(env, ui, &args),
        Action::WineCommand => {
            let line = typed(ui, "Wine command line, e.g. notepad or control");
            match line.map(|line| words(&line)) {
                Some(args) if !args.is_empty() => start_wine(env, ui, &args),
                _ => Ok(None),
            }
        }
        Action::StopWineserver => {
            let layout = session::installed(env.target().as_deref())?;
            if !ui.confirm(
                "Stop the wineserver? This ends every program running in the prefix.",
                false,
            ) {
                return Ok(None);
            }
            run::stop_wineserver(&layout)?;
            ui.message(Level::Success, "The wineserver is stopped.");
            Ok(Some(true))
        }
        Action::HidrawList | Action::HidrawAdd | Action::HidrawRemove => {
            hidraw_job(env, ui, &action)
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
            ask_args: false
        }
        .needs_lsu());
        assert!(Action::AppStart { name: "x".into() }.needs_lsu());
        assert!(!Action::AppStart { name: "x".into() }.changes_plugins());
        assert!(!Action::StopWineserver.needs_lsu());
        assert!(!Action::SelfUpdate { check: true }.needs_lsu());
        assert!(!Action::HidrawList.changes_plugins());
    }

    fn env(dir: &Path) -> Env {
        Env {
            target: Arc::new(Mutex::new(Some(dir.to_owned()))),
            plugin_index: None,
            unattended: true,
            debug: false,
        }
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
