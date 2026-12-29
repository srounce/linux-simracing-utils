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
use lsu_core::frontend::{Frontend, Level};
use lsu_core::install::{self, Options};
use lsu_core::{action, hidraw, launchers, layout, migrate, run, session};

#[derive(Parser)]
#[command(name = "lsu", version, about = "Sim racing utilities for Linux")]
struct Args {
    /// Work on the portable install in this folder. The default is the XDG
    /// directories when lsu is on PATH, else ~/linux-simracing-utils
    #[arg(long, global = true, env = "TARGET_DIR", value_name = "DIR")]
    target_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Install or update Wine, the Wine prefix and Winecarte, then the
    /// programs (plugins) picked from a menu
    Install {
        /// Install or update these plugins instead of asking, e.g.
        /// simhub,crewchief. "none" does only the base install
        #[arg(long, alias = "modules", value_name = "IDS")]
        plugins: Option<String>,

        /// Read the plugin list from this file, for working on the list
        #[arg(long, env = "LSU_PLUGIN_INDEX", value_name = "FILE")]
        plugin_index: Option<PathBuf>,
    },

    /// Run one action of a plugin, or list its actions when none is named
    Do {
        /// The plugin's id, e.g. simhub
        plugin: String,

        /// status, fixup, remove, or an action the plugin declares
        action: Option<String>,

        /// Passed on to the action
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },

    /// Start a program in the Wine prefix with winehub running alongside it.
    /// This is what desktop launchers call
    Run {
        /// A Windows program or shortcut and its arguments, as for wine
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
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

    /// Repair parts of an install
    Fix {
        #[command(subcommand)]
        command: Fix,
    },

    /// Make Wine expose a USB device through hidraw instead of SDL. The
    /// change applies when the wineserver next starts. NO_RESTART=1 never
    /// restarts a running one
    Hidraw {
        #[command(subcommand)]
        command: Hidraw,
    },

    /// Replace this lsu with the newest release
    SelfUpdate {
        /// Only report whether a newer release exists
        #[arg(long)]
        check: bool,
    },

    #[command(hide = true)]
    WinehubManager,

    /// What plugins use while they run
    Helper {
        #[command(subcommand)]
        helper: Helper,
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
    Remove { vid: String, pid: String },
}

#[derive(Subcommand)]
enum Helper {
    /// Print the bash library for plugins, used as `source <(lsu helper common)`
    Common,
    /// Print the install's paths as shell assignments, for a plugin run by hand
    Env,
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

    /// Move the install in ~/linux-simracing-utils, or the one --target-dir
    /// names, into the XDG directories
    Migrate,
}

/// `text` as one shell word.
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn print_env(target_dir: Option<&Path>) -> anyhow::Result<bool> {
    let (layout, _) = layout::resolve(target_dir)?;
    let path = |p: &Path| shell_quote(&p.display().to_string());
    println!("LSU_TARGET_DIR={}", path(&layout.target));
    println!("LSU_BINDIR={}", path(&layout.bin));
    println!("LSU_VARDIR={}", path(&layout.var));
    println!("LSU_LOGDIR={}", path(&layout.log));
    println!("WINEPREFIX={}", path(&layout.pfx));
    println!(
        "LSU_LAUNCH={}",
        shell_quote(&launchers::launch_command(&layout))
    );
    Ok(true)
}

fn migrate_from(target_dir: Option<&Path>) -> anyhow::Result<layout::Layout> {
    Ok(layout::Layout::portable(match target_dir {
        Some(dir) => layout::normalise_target(dir)?,
        None => layout::default_portable(),
    }))
}

fn flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| v == "1")
}

fn main() -> ExitCode {
    let args = Args::parse();
    let ui = cli::Cli::new();
    let target_dir = args.target_dir;
    let result = match args.command {
        Command::Install {
            plugins,
            plugin_index,
        } => install::run(
            Options {
                target_dir,
                plugin_index,
                plugins,
                unattended: flag("UNATTENDED"),
                debug: flag("DEBUG"),
            },
            &ui,
        ),
        Command::Do {
            plugin,
            action,
            args,
        } => action::run(
            action::Options {
                target_dir,
                plugin,
                action,
                args,
                unattended: flag("UNATTENDED"),
                debug: flag("DEBUG"),
            },
            &ui,
        ),
        Command::Run { args } => match run::run(target_dir.as_deref(), &args) {
            Ok(code) => return ExitCode::from(code.clamp(0, 255) as u8),
            Err(err) => Err(err),
        },
        Command::Hidraw { command } => {
            let (action, vid, pid) = match command {
                Hidraw::Add { vid, pid } => (hidraw::Action::Add, vid, pid),
                Hidraw::Remove { vid, pid } => (hidraw::Action::Remove, vid, pid),
            };
            session::installed(target_dir.as_deref())
                .and_then(|layout| session::open(layout, &ui, flag("UNATTENDED"), false))
                .and_then(|session| hidraw::run(&session.ctx, action, &vid, &pid))
                .map(|()| true)
        }
        Command::Wine { args } => run::exec(target_dir.as_deref(), "wine", &args).map(|()| true),
        Command::Wineserver { args } => {
            run::exec(target_dir.as_deref(), "wineserver", &args).map(|()| true)
        }
        Command::SelfUpdate { check } => lsu_core::self_update::run(&ui, check),
        Command::WinehubManager => run::winehub_manager(target_dir.as_deref()).map(|()| true),
        Command::Fix {
            command: Fix::Launchers { new },
        } => session::installed(target_dir.as_deref())
            .and_then(|layout| run::update_launchers(layout, &ui, new))
            .map(|()| true),
        Command::Fix {
            command: Fix::Migrate,
        } => migrate_from(target_dir.as_deref())
            .and_then(|from| migrate::run(from, &ui, flag("UNATTENDED")))
            .map(|_| true),
        Command::Helper {
            helper: Helper::Env,
        } => print_env(target_dir.as_deref()),
        Command::Helper {
            helper: Helper::Common,
        } => {
            print!("{}", lsu_core::scripts::common_lib());
            return ExitCode::SUCCESS;
        }
    };

    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(err) => {
            ui.message(Level::Error, &format!("{err:#}"));
            ExitCode::FAILURE
        }
    }
}
