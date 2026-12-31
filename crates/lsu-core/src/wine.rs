//! The bundled Wine build (sangria): which release to follow and installing it.

use std::cmp::Ordering;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use anyhow::{anyhow, bail, Context as _, Result};

use crate::context::Ctx;
use crate::frontend::{is_cancel, Question};
use crate::net::{self, Compression};
use crate::settings::{self, Channel, Settings};
use crate::{nix, text, tr, version};

/// The width of the channel name in the options of the channel question.
const CHANNEL_COLUMN: usize = 13;

fn unknown_version() -> &'static str {
    // Stands for a version number that cannot be read, in sentences such as
    // "Wine {installed} is installed" and in the list of installed versions.
    tr!("(unknown version)")
}

/// Entries created in bin/ for the bundled Wine.
const BIN_TOOLS: &[&str] = &[
    "wine",
    "wineserver",
    "wineboot",
    "winecfg",
    "msiexec",
    "regedit",
    "regsvr32",
    "winepath",
    "winedbg",
];

/// The newest tag on each channel. The prerelease channel takes the newest
/// tag of any kind, so it moves onto a full release when that is the newest.
#[derive(Debug, Clone, Default)]
struct Tags {
    release: Option<String>,
    prerelease: Option<String>,
}

pub struct Wine<'a> {
    ctx: &'a Ctx<'a>,
    pub settings: Settings,
    tags: Option<Tags>,
}

/// The tag recorded next to an unpacked release, which carries no version of
/// its own. `None` when `binary` is not there at all.
pub fn marked_version(binary: &Path, marker: &Path) -> Option<String> {
    if !binary.is_file() {
        return None;
    }
    Some(
        fs::read_to_string(marker)
            .map(|v| v.trim().to_owned())
            .unwrap_or_else(|_| unknown_version().to_owned()),
    )
}

/// The Wine release in the install, if there is one.
pub fn installed_version(ctx: &Ctx) -> Option<String> {
    let dir = ctx.layout.wine_dir();
    marked_version(&dir.join("bin/wine"), &dir.join(".wine-version"))
}

impl<'a> Wine<'a> {
    pub fn new(ctx: &'a Ctx<'a>, settings: Settings) -> Self {
        Self {
            ctx,
            settings,
            tags: None,
        }
    }

    pub fn installed_version(&self) -> Option<String> {
        installed_version(self.ctx)
    }

    fn tags(&mut self) -> &Tags {
        let (repo, stop) = (&self.settings.wine_repo, &self.ctx.stop);
        self.tags.get_or_insert_with(|| Tags {
            release: net::github_latest_tag(repo, stop),
            prerelease: net::github_newest_tag(repo, stop),
        })
    }

    pub fn prerelease_tag(&mut self) -> Option<String> {
        self.tags().prerelease.clone()
    }

    /// The release this run installs: the pin, or the newest on the channel.
    pub fn target_version(&mut self) -> Option<String> {
        if self.settings.pinned() {
            return Some(self.settings.wine_version.clone());
        }
        match self.settings.wine_channel {
            Channel::Release => self.tags().release.clone(),
            Channel::Prerelease => self.tags().prerelease.clone(),
        }
    }

    pub fn set_channel(&mut self, channel: Channel) -> Result<()> {
        self.settings.wine_channel = channel;
        settings::conf_set(
            &self.ctx.layout.conf(),
            "LSU_WINE_CHANNEL",
            channel.as_str(),
        )
    }

    fn release_url(&self, tag: &str) -> String {
        format!(
            "https://github.com/{}/releases/download/{tag}",
            self.settings.wine_repo
        )
    }

    /// Stops a pin naming no release from being saved. Offline runs still pass.
    pub fn check_pin(&self) -> Result<()> {
        if !self.settings.pinned() {
            return Ok(());
        }
        let tag = &self.settings.wine_version;
        let url = format!("{}/wine-{tag}-amd64.tar.xz", self.release_url(tag));
        if net::head_status(&url, &self.ctx.stop) == Some(404) {
            bail!(tr!(
                "Wine release {tag} was not found in {repo}. Check LSU_WINE_VERSION, or set it to \"latest\".",
                tag,
                repo = self.settings.wine_repo
            ));
        }
        Ok(())
    }

    /// Asked on every interactive run with the saved channel as the default.
    /// A pin, or a channel given for this run, already answers it.
    pub fn choose_channel(&mut self) -> Result<()> {
        if self.ctx.unattended || self.settings.channel_explicit || self.settings.pinned() {
            return Ok(());
        }

        let tags = self.tags().clone();
        // The channel names are the values of LSU_WINE_CHANNEL, so they stay.
        let option = |channel: Channel, tag: Option<String>| {
            let name = text::pad(channel.as_str(), CHANNEL_COLUMN);
            match tag {
                Some(tag) => format!("{name}{tag}"),
                // Shown in place of the version of a Wine channel that has no release.
                None => format!("{name}{}", tr!("(unavailable)")),
            }
        };
        let options = [
            option(Channel::Release, tags.release),
            option(Channel::Prerelease, tags.prerelease),
        ];
        let title = match self.installed_version() {
            Some(v) => tr!("Wine (sangria) channel ({v} installed):", v),
            None => tr!("Wine (sangria) channel:").to_owned(),
        };
        let default = match self.settings.wine_channel {
            Channel::Release => 0,
            Channel::Prerelease => 1,
        };

        let channel = match self
            .ctx
            .ui
            .choose(Question::new(&title), &options, default)?
        {
            0 => Channel::Release,
            _ => Channel::Prerelease,
        };
        self.set_channel(channel)
    }

    /// Everything else runs on this Wine, so it is always installed or updated.
    pub fn install(&mut self) -> Result<()> {
        let ctx = self.ctx;
        ctx.info(tr!("Checking for Wine..."));

        let installed = self.installed_version();
        let target = self.target_version();
        ctx.check()?;

        if installed.is_some() && installed == target {
            ctx.success(tr!(
                "Wine {installed} is already installed.",
                installed = installed.as_deref().unwrap_or_default()
            ));
            return self.install_bin_entries();
        }

        // An older Wine on a prefix a newer one has already upgraded can break
        // the programs in it, so going back takes an explicit yes.
        if let (Some(installed), Some(target)) = (&installed, &target) {
            if version::compare(installed, target) == Some(Ordering::Greater) {
                let why = tr!(
                    "Wine {installed} is installed and is newer than {target}. Downgrading can break programs in a Wine prefix that the newer Wine has already upgraded.",
                    installed,
                    target
                );
                let downgrade = if ctx.unattended {
                    ctx.warn(why);
                    false
                } else {
                    let question = tr!("Downgrade Wine to {target}?", target);
                    ctx.ui
                        .confirm(Question::new(&question).warning(&why), false)?
                };
                if !downgrade {
                    ctx.warn(tr!("Wine {installed} was not downgraded.", installed));
                    return self.install_bin_entries();
                }
            }
        }

        ctx.info(if installed.is_some() {
            tr!("Updating Wine...")
        } else {
            tr!("Installing Wine...")
        });

        // Nothing downstream runs without Wine, so an unresolved release is
        // only survivable when a previous install is already in place.
        let Some(target) = target else {
            if let Some(installed) = installed {
                ctx.warn(tr!(
                    "Could not find a Wine release to install. Wine {installed} was not updated.",
                    installed
                ));
                return Ok(());
            }
            bail!(tr!("Cannot find a Wine release to install."));
        };

        let tarball = format!("wine-{target}-amd64.tar.xz");
        let base_url = self.release_url(&target);
        let workdir = tempfile::tempdir_in(&ctx.tmp)?;
        let archive = workdir.path().join(&tarball);

        let sums = net::download(&format!("{base_url}/{tarball}"), &archive, &ctx.stop)
            .and_then(|()| net::get_string(&format!("{base_url}/SHA256SUMS"), &ctx.stop))
            .with_context(|| format!("downloading Wine {target} from {base_url}"))?;

        net::verify_checksum(&archive, &sums, &ctx.stop)
            .with_context(|| format!("verifying Wine {target}"))?;

        // Unpacked next to the install first, so that a run stopped while
        // unpacking leaves the Wine it had in place.
        let wine_dir = ctx.layout.wine_dir();
        let fresh = tempfile::Builder::new()
            .prefix(".wine-new.")
            .tempdir_in(&ctx.layout.var)?;
        let unpacked = fresh.path().join("wine");
        net::extract_stripped(&archive, Compression::Xz, &unpacked, &ctx.stop)?;
        if wine_dir.exists() {
            fs::remove_dir_all(&wine_dir)?;
        }
        fs::rename(&unpacked, &wine_dir)
            .with_context(|| format!("moving Wine into {}", wine_dir.display()))?;

        self.install_bin_entries()?;

        fs::write(wine_dir.join(".wine-version"), format!("{target}\n"))?;

        ctx.success(if installed.is_some() {
            tr!("Updated Wine to {target}.", target)
        } else {
            tr!("Installed Wine {target}.", target)
        });
        Ok(())
    }

    /// Symlinks to the bundled Wine, which on NixOS is first patched to run.
    pub fn install_bin_entries(&self) -> Result<()> {
        let ctx = self.ctx;
        let wine_bin = ctx.layout.wine_dir().join("bin");

        if Path::new("/etc/NIXOS").exists() {
            nix::setup_wine_runtime(ctx).map_err(|err| {
                if is_cancel(&err) {
                    return err;
                }
                anyhow!(tr!(
                    "Cannot set up Wine's nix runtime ({err}). Check that nix is available and you are online, then run `lsu install` again. Full log: {log}",
                    err = format_args!("{err:#}"),
                    log = ctx.layout.install_log().display()
                ))
            })?;
        }

        for tool in BIN_TOOLS {
            let entry = ctx.layout.bin.join(tool);

            // Also clears the wrapper script that older installs wrote on NixOS.
            if entry.is_symlink() || entry.exists() {
                fs::remove_file(&entry)?;
            }
            symlink(wine_bin.join(tool), &entry)?;
        }
        Ok(())
    }
}
