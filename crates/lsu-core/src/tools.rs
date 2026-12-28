//! Checks on the programs the rest of a run depends on.

use std::process::Stdio;

use anyhow::{bail, Result};

use crate::context::Ctx;
use crate::layout::which_in;

/// Oldest winetricks verified against the sangria Wine builds.
const MIN_WINETRICKS_VERSION: u32 = 20260125;

fn first_number(text: &str) -> Option<u32> {
    let start = text.find(|c: char| c.is_ascii_digit())?;
    let digits: String = text[start..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// Releases are tagged YYYYMMDD, and git builds append "-next".
fn winetricks_version(output: &str) -> Option<u32> {
    let digits: String = output.chars().take_while(char::is_ascii_digit).collect();
    (digits.len() >= 8).then(|| digits[..8].parse().ok())?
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

    let Some(winetricks) = which_in("winetricks", &ctx.path_env()) else {
        bail!("Winetricks is not installed, please install it with your package manager and run this again to proceed.");
    };

    let found = winetricks_version(&output(&mut ctx.cmd(&winetricks)));
    if !found.is_some_and(|v| v >= MIN_WINETRICKS_VERSION) {
        bail!(
            "Winetricks {MIN_WINETRICKS_VERSION} or newer is required (found: {} at {}). Update it with your package manager or run 'winetricks --self-update', then run this again to proceed.",
            found.map_or("unknown".to_owned(), |v| v.to_string()),
            winetricks.display()
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_versions() {
        assert_eq!(first_number("wine-11.18 (Staging)"), Some(11));
        assert_eq!(first_number("sangria"), None);
        assert_eq!(
            winetricks_version("20260125-next - sha256sum: abc"),
            Some(20260125)
        );
        assert_eq!(winetricks_version("unknown"), None);
    }
}
