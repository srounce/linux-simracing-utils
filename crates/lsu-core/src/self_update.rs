//! `lsu self-update`: replaces the running executable, and the release's
//! other programs that sit next to it, with the newest release.

use std::cmp::Ordering;
use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context as _, Result};

use crate::frontend::{Frontend, Level};
use crate::stop::Stop;
use crate::{net, tr, version};

/// The release asset for the one platform the bundled Wine supports.
pub const ASSET: &str = "lsu-x86_64-linux";
/// Releases from before lsu-gui was published do not have this one.
const GUI_ASSET: &str = "lsu-gui-x86_64-linux";
/// Each program a release ships, with its asset.
const PROGRAMS: [(&str, &str); 3] = [
    ("lsu", ASSET),
    ("lsu-tui", "lsu-tui-x86_64-linux"),
    ("lsu-gui", GUI_ASSET),
];
const SUMS: &str = "SHA256SUMS";
pub(crate) const DEFAULT_REPO: &str = "srounce/linux-simracing-utils";

fn repo() -> String {
    std::env::var("LSU_REPO")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| DEFAULT_REPO.to_owned())
}

/// Whether `tag` names an lsu release, `v` and a version. The repository's
/// other releases, such as the bundled tools, are not lsu.
fn is_lsu_release(tag: &str) -> bool {
    tag.strip_prefix('v').is_some_and(|version| {
        version.starts_with(|c: char| c.is_ascii_digit())
            && version::compare(version, version).is_some()
    })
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
        return Some(tr!(
            "Cannot update lsu: {exe} is in the nix store. Update lsu the way it was installed.",
            exe = exe.display()
        ));
    }
    let dir = exe.parent()?;
    (!writable(dir)).then(|| {
        tr!(
            "Cannot update lsu: {dir} is not writable. Update lsu the way it was installed.",
            dir = dir.display()
        )
    })
}

/// Puts the verified download `new` in place of `exe` in one rename, so a
/// running lsu and anything starting one sees the old or the new file whole.
fn replace(new: &Path, sums: &str, exe: &Path) -> Result<()> {
    net::verify_checksum(new, sums, &Stop::never())?;
    fs::set_permissions(new, fs::Permissions::from_mode(0o755))?;
    fs::rename(new, exe).with_context(|| format!("replacing {}", exe.display()))
}

/// The release's programs that sit in `dir`, each with its asset. Whichever
/// one runs the update, they all stay the same version.
fn programs_in(dir: &Path) -> Vec<(PathBuf, &'static str)> {
    PROGRAMS
        .iter()
        .map(|(name, asset)| (dir.join(name), *asset))
        .filter(|(installed, _)| installed.is_file())
        .collect()
}

/// Whether the release whose checksums are `sums` ships `asset`. Only
/// lsu-gui may be absent. The others then fail their checksum.
fn in_release(asset: &str, sums: &str) -> bool {
    asset != GUI_ASSET || net::checksum_for(sums, asset).is_some()
}

/// `Ok(false)` only with `check`, when a newer release exists.
pub fn run(ui: &dyn Frontend, check: bool) -> Result<bool> {
    let stop = ui.stop();
    stop.outcome(update(ui, check, &stop))
}

fn update(ui: &dyn Frontend, check: bool, stop: &Stop) -> Result<bool> {
    let repo = repo();
    let current = env!("CARGO_PKG_VERSION");
    let latest = net::github_latest_tag(&repo, stop).filter(|tag| is_lsu_release(tag));
    let Some(latest) = latest else {
        bail!(tr!("Cannot find the latest release of {repo}.", repo));
    };

    if !is_newer(&latest, current) {
        ui.message(
            Level::Success,
            &tr!("lsu {current} is up to date.", current),
        );
        return Ok(true);
    }
    if check {
        ui.message(
            Level::Info,
            &tr!(
                "lsu {current} installed, {latest} available.",
                current,
                latest
            ),
        );
        return Ok(false);
    }

    let exe = std::env::current_exe()?.canonicalize()?;
    if let Some(reason) = refusal(&exe) {
        bail!(reason);
    }
    let dir = exe
        .parent()
        .context("the executable has no parent directory")?;

    ui.message(Level::Info, &tr!("Updating lsu to {latest}...", latest));
    let base = format!("https://github.com/{repo}/releases/download/{latest}");
    // Next to the executable, so the rename cannot cross filesystems.
    let staging = tempfile::Builder::new()
        .prefix(".lsu-update.")
        .tempdir_in(dir)?;
    let sums = net::get_string(&format!("{base}/{SUMS}"), stop)
        .with_context(|| format!("downloading {base}/{SUMS}"))?;

    // All are fetched before any is replaced.
    let mut fetched = Vec::new();
    for (installed, asset) in programs_in(dir) {
        if !in_release(asset, &sums) {
            ui.message(
                Level::Warn,
                &tr!(
                    "lsu-gui was not updated: release {latest} does not include it.",
                    latest
                ),
            );
            continue;
        }
        let new = staging.path().join(asset);
        net::download(&format!("{base}/{asset}"), &new, stop)?;
        net::verify_checksum(&new, &sums, stop)?;
        fetched.push((new, installed));
    }
    if fetched.is_empty() {
        bail!(tr!(
            "No lsu executable found in {dir}.",
            dir = dir.display()
        ));
    }
    // Past this check all are replaced, so they stay the same version.
    stop.check()?;
    for (new, installed) in &fetched {
        replace(new, &sums, installed)?;
    }

    ui.message(Level::Success, &tr!("Updated lsu to {latest}.", latest));
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_v_tags_are_lsu_releases() {
        assert!(is_lsu_release("v0.2.0"));
        assert!(is_lsu_release("v0.2.0-pre1"));
        assert!(!is_lsu_release("tools-cabextract-1.11"));
        assert!(!is_lsu_release("0.2.0"));
        assert!(!is_lsu_release("vendored-1.0"));
        assert!(!is_lsu_release("v"));
    }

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
    fn updates_the_programs_that_are_installed_together() {
        let dir = tempfile::tempdir().unwrap();
        assert!(programs_in(dir.path()).is_empty());

        fs::write(dir.path().join("lsu"), "").unwrap();
        assert_eq!(programs_in(dir.path()), [(dir.path().join("lsu"), ASSET)]);

        fs::write(dir.path().join("lsu-tui"), "").unwrap();
        let assets: Vec<_> = programs_in(dir.path()).into_iter().map(|p| p.1).collect();
        assert_eq!(assets, [ASSET, "lsu-tui-x86_64-linux"]);

        fs::write(dir.path().join("lsu-gui"), "").unwrap();
        let assets: Vec<_> = programs_in(dir.path()).into_iter().map(|p| p.1).collect();
        assert_eq!(assets, [ASSET, "lsu-tui-x86_64-linux", GUI_ASSET]);
    }

    #[test]
    fn leaves_out_the_programs_that_are_not_installed() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("lsu"), "").unwrap();
        fs::write(dir.path().join("lsu-gui"), "").unwrap();
        let assets: Vec<_> = programs_in(dir.path()).into_iter().map(|p| p.1).collect();
        assert_eq!(assets, [ASSET, GUI_ASSET]);
    }

    #[test]
    fn a_release_without_lsu_gui_still_updates_the_others() {
        let old = "aaa  lsu-x86_64-linux\nbbb  lsu-tui-x86_64-linux\n";
        assert!(in_release(ASSET, old));
        assert!(in_release("lsu-tui-x86_64-linux", old));
        assert!(!in_release(GUI_ASSET, old));
        assert!(in_release(GUI_ASSET, &format!("{old}ccc  {GUI_ASSET}\n")));
        // A release missing lsu or lsu-tui is left to fail the checksum.
        assert!(in_release(ASSET, ""));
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
