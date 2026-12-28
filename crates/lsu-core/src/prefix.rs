//! The Wine prefix shared by every program this installs.

use std::fs::{self, File, OpenOptions};
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, Context as _, Result};

use crate::context::Ctx;
use crate::{launchers, winetricks};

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

/// Waits for the wineserver, which writes the registry to disk on exit.
fn wait_for_wineserver(ctx: &Ctx) -> Result<()> {
    ctx.wineserver().arg("-w").status()?;
    Ok(())
}

/// How long an idle wineserver lingers before it exits, with some margin.
const LINGER: Duration = Duration::from_secs(6);

/// Gives a wineserver left over from an earlier run the time to exit and
/// write the registry, which plugins read from disk. One that outlives the
/// wait has programs running, and is left alone.
pub fn settle_registry(ctx: &Ctx) {
    let wineserver = ctx.layout.bin.join("wineserver");
    if !wineserver.exists() {
        return;
    }
    let Ok(mut waiter) = ctx
        .cmd(wineserver)
        .arg("-w")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return;
    };

    let deadline = Instant::now() + LINGER;
    while Instant::now() < deadline {
        if !matches!(waiter.try_wait(), Ok(None)) {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
    let _ = waiter.kill();
    let _ = waiter.wait();
}

fn create(ctx: &Ctx) -> Result<()> {
    let pfx = &ctx.layout.pfx;
    ctx.info(format!("Setting up prefix at {}...", pfx.display()));
    fs::create_dir_all(pfx)?;

    // winemenubuilder is off from the start, see launchers::disable_menubuilder.
    let log = prefix_log(ctx)?;
    let status = ctx
        .wine()
        .env("WINEDLLOVERRIDES", "mscoree,mshtml=;winemenubuilder.exe=d")
        .args(["wineboot.exe", "--init"])
        .stdout(log.try_clone()?)
        .stderr(log)
        .status()?;
    if !status.success() {
        bail!(
            "Creating the prefix failed, see {}",
            ctx.layout.prefix_log().display()
        );
    }
    wait_for_wineserver(ctx)?;

    ctx.success(format!("Prefix successfully created at {}", pfx.display()));
    Ok(())
}

fn set_registry_entries(ctx: &Ctx) -> Result<()> {
    ctx.info("Updating registry");

    for (key, name, kind, data) in REGISTRY {
        let log = prefix_log(ctx)?;
        let status = ctx
            .wine()
            .args(["reg", "add", key, "/v", name, "/t", kind, "/d", data, "/f"])
            .stdout(log.try_clone()?)
            .stderr(log)
            .status()?;
        if !status.success() {
            bail!(
                "Setting {key}\\{name} failed, see {}",
                ctx.layout.prefix_log().display()
            );
        }
    }

    launchers::disable_menubuilder(ctx)?;

    // Flush the registry to disk before winetricks reads the prefix.
    wait_for_wineserver(ctx)?;

    ctx.info("Registry entries updated successfully");
    Ok(())
}

pub fn check(ctx: &Ctx) -> Result<()> {
    if !ctx.layout.pfx.join("drive_c").is_dir() {
        create(ctx)?;
    }
    set_registry_entries(ctx)?;
    winetricks::require_corefonts(ctx)
}
