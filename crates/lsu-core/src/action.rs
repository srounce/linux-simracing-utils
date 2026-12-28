//! `lsu do`: one action of one plugin, against an existing install.

use std::path::PathBuf;

use anyhow::{bail, Result};

use crate::context::{winedebug, Ctx};
use crate::frontend::Frontend;
use crate::install::{default_target, source_clone};
use crate::layout::{normalise_target, Layout};
use crate::plugins::{Plugins, Source};

#[derive(Debug, Default)]
pub struct Options {
    pub target_dir: Option<PathBuf>,
    pub plugin: String,
    /// Lists the plugin's actions when not given.
    pub action: Option<String>,
    pub args: Vec<String>,
    pub unattended: bool,
    pub debug: bool,
}

/// `Ok(false)` means the action ran and failed.
pub fn run(opts: Options, ui: &dyn Frontend) -> Result<bool> {
    let clone = source_clone();
    let target = opts
        .target_dir
        .clone()
        .unwrap_or_else(|| default_target(clone.as_ref()));
    let layout = Layout::new(normalise_target(&target)?);
    if !layout.plugins.is_dir() || !layout.log.is_dir() {
        bail!(
            "No install found at {}. Run `lsu install` first, or pass --target-dir.",
            layout.target.display()
        );
    }

    let tmp = tempfile::tempdir()?;
    let ctx = Ctx {
        ui,
        unattended: opts.unattended,
        debug: opts.debug,
        winedebug: winedebug(opts.debug),
        tmp: tmp.path().to_owned(),
        layout,
    };

    let mut plugins = Plugins::new(&ctx, Source::Clone(ctx.layout.target.clone()));
    plugins.read_list();
    plugins.act(&opts.plugin, opts.action.as_deref(), &opts.args)
}
