//! `lsu self-update`: replaces the running executable with the newest release.

use std::cmp::Ordering;
use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use anyhow::{bail, Context as _, Result};

use crate::frontend::{Frontend, Level};
use crate::{net, version};

/// The release asset for the one platform the bundled Wine supports.
pub const ASSET: &str = "lsu-x86_64-linux";
const SUMS: &str = "SHA256SUMS";
const DEFAULT_REPO: &str = "srounce/linux-simracing-utils";

fn repo() -> String {
    std::env::var("LSU_REPO")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| DEFAULT_REPO.to_owned())
}

/// Whether the release tagged `latest` is newer than version `current`.
/// A tag that cannot be compared is not offered.
fn is_newer(latest: &str, current: &str) -> bool {
    version::compare(latest, current) == Some(Ordering::Greater)
}

fn writable(dir: &Path) -> bool {
    let Ok(path) = CString::new(dir.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `path` is a valid C string.
    unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
}

/// Why `exe` cannot be replaced, if it cannot.
fn refusal(exe: &Path) -> Option<String> {
    if exe.starts_with("/nix/store") {
        return Some(format!(
            "{} is in the nix store. Update lsu the way it was installed.",
            exe.display()
        ));
    }
    let dir = exe.parent()?;
    (!writable(dir)).then(|| {
        format!(
            "{} is not writable. Update lsu the way it was installed.",
            dir.display()
        )
    })
}

/// Puts the verified download `new` in place of `exe` in one rename, so a
/// running lsu and anything starting one sees the old or the new file whole.
fn replace(new: &Path, sums: &str, exe: &Path) -> Result<()> {
    net::verify_checksum(new, sums)?;
    fs::set_permissions(new, fs::Permissions::from_mode(0o755))?;
    fs::rename(new, exe).with_context(|| format!("replacing {}", exe.display()))
}

/// `Ok(false)` only with `check`, when a newer release exists.
pub fn run(ui: &dyn Frontend, check: bool) -> Result<bool> {
    let repo = repo();
    let current = env!("CARGO_PKG_VERSION");
    let Some(latest) = net::github_latest_tag(&repo) else {
        bail!("Unable to find the newest release of {repo}.");
    };

    if !is_newer(&latest, current) {
        ui.message(Level::Success, &format!("lsu {current} is up to date."));
        return Ok(true);
    }
    if check {
        ui.message(
            Level::Info,
            &format!("lsu {latest} is available, {current} is installed."),
        );
        return Ok(false);
    }

    let exe = std::env::current_exe()?.canonicalize()?;
    if let Some(reason) = refusal(&exe) {
        bail!(reason);
    }
    let dir = exe.parent().context("the executable has no folder")?;

    ui.message(Level::Info, &format!("Updating lsu to {latest}..."));
    let base = format!("https://github.com/{repo}/releases/download/{latest}");
    // Next to the executable, so the rename cannot cross filesystems.
    let staging = tempfile::Builder::new()
        .prefix(".lsu-update.")
        .tempdir_in(dir)?;
    let new = staging.path().join(ASSET);
    net::download(&format!("{base}/{ASSET}"), &new)?;
    let sums = net::get_string(&format!("{base}/{SUMS}"))
        .with_context(|| format!("downloading {base}/{SUMS}"))?;
    replace(&new, &sums, &exe)?;

    ui.message(Level::Success, &format!("lsu is now {latest}."));
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_only_newer_releases() {
        assert!(is_newer("v0.2.0", "0.1.0"));
        assert!(is_newer("v0.1.10", "0.1.9"));
        assert!(is_newer("v0.2.0", "0.2.0-pre1"));
        assert!(!is_newer("v0.1.0", "0.1.0"));
        assert!(!is_newer("v0.1.0", "0.2.0"));
        assert!(!is_newer("v0.2.0-pre1", "0.2.0"));
        assert!(!is_newer("nightly", "0.1.0"));
    }

    #[test]
    fn replaces_only_with_a_download_that_matches_its_checksum() {
        let dir = tempfile::tempdir().unwrap();
        let (new, exe) = (dir.path().join(ASSET), dir.path().join("lsu"));
        fs::write(&exe, "old").unwrap();
        fs::write(&new, "new").unwrap();

        let wrong = format!("{}  {ASSET}\n", "0".repeat(64));
        assert!(replace(&new, &wrong, &exe).is_err());
        assert!(replace(&new, "", &exe).is_err());
        assert_eq!(fs::read_to_string(&exe).unwrap(), "old");

        let sums = format!("{}  {ASSET}\n", net::sha256_hex(&new).unwrap());
        replace(&new, &sums, &exe).unwrap();
        assert_eq!(fs::read_to_string(&exe).unwrap(), "new");
        assert_eq!(exe.metadata().unwrap().permissions().mode() & 0o777, 0o755);
        assert!(!new.exists());
    }

    #[test]
    fn refuses_executables_it_cannot_replace() {
        assert!(refusal(Path::new("/nix/store/abc-lsu/bin/lsu")).is_some());
        assert!(refusal(Path::new("/proc/lsu")).is_some());
        let dir = tempfile::tempdir().unwrap();
        assert!(refusal(&dir.path().join("lsu")).is_none());
    }
}
