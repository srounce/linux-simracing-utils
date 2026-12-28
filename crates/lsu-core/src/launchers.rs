//! Desktop launchers for the programs in the prefix.
//!
//! Wine's launcher writer, winemenubuilder, puts a bare `wine` in every
//! launcher, which is whatever is first on PATH. It is switched off for the
//! prefix, and launchers are written and patched by `lsu_update_launchers` in
//! lib/lsu-common.sh, which modules and bin/lsu-update-launchers share.

use std::fs::File;

use anyhow::{bail, Result};

use crate::context::Ctx;

const STAMP_NAME: &str = ".lsu-launchers";

/// The stamp records when winemenubuilder was switched off: shortcuts saved
/// after it are the ones that still need a launcher.
pub fn disable_menubuilder(ctx: &Ctx) -> Result<()> {
    ctx.run(ctx.wine().args([
        "reg",
        "add",
        r"HKCU\Software\Wine\DllOverrides",
        "/v",
        "winemenubuilder.exe",
        "/t",
        "REG_SZ",
        "/d",
        "",
        "/f",
    ]));

    let stamp = ctx.layout.pfx.join(STAMP_NAME);
    if !stamp.exists() {
        File::create(stamp)?;
    }
    Ok(())
}

/// Writes launchers for new shortcuts and points every one for this prefix at
/// the bundled Wine through the launch wrapper.
pub fn update(ctx: &Ctx) -> Result<()> {
    ctx.info("Patching desktop launchers...");

    let status = ctx
        .cmd("bash")
        .args(["-c", r#"source "$LSU_LIB" && lsu_update_launchers"#])
        .env("LSU_LIB", ctx.layout.common_lib())
        .env("LSU_TARGET_DIR", &ctx.layout.target)
        .env("LSU_BINDIR", &ctx.layout.bin)
        .env("LSU_VARDIR", &ctx.layout.var)
        .env("LSU_LOGDIR", &ctx.layout.log)
        .status()?;
    if !status.success() {
        bail!("Patching the desktop launchers failed.");
    }

    ctx.info("Desktop launchers successfully patched.");
    Ok(())
}
