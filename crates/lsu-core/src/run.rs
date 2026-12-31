//! `lsu run`, what desktop launchers start: a program in the prefix, with
//! winehub alongside it for as long as anything in the prefix is running.

use std::ffi::OsString;
use std::fs::{self, File};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use anyhow::{bail, Context as _, Result};

use crate::frontend::{Frontend, Level, LogFrontend};
use crate::layout::{Kind, Layout};
use crate::{launchers, session, shortcut, tr, winetricks};

fn pidfile(layout: &Layout) -> PathBuf {
    layout.pfx.join("winehub.pid")
}

/// Whether the manager a pidfile names is still running.
fn pid_running(pidfile: &Path) -> bool {
    let pid = fs::read_to_string(pidfile)
        .ok()
        .and_then(|text| text.trim().parse::<libc::pid_t>().ok());
    // SAFETY: signal 0 only checks that the process exists.
    pid.is_some_and(|pid| pid > 0 && unsafe { libc::kill(pid, 0) } == 0)
}

/// Whether a session started by `lsu run` is still going.
pub fn manager_running(layout: &Layout) -> bool {
    pid_running(&pidfile(layout))
}

fn command(layout: &Layout, program: &Path) -> Command {
    let path = std::env::var("PATH").unwrap_or_default();
    let mut cmd = Command::new(program);
    cmd.env("PATH", format!("{}:{path}", layout.bin.display()))
        .env("WINEPREFIX", &layout.pfx)
        .env("WINEDEBUG", crate::context::winedebug(false));
    cmd
}

/// `lsu wine` and `lsu wineserver`: replaces this process with one of the
/// bundled Wine's programs, run against the prefix, and starts nothing else.
pub fn exec(target_dir: Option<&Path>, tool: &str, args: &[OsString]) -> Result<()> {
    let layout = session::installed(target_dir)?;
    let program = layout.bin.join(tool);
    let err = command(&layout, &program).args(args).exec();
    bail!(tr!(
        "Cannot start {program}: {err}",
        program = program.display(),
        err
    ));
}

/// `lsu winetricks`: replaces this process with the bundled winetricks, run
/// against the prefix with the bundled Wine.
pub fn exec_winetricks(target_dir: Option<&Path>, args: &[OsString]) -> Result<()> {
    let layout = session::installed(target_dir)?;
    let program = winetricks::bundled(&layout)?;
    let mut cmd = command(&layout, &program);
    winetricks::pin_wine(&mut cmd, &layout.bin.join("wine"));
    let err = cmd.args(args).exec();
    bail!(tr!(
        "Cannot start {program}: {err}",
        program = program.display(),
        err
    ));
}

/// The Wine command for `args`. A shortcut to a program becomes the program,
/// its stored arguments and its working directory, so that the exit status
/// and the arguments after it are the program's. Wine opens any other.
fn wine(layout: &Layout, args: &[OsString]) -> Command {
    let mut cmd = command(layout, &layout.bin.join("wine"));
    let launch = args
        .first()
        .and_then(|first| first.to_str())
        .and_then(|lnk| shortcut::launch(&layout.pfx, lnk));
    match launch {
        Some(launch) => {
            cmd.args(launch.command).args(&args[1..]);
            if let Some(dir) = launch.dir {
                cmd.current_dir(dir);
            }
        }
        None => {
            cmd.args(args);
        }
    }
    cmd
}

/// Starts `cmd` and returns at once, for a caller that keeps the terminal.
/// The program's output goes to the log file returned, and it is in a
/// process group of its own so a Ctrl-C for the caller does not end it.
fn spawn_logged(layout: &Layout, mut cmd: Command) -> Result<PathBuf> {
    fs::create_dir_all(&layout.log)?;
    let path = layout.log.join("wine-program.log");
    let log = File::create(&path)?;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .process_group(0)
        .spawn()
        .with_context(|| format!("starting {:?}", cmd.get_program()))?;
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(path)
}

/// Starts Wine with exactly `args` and returns at once, as `spawn_logged`.
pub fn spawn_detached(layout: &Layout, args: &[OsString]) -> Result<PathBuf> {
    let mut cmd = command(layout, &layout.bin.join("wine"));
    cmd.args(args);
    spawn_logged(layout, cmd)
}

/// The command that starts the winehub manager for this install.
fn manager(layout: &Layout) -> Result<Command> {
    let lsu = crate::layout::lsu_exe().context("lsu executable not found")?;
    let mut manager = Command::new(lsu);
    if layout.kind == Kind::Portable {
        manager.arg("--target-dir").arg(&layout.target);
    }
    manager
        .arg("winehub-manager")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(manager)
}

/// Starts what `run` would and returns at once, with winehub alongside and
/// the output in the log file returned.
pub fn start_detached(layout: &Layout, args: &[OsString]) -> Result<PathBuf> {
    let mut manager = manager(layout)?;
    let pidfile = pidfile(layout);
    let wanted = !pid_running(&pidfile);
    if wanted {
        let _ = fs::remove_file(&pidfile);
    }
    let log = spawn_logged(layout, wine(layout, args))?;
    if wanted {
        if let Ok(mut child) = manager.process_group(0).spawn() {
            // Reaped, or its pid would still look alive after it exits.
            thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
    Ok(log)
}

/// Stops the prefix's wineserver, and with it every program in the prefix.
pub fn stop_wineserver(layout: &Layout) -> Result<()> {
    let wineserver = layout.bin.join("wineserver");
    command(layout, &wineserver)
        .arg("-k")
        .stdin(Stdio::null())
        .status()
        .with_context(|| format!("starting {}", wineserver.display()))?;
    Ok(())
}

/// Runs Wine with `args` and returns its exit status. A shortcut to a program
/// is started as the program. The first program in the prefix also starts
/// the winehub manager, which outlives it.
pub fn run(target_dir: Option<&Path>, args: &[OsString]) -> Result<i32> {
    let layout = session::installed(target_dir)?;
    let mut wine = wine(&layout, args);
    let pidfile = pidfile(&layout);

    if pid_running(&pidfile) {
        let err = wine.exec();
        bail!(tr!(
            "Cannot start {program}: {err}",
            program = format_args!("{:?}", wine.get_program()),
            err
        ));
    }
    let _ = fs::remove_file(&pidfile);

    let mut program = wine
        .spawn()
        .with_context(|| format!("starting {:?}", wine.get_program()))?;

    // A manager that fails to start costs the session winehub, not the program.
    let _ = manager(&layout)?.spawn();

    let status = program.wait()?;
    Ok(status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)))
}

/// Runs winehub until the last program in the prefix has exited, then writes
/// launchers for the shortcuts the session's programs saved.
pub fn winehub_manager(target_dir: Option<&Path>) -> Result<()> {
    let layout = session::installed(target_dir)?;
    fs::create_dir_all(&layout.log)?;
    let pidfile = pidfile(&layout);

    let log = File::create(layout.log.join("winehub.log"))?;
    let winehub = command(&layout, &layout.bin.join("winehub"))
        .env(
            "WINECARTE_WINE2LINUX_EXE",
            layout.bin.join("wine2linux.exe"),
        )
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn();
    // The pidfile marks a manager as running, with or without winehub.
    fs::write(&pidfile, format!("{}\n", std::process::id()))?;

    // Wine needs a moment to start the wineserver the wait is for.
    thread::sleep(Duration::from_secs(2));
    let _ = command(&layout, &layout.bin.join("wineserver"))
        .arg("-w")
        .status();

    if let Ok(mut winehub) = winehub {
        // SAFETY: the pid is our own child, which has not been waited for.
        unsafe { libc::kill(winehub.id() as libc::pid_t, libc::SIGTERM) };
        let _ = winehub.wait();
    }
    let _ = fs::remove_file(&pidfile);

    let ui = LogFrontend::append(&layout.log.join("launchers.log"))?;
    update_launchers(layout, &ui, true)
}

/// `lsu fix launchers`.
pub fn update_launchers(layout: Layout, ui: &dyn Frontend, only_new: bool) -> Result<()> {
    let session = session::open(layout, ui, true, false)?;
    launchers::update(&session.ctx, only_new);
    session.ctx.check()?;
    ui.message(Level::Info, tr!("Desktop launchers are up to date."));
    Ok(())
}
