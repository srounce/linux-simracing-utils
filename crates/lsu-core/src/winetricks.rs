//! The bundled winetricks: one pinned release of the upstream script, kept in
//! the install's bin/ so nothing depends on a copy from the system.

use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Result};

use crate::bundled::Tool;
use crate::cabextract;
use crate::context::Ctx;
use crate::layout::Layout;
use crate::tr;

/// The upstream release tag lsu ships, and the sha256 of its src/winetricks.
pub const VERSION: &str = "20260125";
const SHA256: &str = "431f82fc74000e6c864409f1d8fb495d696c03928808e3e8acffc45179312a7b";

fn url() -> String {
    format!("https://raw.githubusercontent.com/Winetricks/winetricks/{VERSION}/src/winetricks")
}

const TOOL: Tool = Tool {
    label: "Winetricks",
    file: "winetricks",
    version: VERSION,
    sha256: SHA256,
};

/// The bundled winetricks, once the cabextract it unpacks with is there too.
pub fn bundled(layout: &Layout) -> Result<PathBuf> {
    let winetricks = TOOL.require(layout)?;
    cabextract::bundled(layout)?;
    Ok(winetricks)
}

/// The pinned version when the copy in the install is that release.
pub fn installed_version(ctx: &Ctx) -> Option<String> {
    TOOL.installed_version(&ctx.layout)
}

/// Installs the pinned winetricks, or replaces a copy that is not it.
pub fn install(ctx: &Ctx) -> Result<()> {
    TOOL.install(ctx, &url())
}

/// Points winetricks at `wine` as both WINE and WINE64: it otherwise reads the
/// ELF class of `wine`, gets nothing from a script such as `silent_wine`, and
/// falls back to a system wine64.
pub fn pin_wine(cmd: &mut Command, wine: &Path) {
    cmd.env("WINE", wine).env("WINE64", wine);
}

/// A script that runs the bundled Wine quietly.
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
        ctx.success(tr!("{label} is already installed.", label));
        return Ok(());
    }

    let winetricks = bundled(&ctx.layout)?;
    let wine = silent_wine(ctx)?;
    let logfile = ctx.layout.log.join(format!("{verb}_install.log"));

    // A verb in winetricks.log counts as installed and is skipped, but getting
    // here means it is not, so a repair is forced.
    let logged = fs::read_to_string(ctx.layout.pfx.join("winetricks.log"))
        .is_ok_and(|log| log.lines().any(|line| line == verb));

    ctx.info(tr!("Installing {label}...", label));

    let log = File::create(&logfile)?;
    let mut cmd = ctx.cmd(winetricks);
    pin_wine(&mut cmd, &wine);
    cmd.arg("-q");
    if logged {
        cmd.arg("--force");
    }
    let status = ctx.status(cmd.arg(verb).stdout(log.try_clone()?).stderr(log))?;

    if !status.success() {
        bail!(tr!(
            "Cannot install {label}:\n{output}\nFull log: {log}",
            label,
            output = tail(&logfile, 50),
            log = logfile.display()
        ));
    }

    ctx.success(tr!("Installed {label}.", label));
    Ok(())
}

pub fn require_corefonts(ctx: &Ctx) -> Result<()> {
    let marker = ctx
        .layout
        .pfx
        .join("drive_c/windows/Fonts/corefonts.installed");
    require(ctx, "corefonts", Some(&marker), "corefonts")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_the_bundled_cabextract_too() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::portable(dir.path().to_owned());
        fs::create_dir_all(&layout.bin).unwrap();
        let err = bundled(&layout).unwrap_err().to_string();
        assert!(err.contains("bundled winetricks was not found"), "{err}");

        fs::write(layout.bin.join("winetricks"), "").unwrap();
        let err = bundled(&layout).unwrap_err().to_string();
        assert!(err.contains("bundled cabextract was not found"), "{err}");
        assert!(err.contains("lsu install"), "{err}");

        fs::write(layout.bin.join("cabextract"), "").unwrap();
        assert_eq!(bundled(&layout).unwrap(), layout.bin.join("winetricks"));
    }
}
