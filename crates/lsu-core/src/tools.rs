//! Checks on the programs the rest of a run depends on.

use anyhow::{bail, Result};

use crate::context::Ctx;
use crate::layout::which_in;
use crate::tr;

fn first_number(text: &str) -> Option<u32> {
    let start = text.find(|c: char| c.is_ascii_digit())?;
    let digits: String = text[start..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// What the bundled winetricks needs from the system for the verbs lsu and
/// plugins run. Any one program of each list will do.
const DOWNLOADERS: &[&str] = &["aria2c", "wget", "curl"];
const HASHERS: &[&str] = &["sha256sum", "sha256", "shasum"];

/// Which of the two needs nothing on `path` meets: a downloader, a hasher.
fn missing_tools(path: &str) -> (bool, bool) {
    let none_of = |programs: &[&str]| !programs.iter().any(|p| which_in(p, path).is_some());
    (none_of(DOWNLOADERS), none_of(HASHERS))
}

/// The error for what `missing_tools` found, or `None` when all is there.
fn missing_tools_message(missing: (bool, bool)) -> Option<&'static str> {
    match missing {
        (false, false) => None,
        (true, false) => Some(tr!("Winetricks requires programs that were not found: wget or curl. Install them with your package manager, then run `lsu install` again.")),
        (false, true) => Some(tr!("Winetricks requires programs that were not found: sha256sum. Install them with your package manager, then run `lsu install` again.")),
        (true, true) => Some(tr!("Winetricks requires programs that were not found: wget or curl, sha256sum. Install them with your package manager, then run `lsu install` again.")),
    }
}

/// Everything runs on the bundled Wine. A system Wine further down PATH would
/// upgrade the prefix behind its back, so it is not accepted as a stand-in.
pub fn check(ctx: &Ctx) -> Result<()> {
    let wine = ctx.layout.bin.join("wine");
    if which_in("wine", &ctx.path_env()).as_deref() != Some(wine.as_path()) {
        bail!(tr!(
            "The bundled Wine was not found in {dir}. Run `lsu install` to install it.",
            dir = ctx.layout.bin.display()
        ));
    }

    let wine_version = ctx
        .stdout(ctx.wine().arg("--version"))
        .map(|printed| printed.trim().to_owned())
        .unwrap_or_default();
    ctx.check()?;
    if !first_number(&wine_version).is_some_and(|major| major >= 11) {
        if wine_version.is_empty() {
            bail!(tr!(
                "Wine 11 or newer is required (found: unknown). Run `lsu install` to reinstall the bundled Wine."
            ));
        }
        bail!(tr!(
            "Wine 11 or newer is required (found: {wine_version}). Run `lsu install` to reinstall the bundled Wine.",
            wine_version
        ));
    }

    if let Some(message) = missing_tools_message(missing_tools(&ctx.path_env())) {
        bail!(message);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn parses_versions() {
        assert_eq!(first_number("wine-11.18 (Staging)"), Some(11));
        assert_eq!(first_number("sangria"), None);
    }

    #[test]
    fn names_the_programs_winetricks_lacks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        assert_eq!(missing_tools(path), (true, true));
        let message = |missing| missing_tools_message(missing).unwrap();
        let (start, end) = (
            "Winetricks requires programs that were not found: ",
            ". Install them with your package manager, then run `lsu install` again.",
        );
        assert_eq!(
            message((true, true)),
            format!("{start}wget or curl, sha256sum{end}")
        );
        assert_eq!(message((true, false)), format!("{start}wget or curl{end}"));
        assert_eq!(message((false, true)), format!("{start}sha256sum{end}"));

        for tool in ["curl", "sha256sum"] {
            let file = dir.path().join(tool);
            std::fs::write(&file, "").unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(missing_tools(path), (false, false));
        assert_eq!(missing_tools_message((false, false)), None);
    }
}
