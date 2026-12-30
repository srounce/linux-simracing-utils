//! The bundled winetricks: one pinned release of the upstream script, kept in
//! the install's bin/ so nothing depends on a copy from the system.

use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context as _, Result};

use crate::context::Ctx;
use crate::layout::Layout;
use crate::net;

/// The upstream release tag lsu ships, and the sha256 of its src/winetricks.
pub const VERSION: &str = "20260125";
const SHA256: &str = "431f82fc74000e6c864409f1d8fb495d696c03928808e3e8acffc45179312a7b";

fn url() -> String {
    format!("https://raw.githubusercontent.com/Winetricks/winetricks/{VERSION}/src/winetricks")
}

fn path(layout: &Layout) -> PathBuf {
    layout.bin.join("winetricks")
}

fn matches(file: &Path, sha256: &str) -> bool {
    net::sha256_hex(file).is_ok_and(|actual| actual.eq_ignore_ascii_case(sha256))
}

/// The bundled winetricks, which installs made before lsu shipped one lack.
pub fn bundled(layout: &Layout) -> Result<PathBuf> {
    let path = path(layout);
    if !path.is_file() {
        bail!(
            "The bundled winetricks is missing from {}. Run `lsu install` to add it.",
            layout.bin.display()
        );
    }
    Ok(path)
}

/// The pinned version when the copy in the install is that release.
pub fn installed_version(ctx: &Ctx) -> Option<String> {
    matches(&path(&ctx.layout), SHA256).then(|| VERSION.to_owned())
}

/// Puts what `fetch` downloads at `dest` unless `dest` already has the wanted
/// checksum. True when it was written. A download that does not match is refused.
fn ensure(dest: &Path, sha256: &str, fetch: impl FnOnce(&Path) -> Result<()>) -> Result<bool> {
    if matches(dest, sha256) {
        return Ok(false);
    }
    let dir = dest.parent().context("winetricks has no parent folder")?;
    // Staged next to dest so the rename cannot cross filesystems.
    let staged = tempfile::NamedTempFile::new_in(dir)?;
    fetch(staged.path())?;

    let actual = net::sha256_hex(staged.path())?;
    if !actual.eq_ignore_ascii_case(sha256) {
        bail!("checksum mismatch: expected {sha256}, got {actual}");
    }
    fs::set_permissions(staged.path(), fs::Permissions::from_mode(0o755))?;
    staged.persist(dest).map_err(|err| err.error)?;
    Ok(true)
}

/// Installs the pinned winetricks, or replaces a copy that is not it.
pub fn install(ctx: &Ctx) -> Result<()> {
    ctx.info("Checking for existing Winetricks installation...");
    let dest = path(&ctx.layout);
    let updating = dest.is_file();

    let url = url();
    let written = ensure(&dest, SHA256, |staged| net::download(&url, staged))
        .with_context(|| format!("Failed to install Winetricks {VERSION} from {url}"))?;

    ctx.success(match (written, updating) {
        (false, _) => format!("Winetricks {VERSION} is already installed."),
        (true, true) => format!("Winetricks {VERSION} successfully updated."),
        (true, false) => format!("Winetricks {VERSION} successfully installed."),
    });
    Ok(())
}

/// Points winetricks at `wine` as both WINE and WINE64: it otherwise reads the
/// ELF class of `wine`, gets nothing from a wrapper script, and falls back to
/// a system wine64.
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
        ctx.success(format!("Found existing {label} install."));
        return Ok(());
    }

    let winetricks = bundled(&ctx.layout)?;
    let wine = silent_wine(ctx)?;
    let logfile = ctx.layout.log.join(format!("{verb}_install.log"));

    // A verb in winetricks.log counts as installed and is skipped, but getting
    // here means it is not, so a repair is forced.
    let logged = fs::read_to_string(ctx.layout.pfx.join("winetricks.log"))
        .is_ok_and(|log| log.lines().any(|line| line == verb));

    ctx.info(format!("Installing {label}..."));

    let log = File::create(&logfile)?;
    let mut cmd = ctx.cmd(winetricks);
    pin_wine(&mut cmd, &wine);
    cmd.arg("-q");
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

#[cfg(test)]
mod tests {
    use super::*;

    const HELLO: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

    fn write(text: &'static str) -> impl FnOnce(&Path) -> Result<()> {
        move |staged| Ok(fs::write(staged, text)?)
    }

    #[test]
    fn installs_and_replaces_a_stale_copy() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("winetricks");

        assert!(ensure(&dest, HELLO, write("hello")).unwrap());
        let mode = fs::metadata(&dest).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);

        fs::write(&dest, "older release").unwrap();
        assert!(ensure(&dest, HELLO, write("hello")).unwrap());
        assert_eq!(fs::read_to_string(&dest).unwrap(), "hello");
    }

    #[test]
    fn leaves_a_current_copy_alone() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("winetricks");
        fs::write(&dest, "hello").unwrap();

        let written = ensure(&dest, HELLO, |_| panic!("downloaded again")).unwrap();
        assert!(!written);
    }

    #[test]
    fn refuses_a_checksum_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("winetricks");

        let err = ensure(&dest, HELLO, write("tampered")).unwrap_err();
        assert!(err.to_string().contains("checksum mismatch"));
        assert!(!dest.exists());

        fs::write(&dest, "older release").unwrap();
        assert!(ensure(&dest, HELLO, write("tampered")).is_err());
        assert_eq!(fs::read_to_string(&dest).unwrap(), "older release");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn missing_copy_points_at_lsu_install() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::portable(dir.path().to_owned());
        let err = bundled(&layout).unwrap_err().to_string();
        assert!(err.contains("lsu install"), "{err}");
    }
}
