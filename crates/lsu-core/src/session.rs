//! Commands that work on an install that already exists.

use std::path::Path;

use anyhow::{bail, Result};
use tempfile::TempDir;

use crate::context::Ctx;
use crate::frontend::Frontend;
use crate::layout::{self, Layout};
use crate::tr;

pub struct Session<'a> {
    pub ctx: Ctx<'a>,
    /// Holds `ctx.tmp` for as long as the session lives.
    _tmp: TempDir,
}

/// The install a command works on, which must have been set up already.
pub fn installed(target_dir: Option<&Path>) -> Result<Layout> {
    let (layout, _) = layout::resolve(target_dir)?;
    if !layout.is_install() {
        bail!(tr!(
            "No install found at {dir}. Run `lsu install` first, or pass --target-dir.",
            dir = layout.target.display()
        ));
    }
    Ok(layout)
}

/// An install's paths under the names plugins know them by, as `lsu helper
/// env` prints them.
pub fn env(layout: &Layout) -> Vec<(&'static str, String)> {
    let path = |p: &Path| p.display().to_string();
    vec![
        ("LSU_TARGET_DIR", path(&layout.target)),
        ("LSU_BINDIR", path(&layout.bin)),
        ("LSU_VARDIR", path(&layout.var)),
        ("LSU_LOGDIR", path(&layout.log)),
        ("WINEPREFIX", path(&layout.pfx)),
        ("LSU_LAUNCH", crate::launchers::launch_command(layout)),
    ]
}

pub fn open<'a>(
    layout: Layout,
    ui: &'a dyn Frontend,
    unattended: bool,
    debug: bool,
) -> Result<Session<'a>> {
    std::fs::create_dir_all(&layout.log)?;
    let tmp = tempfile::tempdir()?;
    let ctx = Ctx::new(layout, ui, unattended, debug, tmp.path().to_owned());
    Ok(Session { ctx, _tmp: tmp })
}
