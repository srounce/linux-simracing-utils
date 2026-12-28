mod cli;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use lsu_core::frontend::{Frontend, Level};
use lsu_core::install::{self, Options};

#[derive(Parser)]
#[command(name = "lsu", version, about = "Sim racing utilities for Linux")]
struct Args {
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

        /// Where to install
        #[arg(long, env = "TARGET_DIR", value_name = "DIR")]
        target_dir: Option<PathBuf>,
    },

    /// What plugins use while they run
    Helper {
        #[command(subcommand)]
        helper: Helper,
    },
}

#[derive(Subcommand)]
enum Helper {
    /// Print the bash library for plugins, used as `source <(lsu helper common)`
    Common,
}

fn flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| v == "1")
}

fn main() -> ExitCode {
    let args = Args::parse();
    let ui = cli::Cli::new();
    let result = match args.command {
        Command::Install {
            plugins,
            target_dir,
        } => install::run(
            Options {
                target_dir,
                plugins,
                unattended: flag("UNATTENDED"),
                debug: flag("DEBUG"),
            },
            &ui,
        ),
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
