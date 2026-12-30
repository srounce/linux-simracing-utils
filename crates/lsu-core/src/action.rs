//! `lsu do` and `lsu plugin`: work on the plugins of an existing install.

use std::path::PathBuf;

use anyhow::Result;

use crate::frontend::Frontend;
use crate::plugins::{Plugins, Refresh, Source};
use crate::{session, winetricks};

#[derive(Debug, Default)]
pub struct Options {
    pub target_dir: Option<PathBuf>,
    /// A local file to read the plugin list from, for working on it.
    pub plugin_index: Option<PathBuf>,
    pub unattended: bool,
    pub debug: bool,
}

#[derive(Debug)]
pub enum Command {
    /// One action of one plugin, or its list of actions when none is named.
    Do {
        plugin: String,
        action: Option<String>,
        args: Vec<String>,
    },
    List,
    /// A short id from the plugin list, or a source.
    Add {
        plugin: String,
        link: bool,
        yes: bool,
    },
    /// Every installed plugin when none is named.
    Update {
        plugins: Vec<String>,
    },
    Remove {
        plugin: String,
        /// Delete the plugin even when its remove step fails.
        force: bool,
        /// Remove the plugins that need it too, without being asked.
        yes: bool,
    },
}

/// `Ok(false)` means the command ran and something in it failed.
pub fn run(opts: Options, command: Command, ui: &dyn Frontend) -> Result<bool> {
    ui.stop().outcome(steps(opts, command, ui))
}

fn steps(opts: Options, command: Command, ui: &dyn Frontend) -> Result<bool> {
    let layout = session::installed(opts.target_dir.as_deref())?;
    let session = session::open(layout, ui, opts.unattended, opts.debug)?;
    let ctx = &session.ctx;

    // These run plugin steps, which call winetricks.
    if matches!(
        command,
        Command::Do { .. } | Command::Add { .. } | Command::Update { .. }
    ) {
        winetricks::bundled(&ctx.layout)?;
    }

    let refresh = match command {
        Command::Add { .. } | Command::Update { .. } => Refresh::Always,
        Command::List => Refresh::IfMissing,
        Command::Do { .. } | Command::Remove { .. } => Refresh::Never,
    };
    let mut plugins = Plugins::open(ctx, Source::new(opts.plugin_index), refresh)?;

    match command {
        Command::Do {
            plugin,
            action,
            args,
        } => plugins.act(&plugin, action.as_deref(), &args),
        Command::List => plugins.list().map(|()| true),
        Command::Add { plugin, link, yes } => plugins.add(&plugin, link, yes),
        Command::Update { plugins: names } => plugins.update(&names),
        Command::Remove { plugin, force, yes } => plugins.remove(&plugin, force, yes),
    }
}
