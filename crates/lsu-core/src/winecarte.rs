//! Winecarte, the telemetry bridge between game prefixes and this one.

use std::fs;

use anyhow::{Context as _, Result};

use crate::context::Ctx;
use crate::net::{self, Compression};
use crate::stop::Stop;
use crate::wine::marked_version;

const REPO: &str = "srounce/winecarte";

pub fn installed_version(ctx: &Ctx) -> Option<String> {
    let bin = &ctx.layout.bin;
    marked_version(&bin.join("winecarte-run"), &bin.join(".winecarte-version"))
}

/// Stable releases only by default. LSU_WINECARTE_VERSION pins an exact tag
/// and LSU_WINECARTE_PRERELEASE=1 takes the newest release of any kind.
fn target_version(stop: &Stop) -> Option<String> {
    let env = |key: &str| std::env::var(key).ok().filter(|v| !v.is_empty());

    if let Some(pin) = env("LSU_WINECARTE_VERSION") {
        Some(pin)
    } else if env("LSU_WINECARTE_PRERELEASE").as_deref() == Some("1") {
        net::github_newest_tag(REPO, stop)
    } else {
        net::github_latest_tag(REPO, stop)
    }
}

pub fn check(ctx: &Ctx) -> Result<()> {
    ctx.info("Checking for Winecarte...");

    let installed = installed_version(ctx);
    let target = target_version(&ctx.stop);
    ctx.check()?;

    match (&installed, &target) {
        (Some(installed), Some(target)) if installed == target => {
            ctx.success(format!("Winecarte {installed} is up to date."));
            return Ok(());
        }
        (Some(installed), None) => {
            ctx.warn(format!(
                "Could not find the latest Winecarte release. Winecarte {installed} was not updated."
            ));
            return Ok(());
        }
        _ => {}
    }

    let updating = installed.is_some();
    ctx.info(if updating {
        "Updating Winecarte..."
    } else {
        "Installing Winecarte..."
    });

    let Some(target) = target else {
        ctx.warn("Could not find a Winecarte release to install, skipping.");
        return Ok(());
    };
    let Some(asset_url) = net::github_release_asset_url(REPO, &target, &ctx.stop) else {
        ctx.check()?;
        ctx.warn(format!(
            "No release asset found for Winecarte {target}, skipping."
        ));
        return Ok(());
    };

    let workdir = tempfile::tempdir_in(&ctx.tmp)?;
    let archive = workdir.path().join("winecarte.tar.gz");
    net::download(&asset_url, &archive, &ctx.stop)
        .with_context(|| format!("downloading Winecarte {target}"))?;
    net::extract_stripped(&archive, Compression::Gzip, &ctx.layout.bin, &ctx.stop)?;

    fs::write(
        ctx.layout.bin.join(".winecarte-version"),
        format!("{target}\n"),
    )?;

    ctx.success(if updating {
        format!("Updated Winecarte to {target}.")
    } else {
        format!("Installed Winecarte {target}.")
    });
    Ok(())
}
