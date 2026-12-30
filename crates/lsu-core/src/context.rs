use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};

use anyhow::{Context as _, Result};

use crate::frontend::{Frontend, Level};
use crate::layout::Layout;

/// What every step of a run needs: where the install lives, how to talk to
/// the user and how to start programs against the prefix.
pub struct Ctx<'a> {
    pub layout: Layout,
    pub ui: &'a dyn Frontend,
    pub unattended: bool,
    pub debug: bool,
    pub winedebug: String,
    /// Scratch space, removed when the run ends.
    pub tmp: PathBuf,
}

impl Ctx<'_> {
    pub fn info(&self, text: impl AsRef<str>) {
        self.ui.message(Level::Info, text.as_ref());
    }

    pub fn success(&self, text: impl AsRef<str>) {
        self.ui.message(Level::Success, text.as_ref());
    }

    pub fn warn(&self, text: impl AsRef<str>) {
        self.ui.message(Level::Warn, text.as_ref());
    }

    /// PATH with the install's bin/ first, so a bare `wine` is the bundled one.
    pub fn path_env(&self) -> String {
        let path = std::env::var("PATH").unwrap_or_default();
        format!("{}:{}", self.layout.bin.display(), path)
    }

    /// A command with the environment every program run against the prefix gets.
    pub fn cmd(&self, program: impl AsRef<OsStr>) -> Command {
        let mut cmd = Command::new(program);
        cmd.env("PATH", self.path_env())
            .env("WINEPREFIX", &self.layout.pfx)
            .env("WINEDEBUG", &self.winedebug);
        cmd
    }

    pub fn wine(&self) -> Command {
        self.cmd(self.layout.bin.join("wine"))
    }

    pub fn wineserver(&self) -> Command {
        self.cmd(self.layout.bin.join("wineserver"))
    }

    /// Runs `cmd` with its output appended to `log`, after a line naming it.
    pub fn run_logged(&self, log: &Path, cmd: &mut Command) -> Result<ExitStatus> {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .with_context(|| format!("opening {}", log.display()))?;
        let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy()).collect();
        writeln!(
            file,
            "---\n{} {}",
            cmd.get_program().to_string_lossy(),
            args.join(" ")
        )?;
        cmd.stdout(file.try_clone()?)
            .stderr(file)
            .status()
            .with_context(|| format!("running {:?}", cmd.get_program()))
    }

    /// `run_logged` into install.log, true when the command succeeded.
    pub fn run(&self, cmd: &mut Command) -> bool {
        self.run_logged(&self.layout.install_log(), cmd)
            .map(|s| s.success())
            .unwrap_or(false)
    }
}

#[cfg(test)]
impl<'a> Ctx<'a> {
    /// An empty portable install under `dir`, with no Wine in it.
    pub(crate) fn for_test(dir: &Path, ui: &'a dyn Frontend) -> Self {
        let layout = Layout::portable(dir.to_owned());
        for folder in [&layout.var, &layout.log, &layout.plugins] {
            std::fs::create_dir_all(folder).unwrap();
        }
        Self {
            ui,
            unattended: false,
            debug: false,
            winedebug: "-all".to_owned(),
            tmp: dir.join("tmp"),
            layout,
        }
    }
}

/// WINEDEBUG as the user set it, else quiet unless debugging.
pub fn winedebug(debug: bool) -> String {
    std::env::var("WINEDEBUG")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| {
            if debug {
                "+seh,+loaddll,+module"
            } else {
                "-all"
            }
            .to_owned()
        })
}
