//! `lsu do`: one action of one plugin, against an existing install.

use std::path::PathBuf;

use anyhow::Result;

use crate::frontend::Frontend;
use crate::plugins::{Plugins, Source};
use crate::session;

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
    let layout = session::installed(opts.target_dir.as_deref())?;
    let session = session::open(layout, ui, opts.unattended, opts.debug)?;
    let ctx = &session.ctx;

    let mut plugins = Plugins::new(ctx, Source::File(ctx.layout.plugins.join("index")));
    plugins.read_list();
    plugins.act(&opts.plugin, opts.action.as_deref(), &opts.args)
}
