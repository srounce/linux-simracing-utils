//! The install and update run, start to finish.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};

use crate::context::{winedebug, Ctx};
use crate::frontend::{Frontend, Level, SummaryRow};
use crate::layout::{self, normalise_target, Choice, Layout};
use crate::plugins::{Plugins, Source};
use crate::wine::Wine;
use crate::{launchers, migrate, prefix, scripts, settings, tools, winecarte};

#[derive(Debug, Default)]
pub struct Options {
    /// Asked for, or defaulted, when not given.
    pub target_dir: Option<PathBuf>,
    /// Plugin ids to install instead of asking, or `none`.
    pub plugins: Option<String>,
    /// A local file to read the plugin list from, for working on it.
    pub plugin_index: Option<PathBuf>,
    pub unattended: bool,
    pub debug: bool,
}

const POSTINSTALL_NOTE: &str = "
---------------------------------------------

Winecarte injection is now automatic!

The winecarte-run tool is now optional, you can remove it from your launch options.

---------------------------------------------

Not receiving telemetry after an update?

Run this again in future to repair all desktop launcher entries in the prefix.
";

fn env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.is_empty())
}

/// Runs the whole install. `Ok(false)` means it finished but a plugin failed.
pub fn run(opts: Options, ui: &dyn Frontend) -> Result<bool> {
    let (mut layout, choice) = layout::resolve(opts.target_dir.as_deref())?;

    if choice == Choice::LegacyPortable {
        if let Some(moved) = migrate::offer(&layout, ui, opts.unattended) {
            layout = moved;
        }
    }

    // Without lsu on PATH there is one folder to pick, as with install.sh.
    if choice == Choice::DefaultPortable && !opts.unattended {
        let default = layout.target.display().to_string();
        if let Some(reply) = ui.input("Install directory", &default) {
            layout = Layout::portable(normalise_target(Path::new(&reply))?);
        }
    } else {
        ui.message(
            Level::Info,
            &format!("Install directory: {}", layout.target.display()),
        );
    }

    if let Some(parent) = layout.conf().parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    for dir in [&layout.bin, &layout.var, &layout.log] {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    fs::write(layout.install_log(), "\n")?;
    fs::write(layout.prefix_log(), "\n")?;

    let tmp = tempfile::tempdir()?;
    let ctx = Ctx {
        ui,
        unattended: opts.unattended,
        debug: opts.debug,
        winedebug: winedebug(opts.debug),
        tmp: tmp.path().to_owned(),
        layout,
    };

    let mut wine = Wine::new(&ctx, settings::load(&ctx.layout.conf(), env)?);
    wine.check_pin()?;
    wine.settings.save_given(&ctx.layout.conf())?;
    wine.choose_channel()?;

    let source = match opts.plugin_index.clone() {
        Some(file) => Source::File(file),
        None => Source::Remote(format!(
            "https://raw.githubusercontent.com/{}/{}",
            env("LSU_REPO").unwrap_or_else(|| "srounce/linux-simracing-utils".to_owned()),
            env("LSU_BRANCH").unwrap_or_else(|| "master".to_owned()),
        )),
    };
    for module in scripts::old_local_modules(&ctx.layout) {
        ctx.warn(format!(
            "{} is a module for install.sh, which lsu does not run. See plugins/example for the plugin format.",
            module.display()
        ));
    }
    let mut plugins = Plugins::new(&ctx, source);
    plugins.load_list();
    plugins.refresh();
    plugins.select(opts.plugins.as_deref())?;
    plugins.resolve();
    plugins.check_wine_requirements(&mut wine)?;

    wine.install()?;
    tools::check(&ctx)?;
    prefix::check(&ctx)?;
    winecarte::check(&ctx)?;

    plugins.run();
    ctx.info("Patching desktop launchers...");
    launchers::update(&ctx, false);
    ctx.info("Desktop launchers successfully patched.");
    // Only once no launcher names them any more.
    scripts::remove_retired(&ctx.layout);
    plugins.fixup();

    ui.message(Level::Plain, POSTINSTALL_NOTE);

    let version_row = |name: &str, version: Option<String>| SummaryRow {
        name: name.to_owned(),
        text: version.unwrap_or_default(),
        level: Level::Plain,
    };
    let mut rows = vec![
        version_row("Wine (sangria)", wine.installed_version()),
        version_row("Winecarte", winecarte::installed_version(&ctx)),
    ];
    rows.extend(plugins.summary());
    ui.summary(&rows);

    Ok(!plugins.failed)
}
