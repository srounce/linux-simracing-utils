//! The install and update run, start to finish.

use std::fs;
use std::path::PathBuf;

use anyhow::{Context as _, Result};

use crate::context::Ctx;
use crate::frontend::{Frontend, Level, SummaryRow};
use crate::layout::{is_lsu_clone, normalise_target, Layout};
use crate::plugins::{Plugins, Source};
use crate::wine::Wine;
use crate::{launchers, prefix, scripts, settings, tools, winecarte};

#[derive(Debug, Default)]
pub struct Options {
    /// Asked for, or defaulted, when not given.
    pub target_dir: Option<PathBuf>,
    /// Plugin ids to install instead of asking, or `none`.
    pub plugins: Option<String>,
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

/// A clone the run was started from is both where plugins come from and the
/// default place to install, as with install.sh run from its clone.
fn source_clone() -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    is_lsu_clone(&cwd).then_some(cwd)
}

fn default_target(clone: Option<&PathBuf>) -> PathBuf {
    clone.cloned().unwrap_or_else(|| {
        PathBuf::from(env("HOME").unwrap_or_default()).join("linux-simracing-utils")
    })
}

/// Runs the whole install. `Ok(false)` means it finished but a plugin failed.
pub fn run(opts: Options, ui: &dyn Frontend) -> Result<bool> {
    let clone = source_clone();

    let mut target = opts
        .target_dir
        .clone()
        .unwrap_or_else(|| default_target(clone.as_ref()));
    if opts.unattended {
        ui.message(
            Level::Info,
            &format!("Install directory: {}", target.display()),
        );
    } else {
        if let Some(reply) = ui.input("Install directory", &target.display().to_string()) {
            target = PathBuf::from(reply);
        }
    }
    let layout = Layout::new(normalise_target(&target)?);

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
        winedebug: env("WINEDEBUG").unwrap_or_else(|| {
            if opts.debug {
                "+seh,+loaddll,+module"
            } else {
                "-all"
            }
            .to_owned()
        }),
        tmp: tmp.path().to_owned(),
        layout,
    };

    // A clone keeps its own tracked copy of the library.
    if !is_lsu_clone(&ctx.layout.target) {
        scripts::install_common_lib(&ctx.layout)?;
    }

    let mut wine = Wine::new(&ctx, settings::load(&ctx.layout.conf(), env)?);
    wine.check_pin()?;
    wine.settings.save_given(&ctx.layout.conf())?;
    wine.choose_channel()?;

    let source = match clone {
        Some(dir) => Source::Clone(dir),
        None => Source::Remote(format!(
            "https://raw.githubusercontent.com/{}/{}",
            env("LSU_REPO").unwrap_or_else(|| "srounce/linux-simracing-utils".to_owned()),
            env("LSU_BRANCH").unwrap_or_else(|| "master".to_owned()),
        )),
    };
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
    scripts::install_bin_scripts(&ctx.layout)?;

    plugins.run();
    launchers::update(&ctx)?;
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
