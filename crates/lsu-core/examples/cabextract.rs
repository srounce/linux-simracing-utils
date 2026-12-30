//! Runs `lsu install` unattended with cabextract taken from a URL, to try the
//! bundling against a build that is not published yet:
//!
//!     cargo run -p lsu-core --example cabextract -- <target dir> <plugin index> <url> <log>
//!
//! What the install says is appended to `<log>`.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use lsu_core::frontend::LogFrontend;
use lsu_core::install::{self, Options};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [target, index, url, log] = args.as_slice() else {
        eprintln!("usage: cabextract <target dir> <plugin index> <url> <log>");
        return ExitCode::FAILURE;
    };
    let ui = LogFrontend::append(Path::new(log)).expect("<log> can be written");
    let options = Options {
        target_dir: Some(PathBuf::from(target)),
        plugin_index: Some(PathBuf::from(index)),
        unattended: true,
        debug: false,
    };

    match install::run_with_cabextract_from(options, &ui, url) {
        Ok(ok) => {
            println!("Finished: {ok}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            println!("Failed: {err:#}");
            ExitCode::FAILURE
        }
    }
}
