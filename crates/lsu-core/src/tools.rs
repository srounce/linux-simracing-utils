//! Checks on the programs the rest of a run depends on.

use std::process::Stdio;

use anyhow::{bail, Result};

use crate::context::Ctx;
use crate::layout::which_in;

fn first_number(text: &str) -> Option<u32> {
    let start = text.find(|c: char| c.is_ascii_digit())?;
    let digits: String = text[start..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// What the bundled winetricks needs for the verbs lsu and plugins run:
/// the programs that each will do, and the name to give the user.
const WINETRICKS_NEEDS: &[(&[&str], &str)] = &[
    (&["cabextract"], "cabextract"),
    (&["aria2c", "wget", "curl"], "wget or curl"),
    (&["sha256sum", "sha256", "shasum"], "sha256sum"),
];

fn missing_tools(path: &str) -> Vec<&'static str> {
    WINETRICKS_NEEDS
        .iter()
        .filter(|(programs, _)| !programs.iter().any(|p| which_in(p, path).is_some()))
        .map(|(_, label)| *label)
        .collect()
}

/// Everything runs on the bundled Wine. A system Wine further down PATH would
/// upgrade the prefix behind its back, so it is not accepted as a stand-in.
pub fn check(ctx: &Ctx) -> Result<()> {
    let wine = ctx.layout.bin.join("wine");
    if which_in("wine", &ctx.path_env()).as_deref() != Some(wine.as_path()) {
        bail!(
            "The bundled Wine is missing from {}, run this again to install it.",
            ctx.layout.bin.display()
        );
    }

    let output = |cmd: &mut std::process::Command| {
        cmd.arg("--version")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_default()
    };

    let wine_version = output(&mut ctx.wine());
    if !first_number(&wine_version).is_some_and(|major| major >= 11) {
        bail!(
            "Wine 11 or newer is required (found: {}). Run this again to reinstall the bundled Wine.",
            if wine_version.is_empty() { "unknown" } else { &wine_version }
        );
    }

    let missing = missing_tools(&ctx.path_env());
    if !missing.is_empty() {
        bail!(
            "Winetricks needs programs that were not found: {}. Install them with your package manager and run this again to proceed.",
            missing.join(", ")
        );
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
        assert_eq!(
            missing_tools(path),
            ["cabextract", "wget or curl", "sha256sum"]
        );

        for tool in ["cabextract", "curl", "sha256sum"] {
            let file = dir.path().join(tool);
            std::fs::write(&file, "").unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert!(missing_tools(path).is_empty());
    }
}
