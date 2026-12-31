//! What each menu action does, as a job for a worker thread. A job asks its
//! own questions through the frontend it is given, so they show up as
//! prompts over the log.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use lsu_core::frontend::{Cancelled, Frontend, Level, Question};
use lsu_core::i18n::Picker;
use lsu_core::layout::{self, Kind};
use lsu_core::plugins::{Plugins, Refresh, Row, Source};
use lsu_core::{action, apps, hidraw, install, migrate, run, self_update, session, tr};

use crate::app::{install_directory, language, not_found, not_installed, Action, Facts};
use crate::handle::Quiet;
use crate::term::lock;

/// `Ok(None)` when the user backed out before anything was done, which
/// cancelling one of the job's own questions does. `Ok(Some(false))` when it
/// ran and something in it failed.
pub type Job = Box<dyn FnOnce(&dyn Frontend) -> Result<Option<bool>> + Send>;

/// What every job needs to know about this run of lsu-tui.
#[derive(Clone)]
pub struct Env {
    /// The portable folder to work on, when one was named or chosen. Shared,
    /// because an install can choose it and a migration ends it.
    pub target: Arc<Mutex<Option<PathBuf>>>,
    pub plugin_index: Option<PathBuf>,
    pub unattended: bool,
    pub debug: bool,
    pub language: Picker,
    /// A line a job leaves for the menu it closes its log to return to.
    pub notice: Arc<Mutex<Option<String>>>,
}

/// A language setting kept under `dir`, with the languages found there.
#[cfg(test)]
pub fn picker_in(dir: &Path) -> Picker {
    lsu_core::i18n::Sources {
        env: &|_| None,
        conf: dir.join("lsu.conf"),
        embedded: &[],
        override_dir: dir.join("po"),
    }
    .picker()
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

/// The first option of a list that can be backed out of.
fn cancel_option() -> String {
    // The option that backs out of a question without doing anything.
    tr!("option" => "Cancel").to_owned()
}

/// An answer the user typed, or `None` when they left it empty or cancelled.
fn typed(ui: &dyn Frontend, prompt: &str) -> Option<String> {
    ui.input(prompt.into(), "")
        .ok()
        .flatten()
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

fn install(env: &Env, ui: &dyn Frontend) -> Result<Option<bool>> {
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

fn add_source(env: &Env, ui: &dyn Frontend) -> Result<Option<bool>> {
    let Some(source) = typed(
        ui,
        tr!("Plugin source: git URL (optionally with #branch or #tag), URL or path of a .tar.gz, .tar.xz or .zip archive, or path of a directory"),
    ) else {
        return Ok(None);
    };
    let folder = source.strip_prefix("file://").unwrap_or(&source);
    let link = if Path::new(folder).is_dir() {
        let asked = ui.confirm(
            Question::new(tr!("Symlink the directory instead of copying?")).detail(tr!(
                "Changes to a symlinked directory take effect without an update."
            )),
            false,
        );
        let Ok(link) = asked else {
            return Ok(None);
        };
        link
    } else {
        false
    };
    let command = action::Command::Add {
        plugin: source,
        link,
        yes: false,
    };
    action::run(env.options(), command, ui).map(Some)
}

fn remove(env: &Env, ui: &dyn Frontend, name: String, label: &str) -> Result<Option<bool>> {
    let options = [
        cancel_option(),
        // An option is one of the answers listed under a question.
        tr!("option" => "Remove").to_owned(),
        // Remove the plugin even if its remove step fails.
        tr!("option" => "Force remove").to_owned(),
    ];
    let question = tr!("Remove {label}?", label);
    let force = match ui.choose(Question::new(&question), &options, 0) {
        Ok(1) => false,
        Ok(2) => true,
        _ => return Ok(None),
    };
    let command = action::Command::Remove {
        plugin: name,
        force,
        yes: false,
    };
    action::run(env.options(), command, ui).map(Some)
}

fn start_wine(env: &Env, ui: &dyn Frontend, args: &[String]) -> Result<Option<bool>> {
    let layout = session::installed(env.target().as_deref())?;
    let args: Vec<OsString> = args.iter().map(OsString::from).collect();
    let log = run::spawn_detached(&layout, &args)?;
    ui.message(
        Level::Success,
        &tr!("Started. Output written to {log}", log = log.display()),
    );
    Ok(Some(true))
}

fn start_app(env: &Env, ui: &dyn Frontend, name: &str) -> Result<Option<bool>> {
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

fn hidraw_job(env: &Env, ui: &dyn Frontend, action: &Action) -> Result<Option<bool>> {
    let layout = session::installed(env.target().as_deref())?;
    let session = session::open(layout, ui, env.unattended, env.debug)?;
    let ctx = &session.ctx;

    let (change, vid, pid) = match action {
        Action::HidrawAdd => {
            let Some(vid) = typed(
                ui,
                tr!("Vendor ID, 4 hex digits as shown by lsusb, e.g. 1209"),
            ) else {
                return Ok(None);
            };
            let Some(pid) = typed(ui, tr!("Product ID, e.g. ffb0")) else {
                return Ok(None);
            };
            (hidraw::Action::Add, vid, pid)
        }
        list_or_remove => {
            let devices = hidraw::list(ctx)?;
            if devices.is_empty() {
                ui.message(Level::Info, tr!("No hidraw devices."));
                return Ok(Some(true));
            }
            if *list_or_remove == Action::HidrawList {
                ui.message(Level::Plain, &devices.join("\n"));
                return Ok(Some(true));
            }
            let mut options = vec![cancel_option()];
            options.extend(devices.iter().cloned());
            let picked = ui.choose(tr!("Device to remove").into(), &options, 0);
            let Some((vid, pid)) = picked
                .ok()
                .and_then(|picked| picked.checked_sub(1))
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

pub fn build(action: Action, env: Env) -> Job {
    Box::new(move |ui: &dyn Frontend| {
        let plugins = |command| action::run(env.options(), command, ui).map(Some);
        match action {
            Action::Install => install(&env, ui),
            Action::PluginAdd { name } => plugins(action::Command::Add {
                plugin: name,
                link: false,
                yes: false,
            }),
            Action::PluginAddSource => add_source(&env, ui),
            Action::PluginUpdate { name } => plugins(action::Command::Update {
                plugins: name.into_iter().collect(),
            }),
            Action::PluginMove { base } => match typed(ui, tr!("Branch or tag to switch to")) {
                Some(reference) => plugins(action::Command::Update {
                    plugins: vec![format!("{base}#{reference}")],
                }),
                None => Ok(None),
            },
            Action::PluginRemove { name, label } => remove(&env, ui, name, &label),
            Action::PluginDo {
                name,
                action,
                ask_args,
            } => {
                let args = if ask_args {
                    let prompt = tr!("Arguments for {action}", action);
                    match ui.input(Question::new(&prompt), "") {
                        Ok(line) => words(&line.unwrap_or_default()),
                        Err(Cancelled) => return Ok(None),
                    }
                } else {
                    Vec::new()
                };
                plugins(action::Command::Do {
                    plugin: name,
                    action: Some(action),
                    args,
                })
            }
            Action::AppStart { name } => start_app(&env, ui, &name),
            Action::WineProgram(args) => start_wine(&env, ui, &args),
            Action::WineCommand => {
                let line = typed(ui, tr!("Wine command, e.g. notepad or control"));
                match line.map(|line| words(&line)) {
                    Some(args) if !args.is_empty() => start_wine(&env, ui, &args),
                    _ => Ok(None),
                }
            }
            Action::StopWineserver => {
                let layout = session::installed(env.target().as_deref())?;
                let stop = ui.confirm(
                    tr!(
                        "Stop wineserver? All programs running in the Wine prefix will be stopped."
                    )
                    .into(),
                    false,
                );
                if stop != Ok(true) {
                    return Ok(None);
                }
                run::stop_wineserver(&layout)?;
                ui.message(Level::Success, tr!("Stopped wineserver."));
                Ok(Some(true))
            }
            Action::HidrawList | Action::HidrawAdd | Action::HidrawRemove => {
                hidraw_job(&env, ui, &action)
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
            Action::Language => {
                let picker = &env.language;
                let asked = ui.choose(language().into(), &picker.entries(), picker.current());
                let Ok(entry) = asked else {
                    return Ok(None);
                };
                let Some(line) = picker.pick(entry, "lsu-tui")? else {
                    return Ok(None);
                };
                ui.message(Level::Success, &line);
                *lock(&env.notice) = Some(line);
                Ok(Some(true))
            }
        }
    })
}

/// The plugin list, read without drawing anything. Each plugin is asked for
/// its status, so this runs off the thread that draws.
/// Comes with the first warning the read gave, if any.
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

/// `None` when there is no such file, which means not installed.
fn version_file(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_owned())
}

/// What the menus show about the install as it is now.
pub fn facts(env: &Env) -> Facts {
    let lsu = layout::lsu_exe();
    let Ok((layout, _)) = layout::resolve(env.target().as_deref()) else {
        return Facts {
            lsu: lsu.is_some(),
            ..Facts::default()
        };
    };
    let installed = layout.is_install();
    let folder = layout.target.display().to_string();
    let wine = version_file(&layout.wine_dir().join(".wine-version"));
    let winecarte = version_file(&layout.bin.join(".winecarte-version"));
    let on_path = lsu.is_some() && layout::on_path();
    let shown = |version: &Option<String>| version.clone().unwrap_or(not_installed().to_owned());
    // How the install is laid out: in the XDG directories, or in one directory.
    let xdg = tr!("value" => "XDG directories");

    let mut details = vec![
        (
            install_directory().to_owned(),
            if installed {
                folder.clone()
            } else {
                // Said of the install directory when nothing is installed in it yet.
                tr!("value" => "{dir} (not installed)", dir = folder)
            },
        ),
        (
            // How the install is laid out, which the value beside it says.
            tr!("field" => "Layout").to_owned(),
            match layout.kind {
                Kind::Xdg => xdg,
                Kind::Portable => tr!("value" => "Portable, everything in one directory"),
            }
            .to_owned(),
        ),
        (
            // The path of the settings file.
            tr!("field" => "Settings").to_owned(),
            layout.conf().display().to_string(),
        ),
        ("Wine".to_owned(), shown(&wine)),
        ("Winecarte".to_owned(), shown(&winecarte)),
        (
            "lsu".to_owned(),
            match &lsu {
                // Said of the lsu program. PATH is the environment variable.
                Some(exe) if on_path => tr!("value" => "{exe}, on PATH", exe = exe.display()),
                Some(exe) => tr!("value" => "{exe}, not on PATH", exe = exe.display()),
                None => not_found().to_owned(),
            },
        ),
        ("lsu-tui".to_owned(), env!("CARGO_PKG_VERSION").to_owned()),
    ];
    for (name, value) in session::env(&layout) {
        details.push((name.to_owned(), value));
    }

    Facts {
        installed,
        lsu: lsu.is_some(),
        lsu_on_path: on_path,
        folder,
        layout: match layout.kind {
            Kind::Xdg => xdg,
            // The install is in one directory, not in the XDG directories.
            Kind::Portable => tr!("value" => "Portable"),
        }
        .to_owned(),
        wine: wine.unwrap_or_default(),
        winecarte: winecarte.unwrap_or_default(),
        details,
    }
}

#[cfg(test)]
mod tests {
    use super::words;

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
}
