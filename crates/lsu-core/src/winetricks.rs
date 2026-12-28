use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};

use crate::context::Ctx;
use crate::layout::which_in;

/// A script that runs the bundled Wine quietly. Winetricks is pointed at it as
/// both WINE and WINE64: it otherwise reads the ELF class of `wine`, gets
/// nothing from a wrapper script, and falls back to a system wine64.
fn silent_wine(ctx: &Ctx) -> Result<PathBuf> {
    let path = ctx.tmp.join("silent-wine");
    if !path.exists() {
        fs::write(
            &path,
            format!(
                "#!/usr/bin/env bash\nexport WINEDEBUG={}\nexec wine \"$@\"\n",
                ctx.winedebug
            ),
        )?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    }
    Ok(path)
}

fn tail(path: &Path, lines: usize) -> String {
    let text = fs::read_to_string(path).unwrap_or_default();
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

/// Runs a winetricks verb unless `marker` already exists.
pub fn require(ctx: &Ctx, verb: &str, marker: Option<&Path>, label: &str) -> Result<()> {
    if marker.is_some_and(Path::exists) {
        ctx.success(format!("Found existing {label} install."));
        return Ok(());
    }

    let Some(winetricks) = which_in("winetricks", &ctx.path_env()) else {
        bail!("Winetricks is not installed.");
    };
    let wine = silent_wine(ctx)?;
    let logfile = ctx.layout.log.join(format!("{verb}_install.log"));

    // A verb in winetricks.log counts as installed and is skipped, but getting
    // here means it is not, so a repair is forced.
    let logged = fs::read_to_string(ctx.layout.pfx.join("winetricks.log"))
        .is_ok_and(|log| log.lines().any(|line| line == verb));

    ctx.info(format!("Installing {label}..."));

    let log = File::create(&logfile)?;
    let mut cmd = ctx.cmd(winetricks);
    cmd.env("WINE", &wine).env("WINE64", &wine).arg("-q");
    if logged {
        cmd.arg("--force");
    }
    let status = cmd
        .arg(verb)
        .stdout(log.try_clone()?)
        .stderr(log)
        .status()?;

    if !status.success() {
        bail!(
            "Installation failed for {label}:\n{}\nFull log: {}",
            tail(&logfile, 50),
            logfile.display()
        );
    }

    ctx.success(format!("Successfully installed {label}"));
    Ok(())
}

pub fn require_corefonts(ctx: &Ctx) -> Result<()> {
    let marker = ctx
        .layout
        .pfx
        .join("drive_c/windows/Fonts/corefonts.installed");
    require(ctx, "corefonts", Some(&marker), "corefonts")
}
