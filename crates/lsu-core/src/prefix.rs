//! The Wine prefix shared by every program this installs.

use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, Context as _, Result};

use crate::context::Ctx;
use crate::proc::Running;
use crate::stop::POLL;
use crate::{launchers, tr, winetricks};

const DWORD: &str = "REG_DWORD";
const SZ: &str = "REG_SZ";

const WINEBUS: &str = r"HKLM\System\CurrentControlSet\Services\winebus";

/// Key, value name, type and data, applied on every run.
const REGISTRY: &[(&str, &str, &str, &str)] = &[
    (
        r"HKCU\Software\Microsoft\Avalon.Graphics",
        "DisableHWAcceleration",
        DWORD,
        "1",
    ),
    (WINEBUS, "Enable SDL", DWORD, "0"),
    (WINEBUS, "Map Controllers", DWORD, "0"),
    (WINEBUS, "DisableInput", DWORD, "1"),
    (
        r"HKLM\SYSTEM\CurrentControlSet\Services\edgeupdate",
        "Start",
        DWORD,
        "4",
    ),
    (
        r"HKLM\SYSTEM\CurrentControlSet\Services\edgeupdatem",
        "Start",
        DWORD,
        "4",
    ),
    // Some distributions export where the Linux .Net lives for every session.
    // Wine passes that on and Windows .Net then looks for its runtime there.
    // Values set here win over the Linux ones.
    (
        r"HKCU\Environment",
        "DOTNET_ROOT",
        SZ,
        r"C:\Program Files\dotnet",
    ),
    (
        r"HKCU\Environment",
        "DOTNET_ROOT_X64",
        SZ,
        r"C:\Program Files\dotnet",
    ),
    (
        r"HKCU\Environment",
        "DOTNET_ROOT_X86",
        SZ,
        r"C:\Program Files (x86)\dotnet",
    ),
];

fn prefix_log(ctx: &Ctx) -> Result<File> {
    let path = ctx.layout.prefix_log();
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))
}

/// How long Wine's own services may keep a wineserver alive after the last
/// program of a setup step has exited.
const SERVICES: Duration = Duration::from_secs(90);

/// Waits for the wineserver, which writes the registry to disk on exit. One
/// that outlives the wait has the user's programs in it, so the run goes on.
fn wait_for_wineserver(ctx: &Ctx) {
    if !wait(ctx, SERVICES) && !ctx.stopped() {
        ctx.warn(tr!(
            "Timed out waiting for programs in the Wine prefix to exit. Continuing."
        ));
    }
}

/// How long an idle wineserver lingers before it exits, with some margin.
const LINGER: Duration = Duration::from_secs(6);

/// Gives a wineserver left over from an earlier run the time to exit and
/// write the registry, which plugins read from disk. One that outlives the
/// wait has programs running, and is left alone.
pub fn settle_registry(ctx: &Ctx) {
    wait(ctx, LINGER);
}

/// `wineserver -w` for at most `limit`, or until the run is stopped. True
/// when the wineserver is gone.
fn wait(ctx: &Ctx, limit: Duration) -> bool {
    let wineserver = ctx.layout.bin.join("wineserver");
    if !wineserver.exists() {
        return true;
    }
    let mut waiter = ctx.cmd(wineserver);
    waiter
        .arg("-w")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let Ok(mut waiter) = Running::spawn(&mut waiter, &ctx.stop) else {
        return true;
    };

    let deadline = Instant::now() + limit;
    while Instant::now() < deadline && !ctx.stopped() {
        if !matches!(waiter.child().try_wait(), Ok(None)) {
            return true;
        }
        thread::sleep(POLL);
    }
    let _ = waiter.child().kill();
    let _ = waiter.child().wait();
    false
}

fn boot(ctx: &Ctx) -> Result<()> {
    // winemenubuilder is off from the start, see launchers::disable_menubuilder.
    let log = prefix_log(ctx)?;
    let status = ctx.status(
        ctx.wine()
            .env("WINEDLLOVERRIDES", "mscoree,mshtml=;winemenubuilder.exe=d")
            .args(["wineboot.exe", "--init"])
            .stdout(log.try_clone()?)
            .stderr(log),
    )?;
    if !status.success() {
        bail!(tr!(
            "Cannot create the Wine prefix. See {log}.",
            log = ctx.layout.prefix_log().display()
        ));
    }
    wait_for_wineserver(ctx);
    Ok(ctx.check()?)
}

fn create(ctx: &Ctx) -> Result<()> {
    let pfx = &ctx.layout.pfx;
    ctx.info(tr!(
        "Creating the Wine prefix at {prefix}...",
        prefix = pfx.display()
    ));
    let new = !pfx.exists();
    fs::create_dir_all(pfx)?;

    let booted = boot(ctx);
    // Wine would finish a half-made prefix on its next start, with none of
    // the settings a new one gets here, so a stopped run takes it away.
    if ctx.stopped() && new {
        ctx.end_wine();
        fs::remove_dir_all(pfx).with_context(|| format!("removing {}", pfx.display()))?;
    }
    booted?;

    ctx.success(tr!(
        "Created the Wine prefix at {prefix}.",
        prefix = pfx.display()
    ));
    Ok(())
}

fn set_registry_entries(ctx: &Ctx) -> Result<()> {
    ctx.info(tr!("Updating the registry..."));

    for (key, name, kind, data) in REGISTRY {
        let log = prefix_log(ctx)?;
        let status = ctx.status(
            ctx.wine()
                .args(["reg", "add", key, "/v", name, "/t", kind, "/d", data, "/f"])
                .stdout(log.try_clone()?)
                .stderr(log),
        )?;
        if !status.success() {
            bail!(tr!(
                "Cannot set registry value {key}\\{name}. See {log}.",
                key,
                name,
                log = ctx.layout.prefix_log().display()
            ));
        }
    }

    launchers::disable_menubuilder(ctx)?;

    // Flush the registry to disk before winetricks reads the prefix.
    wait_for_wineserver(ctx);
    ctx.check()?;

    ctx.info(tr!("Updated the registry."));
    Ok(())
}

pub fn check(ctx: &Ctx) -> Result<()> {
    if !ctx.layout.pfx.join("drive_c").is_dir() {
        create(ctx)?;
    }
    set_registry_entries(ctx)?;
    winetricks::require_corefonts(ctx)
}

/// A wineserver changes into a directory named after its prefix, which is
/// how one for this prefix is told from any other.
pub fn server_running(pfx: &Path) -> bool {
    let Ok(meta) = fs::metadata(pfx) else {
        return false;
    };
    // SAFETY: getuid cannot fail.
    let uid = unsafe { libc::getuid() };
    let dir = PathBuf::from(format!(
        "/tmp/.wine-{uid}/server-{:x}-{:x}",
        meta.dev(),
        meta.ino()
    ));

    fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|proc| {
            fs::read_to_string(proc.join("comm")).is_ok_and(|comm| comm.trim() == "wineserver")
        })
        .any(|proc| fs::read_link(proc.join("cwd")).is_ok_and(|cwd| cwd == dir))
}
