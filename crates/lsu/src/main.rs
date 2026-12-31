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
use lsu_core::{action, apps, help, hidraw, layout, migrate, run, session, tr};

/// The exit status of a run the user cancelled at a prompt. A shell reports
/// the same for a program that Ctrl-C ended.
const EXIT_CANCELLED: u8 = 130;

// Help texts are `tr!` calls, not doc comments, so that they are translated.
#[derive(Parser)]
#[command(name = "lsu", version, about = tr!("help" => "Sim racing utilities for Linux"))]
struct Args {
    #[arg(long, global = true, env = "TARGET_DIR", value_name = help::dir(), help = help::target_dir())]
    target_dir: Option<PathBuf>,

    #[arg(
        long,
        global = true,
        env = "LSU_PLUGIN_INDEX",
        value_name = help::file(),
        // FILE is the value of the option, translated as the value name "FILE".
        help = tr!("help" => "Read the plugin list from FILE instead of downloading it")
    )]
    plugin_index: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

/// Value names and help texts that several commands use.
mod shared {
    use lsu_core::tr;

    pub fn plugin() -> &'static str {
        // Stands for the id of a plugin in a usage line, as in lsu do <PLUGIN>.
        tr!("value name" => "PLUGIN")
    }

    pub fn args() -> &'static str {
        // Stands for the arguments passed on to another program in a usage line, as in lsu wine [ARGS]...
        tr!("value name" => "ARGS")
    }

    pub fn vid() -> &'static str {
        tr!("help" => "Vendor ID, 4 hex digits with or without 0x (see lsusb)")
    }

    pub fn pid() -> &'static str {
        tr!("help" => "Product ID")
    }
}

#[derive(Subcommand)]
enum Command {
    #[command(about = tr!("help" => "Install or update Wine, the Wine prefix and Winecarte, then update the installed plugins. Programs are added with `lsu plugin add`"))]
    Install,

    #[command(about = tr!("help" => "Manage plugins. Each plugin installs one program"))]
    Plugin {
        #[command(subcommand)]
        command: Plugin,
    },

    #[command(about = tr!("help" => "Run a plugin action, or list the plugin's actions if none is given"))]
    Do {
        #[arg(value_name = shared::plugin(), help = tr!("help" => "Plugin id, e.g. simhub"))]
        plugin: String,

        #[arg(
            // Stands for the name of a plugin action in a usage line, as in lsu do <PLUGIN> [ACTION].
            value_name = tr!("value name" => "ACTION"),
            // status and fixup are action names and stay as they are.
            help = tr!("help" => "status, fixup, or an action the plugin declares")
        )]
        action: Option<String>,

        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_name = shared::args(),
            help = tr!("help" => "Arguments for the action")
        )]
        args: Vec<String>,
    },

    #[command(about = tr!("help" => "Run a Windows program in the Wine prefix with winehub. Used by desktop launchers"))]
    Run {
        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_name = shared::args(),
            help = tr!("help" => "A Windows program or shortcut and its arguments, as for wine")
        )]
        args: Vec<OsString>,
    },

    #[command(about = tr!("help" => "List and start apps (programs with a shortcut in the Wine prefix)"))]
    App {
        #[command(subcommand)]
        command: App,
    },

    #[command(about = tr!("help" => "Run the bundled Wine in the Wine prefix, without winehub, e.g. lsu wine winecfg"))]
    Wine {
        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_name = shared::args(),
            help = tr!("help" => "Arguments for wine")
        )]
        args: Vec<OsString>,
    },

    #[command(about = tr!("help" => "Run the bundled wineserver for the Wine prefix, e.g. lsu wineserver -k to stop all programs in the Wine prefix"))]
    Wineserver {
        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_name = shared::args(),
            help = tr!("help" => "Arguments for wineserver")
        )]
        args: Vec<OsString>,
    },

    #[command(about = tr!("help" => "Run the bundled winetricks on the Wine prefix with the bundled Wine, e.g. lsu winetricks list-installed"))]
    Winetricks {
        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_name = shared::args(),
            help = tr!("help" => "Arguments for winetricks")
        )]
        args: Vec<OsString>,
    },

    #[command(about = tr!("help" => "Repair parts of an install"))]
    Fix {
        #[command(subcommand)]
        command: Fix,
    },

    #[command(about = tr!("help" => "Make Wine use hidraw instead of SDL for a USB device. The change takes effect when wineserver next starts. With NO_RESTART=1 a running wineserver is not restarted"))]
    Hidraw {
        #[command(subcommand)]
        command: Hidraw,
    },

    #[command(about = tr!("help" => "Update lsu to the latest release"))]
    SelfUpdate {
        #[arg(long, help = tr!("help" => "Check for a newer release without installing it"))]
        check: bool,
    },

    #[command(hide = true)]
    WinehubManager,

    #[command(about = tr!("help" => "Helper commands for plugins"))]
    Helper {
        #[command(subcommand)]
        helper: Helper,
    },
}

#[derive(Subcommand)]
enum Plugin {
    #[command(about = tr!("help" => "List available and installed plugins"))]
    List,

    #[command(about = tr!("help" => "Download a plugin and run its install step"))]
    Add {
        #[arg(
            value_name = shared::plugin(),
            help = tr!("help" => "Plugin id from `lsu plugin list`, or a plugin source: a git URL (optionally with #branch-or-tag), the URL or path of a .tar.gz, .tar.xz or .zip archive, or the path of a directory")
        )]
        plugin: String,

        #[arg(long, help = tr!("help" => "Symlink the directory instead of copying it. Edits take effect without an update"))]
        link: bool,

        #[arg(long, short, help = tr!("help" => "Add a source that is not in the plugin list without confirmation"))]
        yes: bool,
    },

    #[command(about = tr!("help" => "Update installed plugins: download them again and rerun their install step"))]
    Update {
        #[arg(
            // Stands for the ids of plugins in a usage line, as in lsu plugin update [PLUGINS]...
            value_name = tr!("value name" => "PLUGINS"),
            help = tr!("help" => "Plugin ids. Default: all installed plugins. id#ref switches a plugin from a git repository to that branch or tag")
        )]
        plugins: Vec<String>,
    },

    #[command(about = tr!("help" => "Run a plugin's remove step, then remove the plugin. The plugins that depend on it are removed first"))]
    Remove {
        #[arg(value_name = shared::plugin(), help = tr!("help" => "Plugin id"))]
        plugin: String,

        #[arg(long, help = tr!("help" => "Remove the plugin even if its remove step fails"))]
        force: bool,

        #[arg(long, short, help = tr!("help" => "Remove the plugins that depend on it too without confirmation"))]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum App {
    #[command(about = tr!("help" => "List app names, one per line"))]
    List,

    #[command(about = tr!("help" => "Start an app with winehub, like `lsu run`"))]
    Run {
        #[arg(
            // Stands for the name of an app in a usage line, as in lsu app run <NAME>.
            value_name = tr!("value name" => "NAME"),
            help = tr!("help" => "A name from `lsu app list`, or the start of one. Case is ignored")
        )]
        name: String,

        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_name = shared::args(),
            help = tr!("help" => "Extra arguments, added after the ones stored in the shortcut")
        )]
        args: Vec<OsString>,
    },
}

#[derive(Subcommand)]
enum Hidraw {
    #[command(about = tr!("help" => "Add a device, e.g. lsu hidraw add 0x1209 0xffb0"))]
    Add {
        #[arg(help = shared::vid())]
        vid: String,
        #[arg(help = shared::pid())]
        pid: String,
    },
    #[command(about = tr!("help" => "Remove a device"))]
    Remove {
        #[arg(help = shared::vid())]
        vid: String,
        #[arg(help = shared::pid())]
        pid: String,
    },
}

#[derive(Subcommand)]
enum Helper {
    #[command(about = tr!("help" => "Print the install's paths as shell assignments, for running a plugin manually"))]
    Env,
    #[command(about = tr!("help" => "Print the directory of a dependency of the calling plugin, at the version given in plugin.toml"))]
    Dep {
        #[arg(
            // Stands for the id of a dependency in a usage line, as in lsu helper dep <ID>.
            value_name = tr!("value name" => "ID"),
            help = tr!("help" => "Dependency id")
        )]
        id: String,
        #[arg(
            long,
            // Stands for a path given to an option, as in --from <PATH>.
            value_name = tr!("value name" => "PATH"),
            help = tr!("help" => "Path inside the calling plugin. Required when run manually or from a library loaded by another plugin")
        )]
        from: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum Fix {
    #[command(about = tr!("help" => "Write launchers for new shortcuts and update all launchers of this install to use the bundled Wine"))]
    Launchers {
        #[arg(long, help = tr!("help" => "Patch only newly written launchers"))]
        new: bool,
    },

    #[command(about = tr!("help" => "Move the install in ~/linux-simracing-utils, or in --target-dir, to the XDG directories"))]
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

/// What `lsu app list` prints, one name a line. Scripts read it.
fn app_names(layout: &layout::Layout) -> Vec<String> {
    let apps = apps::list(layout);
    apps.into_iter().map(|app| app.name).collect()
}

fn print_apps(target_dir: Option<&Path>) -> anyhow::Result<bool> {
    let layout = session::installed(target_dir)?;
    for name in app_names(&layout) {
        println!("{name}");
    }
    Ok(true)
}

fn flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| v == "1")
}

fn main() -> ExitCode {
    lsu_core::i18n::init();
    let args: Args = help::parse();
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
            ui.message(Level::Warn, tr!("Cancelled."));
            ExitCode::from(EXIT_CANCELLED)
        }
        Err(err) => {
            ui.message(Level::Error, &format!("{err:#}"));
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use lsu_core::i18n::pseudo;
    use lsu_core::layout::Layout;
    // Under another name, so that extraction leaves the sentences of the tests out.
    use lsu_core::tr as translate;

    use super::{app_names, Args};

    /// The English help of every command, one file each.
    const HELP: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/fixtures/help");

    #[test]
    fn the_english_help_is_unchanged() {
        let command = lsu_core::help::command::<Args>();
        lsu_core::help::testing::assert_snapshots(&command, HELP.as_ref());
    }

    #[test]
    fn every_help_text_is_translated() {
        let found = pseudo::with(|| {
            let command = lsu_core::help::command::<Args>();
            // Vendor and product id keep the short names USB tools use.
            lsu_core::help::testing::unmarked(&command, &["vid", "pid"])
        });
        assert_eq!(found, Vec::<String>::new());
    }

    #[test]
    fn the_app_list_is_the_same_in_any_language() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::portable(dir.path().to_owned());
        let menu = layout
            .pfx
            .join("drive_c/ProgramData/Microsoft/Windows/Start Menu/Programs");
        fs::create_dir_all(&menu).unwrap();
        // One app is named as a message is, and is still listed as written.
        for shortcut in ["SimHub.lnk", "Cancelled..lnk", "Uninstall SimHub.lnk"] {
            fs::write(menu.join(shortcut), "").unwrap();
        }

        let english = app_names(&layout);
        assert_eq!(english, ["Cancelled.", "SimHub"]);
        pseudo::with(|| {
            assert_eq!(translate!("Cancelled."), "«Cancelled.»");
            assert_eq!(app_names(&layout), english);
        });
    }
}
