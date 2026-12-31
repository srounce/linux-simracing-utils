// Output that cannot be written, as into a closed pipe, must not stop work
// that is half done, which std's own macros would by panicking.
macro_rules! println {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout(), $($arg)*);
    }};
}
macro_rules! print {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = write!(std::io::stdout(), $($arg)*);
    }};
}
macro_rules! eprintln {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($arg)*);
    }};
}

mod cli;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use lsu_core::frontend::{is_cancel, Frontend, Level};
use lsu_core::install::{self, Options};
use lsu_core::{action, apps, hidraw, layout, migrate, run, session};

/// The exit status of a run the user cancelled at a prompt. A shell reports
/// the same for a program that Ctrl-C ended.
const EXIT_CANCELLED: u8 = 130;

#[derive(Parser)]
#[command(name = "lsu", version, about = "Sim racing utilities for Linux")]
struct Args {
    /// Use the portable install in this directory. The default is the XDG
    /// directories if lsu is on PATH, otherwise ~/linux-simracing-utils.
    #[arg(long, global = true, env = "TARGET_DIR", value_name = "DIR")]
    target_dir: Option<PathBuf>,

    /// Read the plugin list from this file instead of downloading it
    #[arg(long, global = true, env = "LSU_PLUGIN_INDEX", value_name = "FILE")]
    plugin_index: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Install or update Wine, the Wine prefix and Winecarte, then update
    /// the installed plugins. Programs are added with `lsu plugin add`.
    Install,

    /// Manage plugins. Each plugin installs one program.
    Plugin {
        #[command(subcommand)]
        command: Plugin,
    },

    /// Run a plugin action, or list the plugin's actions if none is given
    Do {
        /// The plugin's id, e.g. simhub
        plugin: String,

        /// status, fixup, or an action the plugin declares
        action: Option<String>,

        /// Arguments for the action
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },

    /// Run a Windows program in the Wine prefix with winehub. Used by
    /// desktop launchers.
    Run {
        /// A Windows program or shortcut and its arguments, as for wine
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },

    /// List and start apps, the programs that have a shortcut in the Wine prefix
    App {
        #[command(subcommand)]
        command: App,
    },

    /// Run the bundled Wine in the prefix, without winehub, e.g. lsu wine winecfg
    Wine {
        /// Arguments for wine
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },

    /// Run the bundled wineserver for the prefix, e.g. lsu wineserver -k to
    /// stop every program in it
    Wineserver {
        /// Arguments for wineserver
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },

    /// Run the bundled winetricks against the prefix with the bundled Wine,
    /// e.g. lsu winetricks list-installed
    Winetricks {
        /// Arguments for winetricks
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },

    /// Repair parts of an install
    Fix {
        #[command(subcommand)]
        command: Fix,
    },

    /// Make Wine use hidraw instead of SDL for a USB device. The change
    /// applies when wineserver next starts. NO_RESTART=1 leaves a running
    /// wineserver alone.
    Hidraw {
        #[command(subcommand)]
        command: Hidraw,
    },

    /// Update lsu to the latest release
    SelfUpdate {
        /// Only report whether a newer release exists
        #[arg(long)]
        check: bool,
    },

    #[command(hide = true)]
    WinehubManager,

    /// Helper commands for plugins
    Helper {
        #[command(subcommand)]
        helper: Helper,
    },
}

#[derive(Subcommand)]
enum Plugin {
    /// List available and installed plugins
    List,

    /// Fetch a plugin and run its install step
    Add {
        /// An id from `lsu plugin list`, or a source that is not in the
        /// plugin list: a git URL (optionally with #branch-or-tag), the URL
        /// or path of a .tar.gz, .tar.xz or .zip, or the path of a directory
        plugin: String,

        /// Symlink a directory instead of copying it, so edits to it take
        /// effect without an update
        #[arg(long)]
        link: bool,

        /// Add a source that is not in the plugin list without confirmation
        #[arg(long, short)]
        yes: bool,
    },

    /// Update installed plugins: download them again and rerun their install step
    Update {
        /// Ids of the plugins to update, all of them if none is given.
        /// id#ref switches a plugin from a git repository to that branch or tag.
        plugins: Vec<String>,
    },

    /// Run a plugin's remove step, then delete the plugin. The plugins that
    /// depend on it are removed first.
    Remove {
        /// The plugin's id
        plugin: String,

        /// Delete the plugin even when its remove step fails
        #[arg(long)]
        force: bool,

        /// Remove the plugins that depend on it too without confirmation
        #[arg(long, short)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum App {
    /// Print the name of every app, one per line
    List,

    /// Start an app as `lsu run` would, with winehub
    Run {
        /// A name from `lsu app list`, or the start of one. Case is ignored.
        name: String,

        /// Extra arguments, added after the ones its shortcut stores
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
}

#[derive(Subcommand)]
enum Hidraw {
    /// Add a device, e.g. lsu hidraw add 0x1209 0xffb0
    Add {
        /// Vendor ID, 4 hex digits with or without 0x (see lsusb)
        vid: String,
        /// Product ID
        pid: String,
    },
    /// Remove a device
    Remove {
        /// Vendor ID, 4 hex digits with or without 0x (see lsusb)
        vid: String,
        /// Product ID
        pid: String,
    },
}

#[derive(Subcommand)]
enum Helper {
    /// Print the install's paths as shell assignments, for running a plugin manually
    Env,
    /// Print the directory of a plugin the calling plugin depends on, at the
    /// version given in its plugin.toml
    Dep {
        /// The dependency's id
        id: String,
        /// A path inside the calling plugin. For a library that another
        /// plugin loaded, or when running manually.
        #[arg(long, value_name = "PATH")]
        from: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum Fix {
    /// Write launchers for new shortcuts and point every launcher for this
    /// install at its Wine
    Launchers {
        /// Only patch the launchers this run writes
        #[arg(long)]
        new: bool,
    },

    /// Move the install in ~/linux-simracing-utils, or the one given by
    /// --target-dir, into the XDG directories
    Migrate,
}

/// `text` as one shell word.
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn print_env(target_dir: Option<&Path>) -> anyhow::Result<bool> {
    let (layout, _) = layout::resolve(target_dir)?;
    for (name, value) in session::env(&layout) {
        println!("{name}={}", shell_quote(&value));
    }
    // bin/ first, so the bundled wine and winetricks win over system ones.
    let path = std::env::var("PATH").unwrap_or_default();
    let path = format!("{}:{path}", layout.bin.display());
    println!("PATH={}", shell_quote(&path));
    Ok(true)
}
fn print_dep(target_dir: Option<&Path>, id: &str, from: Option<&Path>) -> anyhow::Result<bool> {
    let (layout, _) = layout::resolve(target_dir)?;
    let identity = std::env::var(lsu_core::plugins::runner::IDENTITY_ENV).ok();
    let dir = lsu_core::plugins::dependency_dir(&layout, identity.as_deref(), from, id)?;
    println!("{}", dir.display());
    Ok(true)
}

fn print_apps(target_dir: Option<&Path>) -> anyhow::Result<bool> {
    let layout = session::installed(target_dir)?;
    for app in apps::list(&layout) {
        println!("{}", app.name);
    }
    Ok(true)
}

fn flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| v == "1")
}

fn main() -> ExitCode {
    let args = Args::parse();
    let frontend = cli::Cli::new();
    let ui: &dyn Frontend = &frontend;
    let target_dir = args.target_dir;
    let plugin_index = args.plugin_index;
    let plugins = |target_dir, plugin_index, command| {
        action::run(
            action::Options {
                target_dir,
                plugin_index,
                unattended: flag("UNATTENDED"),
                debug: flag("DEBUG"),
            },
            command,
            ui,
        )
    };
    let result = match args.command {
        Command::Install => install::run(
            Options {
                target_dir,
                plugin_index,
                unattended: flag("UNATTENDED"),
                debug: flag("DEBUG"),
            },
            ui,
        ),
        Command::Do {
            plugin,
            action,
            args,
        } => plugins(
            target_dir,
            plugin_index,
            action::Command::Do {
                plugin,
                action,
                args,
            },
        ),
        Command::Plugin { command } => plugins(
            target_dir,
            plugin_index,
            match command {
                Plugin::List => action::Command::List,
                Plugin::Add { plugin, link, yes } => action::Command::Add { plugin, link, yes },
                Plugin::Update { plugins } => action::Command::Update { plugins },
                Plugin::Remove { plugin, force, yes } => {
                    action::Command::Remove { plugin, force, yes }
                }
            },
        ),
        Command::Run { args } => match run::run(target_dir.as_deref(), &args) {
            Ok(code) => return ExitCode::from(code.clamp(0, 255) as u8),
            Err(err) => Err(err),
        },
        Command::App { command: App::List } => print_apps(target_dir.as_deref()),
        Command::App {
            command: App::Run { name, args },
        } => match apps::run(target_dir.as_deref(), &name, &args) {
            Ok(code) => return ExitCode::from(code.clamp(0, 255) as u8),
            Err(err) => Err(err),
        },
        Command::Hidraw { command } => {
            let (action, vid, pid) = match command {
                Hidraw::Add { vid, pid } => (hidraw::Action::Add, vid, pid),
                Hidraw::Remove { vid, pid } => (hidraw::Action::Remove, vid, pid),
            };
            session::installed(target_dir.as_deref())
                .and_then(|layout| session::open(layout, ui, flag("UNATTENDED"), false))
                .and_then(|session| hidraw::run(&session.ctx, action, &vid, &pid))
                .map(|()| true)
        }
        Command::Wine { args } => run::exec(target_dir.as_deref(), "wine", &args).map(|()| true),
        Command::Wineserver { args } => {
            run::exec(target_dir.as_deref(), "wineserver", &args).map(|()| true)
        }
        Command::Winetricks { args } => {
            run::exec_winetricks(target_dir.as_deref(), &args).map(|()| true)
        }
        Command::SelfUpdate { check } => lsu_core::self_update::run(ui, check),
        Command::WinehubManager => run::winehub_manager(target_dir.as_deref()).map(|()| true),
        Command::Fix {
            command: Fix::Launchers { new },
        } => session::installed(target_dir.as_deref())
            .and_then(|layout| run::update_launchers(layout, ui, new))
            .map(|()| true),
        Command::Fix {
            command: Fix::Migrate,
        } => migrate::source(target_dir.as_deref())
            .and_then(|from| migrate::run(from, ui, flag("UNATTENDED")))
            .map(|_| true),
        Command::Helper {
            helper: Helper::Env,
        } => print_env(target_dir.as_deref()),
        Command::Helper {
            helper: Helper::Dep { id, from },
        } => print_dep(target_dir.as_deref(), &id, from.as_deref()),
    };

    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(err) if is_cancel(&err) => {
            ui.message(Level::Warn, "Cancelled.");
            ExitCode::from(EXIT_CANCELLED)
        }
        Err(err) => {
            ui.message(Level::Error, &format!("{err:#}"));
            ExitCode::FAILURE
        }
    }
}
