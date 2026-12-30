use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};

use crate::frontend::{Cancelled, Frontend, Level};
use crate::layout::Layout;
use crate::stop::{Stop, POLL};
use crate::{prefix, proc};

/// How long stopping the wineserver of a stopped run may take.
const END_WINE: Duration = Duration::from_secs(10);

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
    /// Raised by the front end to end the run.
    pub stop: Stop,
    /// A wineserver from before the run, which has the user's programs in it.
    server_was_running: bool,
}

impl<'a> Ctx<'a> {
    pub fn new(
        layout: Layout,
        ui: &'a dyn Frontend,
        unattended: bool,
        debug: bool,
        tmp: PathBuf,
    ) -> Self {
        let stop = ui.stop();
        Self {
            ui,
            unattended,
            debug,
            winedebug: winedebug(debug),
            tmp,
            // Only a run that can be stopped ever needs to know.
            server_was_running: stop.can_be_raised() && prefix::server_running(&layout.pfx),
            stop,
            layout,
        }
    }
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

    pub fn stopped(&self) -> bool {
        self.stop.raised()
    }

    /// The check between two steps: an error once the run was stopped.
    pub fn check(&self) -> Result<(), Cancelled> {
        self.stop.check()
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

    /// Runs `cmd` to its end. A stop ends it and all it started, and is the
    /// error `Cancelled`.
    pub fn status(&self, cmd: &mut Command) -> Result<ExitStatus> {
        let status = proc::status(cmd, &self.stop)
            .with_context(|| format!("running {:?}", cmd.get_program()))?;
        Ok(status?)
    }

    /// What `cmd` prints. Read from a file, as Wine's background processes
    /// keep a pipe open after `wine` exits.
    pub fn stdout(&self, cmd: &mut Command) -> Result<String> {
        let mut file = tempfile::tempfile()?;
        cmd.stdin(Stdio::null())
            .stdout(file.try_clone()?)
            .stderr(Stdio::null());
        self.status(cmd)?;
        let mut bytes = Vec::new();
        file.seek(SeekFrom::Start(0))?;
        file.read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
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
        self.status(cmd.stdout(file.try_clone()?).stderr(file))
    }

    /// `run_logged` into install.log, true when the command succeeded. False
    /// after a stop too, so a caller that goes on checks for one.
    pub fn run(&self, cmd: &mut Command) -> bool {
        self.run_logged(&self.layout.install_log(), cmd)
            .map(|s| s.success())
            .unwrap_or(false)
    }

    /// Ends what a stopped run left running in the prefix, which also writes
    /// the registry. A wineserver from before the run is left alone.
    pub(crate) fn end_wine(&self) {
        let wineserver = self.layout.bin.join("wineserver");
        let pfx = &self.layout.pfx;
        if self.server_was_running || !wineserver.exists() || !prefix::server_running(pfx) {
            return;
        }
        let mut kill = self.cmd(wineserver);
        kill.arg("-k")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let _ = proc::status_within(&mut kill, END_WINE);

        let deadline = Instant::now() + END_WINE;
        while prefix::server_running(pfx) && Instant::now() < deadline {
            thread::sleep(POLL);
        }
    }
}

impl Drop for Ctx<'_> {
    fn drop(&mut self) {
        if self.stopped() {
            self.end_wine();
        }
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
        let mut ctx = Self::new(layout, ui, false, false, dir.join("tmp"));
        ctx.winedebug = "-all".to_owned();
        ctx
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

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::frontend::is_cancel;
    use crate::frontend::testing::Scripted;

    #[test]
    fn a_stopped_command_is_a_cancel_and_so_is_every_step_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let stop = Stop::new();
        let ui = Scripted::stopped_by(&stop);
        let ctx = Ctx::for_test(dir.path(), &ui);

        let printed = ctx.stdout(ctx.cmd("sh").args(["-c", "echo out; echo err >&2"]));
        assert_eq!(printed.unwrap(), "out\n");
        assert!(ctx.run(&mut ctx.cmd("true")));
        assert_eq!(ctx.check(), Ok(()));

        let raiser = stop.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            raiser.raise();
        });
        let started = Instant::now();
        let stopped = ctx.status(ctx.cmd("sleep").arg("60")).unwrap_err();
        assert!(is_cancel(&stopped));
        assert!(started.elapsed() < proc::GRACE);

        // Nothing more is started, and the next step boundary ends the run.
        assert!(!ctx.run(ctx.cmd("touch").arg(dir.path().join("late"))));
        assert!(!dir.path().join("late").exists());
        assert_eq!(ctx.check(), Err(Cancelled));
        let log = fs::read_to_string(ctx.layout.install_log()).unwrap();
        assert!(log.contains("touch"));
    }
}
