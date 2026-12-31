//! Settings that outlive a run, kept in var/lsu.conf as KEY=value lines.

use std::fs;
use std::path::Path;

use anyhow::{bail, Context as _, Result};

use crate::tr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Release,
    Prerelease,
}

impl Channel {
    pub fn as_str(self) -> &'static str {
        match self {
            Channel::Release => "release",
            Channel::Prerelease => "prerelease",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub wine_repo: String,
    /// A release tag, or `latest` to follow the channel.
    pub wine_version: String,
    pub wine_channel: Channel,
    /// The channel was given for this run, so the user is not asked for one.
    pub channel_explicit: bool,
    /// Settings given for this run, not yet saved.
    given: Vec<(&'static str, String)>,
}

impl Settings {
    /// Keeps the settings given for this run for later ones.
    pub fn save_given(&mut self, conf: &Path) -> Result<()> {
        for (key, value) in self.given.drain(..) {
            conf_set(conf, key, &value)?;
        }
        Ok(())
    }

    pub fn pinned(&self) -> bool {
        self.wine_version != "latest"
    }
}

pub fn conf_get(conf: &Path, key: &str) -> Option<String> {
    let text = fs::read_to_string(conf).ok()?;
    text.lines()
        .filter_map(|line| line.strip_prefix(key)?.strip_prefix('='))
        .next_back()
        .map(str::to_owned)
}

pub fn conf_set(conf: &Path, key: &str, value: &str) -> Result<()> {
    conf_write(conf, key, Some(value))
}

/// Removes `key`. A file that does not have it is left as it is.
pub fn conf_remove(conf: &Path, key: &str) -> Result<()> {
    match conf_get(conf, key) {
        Some(_) => conf_write(conf, key, None),
        None => Ok(()),
    }
}

/// Writes the file with `key` set to `value`, or without it for `None`.
fn conf_write(conf: &Path, key: &str, value: Option<&str>) -> Result<()> {
    let prefix = format!("{key}=");
    let mut lines: Vec<String> = fs::read_to_string(conf)
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.starts_with(&prefix))
        .map(str::to_owned)
        .collect();
    lines.extend(value.map(|value| format!("{key}={value}")));

    if let Some(dir) = conf.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = conf.with_extension("conf.tmp");
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    fs::write(&tmp, text)?;
    fs::rename(&tmp, conf).with_context(|| format!("writing {}", conf.display()))
}

/// A value given for this run, by `env`, wins over the file, then the default.
/// Given values are only kept for later runs by [`Settings::save_given`], once
/// the caller has checked them.
pub fn load(conf: &Path, env: impl Fn(&str) -> Option<String>) -> Result<Settings> {
    let mut given = Vec::new();
    let mut setting = |key: &'static str, default: &str| match env(key).filter(|v| !v.is_empty()) {
        Some(value) => {
            given.push((key, value.clone()));
            value
        }
        None => conf_get(conf, key)
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| default.to_owned()),
    };

    let wine_repo = setting("LSU_WINE_REPO", "srounce/wine");
    let wine_version = setting("LSU_WINE_VERSION", "latest");
    let wine_channel = match setting("LSU_WINE_CHANNEL", "prerelease").as_str() {
        "release" => Channel::Release,
        "prerelease" => Channel::Prerelease,
        other => bail!(tr!(
            "Invalid LSU_WINE_CHANNEL '{other}': expected release or prerelease.",
            other
        )),
    };

    Ok(Settings {
        wine_repo,
        wine_version,
        wine_channel,
        channel_explicit: given.iter().any(|(key, _)| *key == "LSU_WINE_CHANNEL"),
        given,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_replaces_and_last_wins() {
        let dir = tempfile::tempdir().unwrap();
        let conf = dir.path().join("var/lsu.conf");

        assert_eq!(conf_get(&conf, "A"), None);
        conf_set(&conf, "A", "1").unwrap();
        conf_set(&conf, "AB", "x").unwrap();
        conf_set(&conf, "A", "2").unwrap();
        assert_eq!(conf_get(&conf, "A").as_deref(), Some("2"));
        assert_eq!(conf_get(&conf, "AB").as_deref(), Some("x"));
        assert_eq!(fs::read_to_string(&conf).unwrap(), "AB=x\nA=2\n");
    }

    #[test]
    fn remove_takes_the_key_out_and_keeps_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let conf = dir.path().join("lsu.conf");

        conf_remove(&conf, "A").unwrap();
        assert!(!conf.exists());
        conf_set(&conf, "A", "1").unwrap();
        conf_set(&conf, "B", "2").unwrap();
        conf_remove(&conf, "A").unwrap();
        assert_eq!(fs::read_to_string(&conf).unwrap(), "B=2\n");
        conf_remove(&conf, "B").unwrap();
        assert_eq!(fs::read_to_string(&conf).unwrap(), "");
    }

    #[test]
    fn env_wins_and_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let conf = dir.path().join("lsu.conf");
        conf_set(&conf, "LSU_WINE_CHANNEL", "prerelease").unwrap();

        let mut s = load(&conf, |k| {
            (k == "LSU_WINE_CHANNEL").then(|| "release".to_owned())
        })
        .unwrap();
        assert_eq!(s.wine_channel, Channel::Release);
        assert!(s.channel_explicit);
        assert_eq!(s.wine_repo, "srounce/wine");
        assert!(!s.pinned());
        assert_eq!(
            conf_get(&conf, "LSU_WINE_CHANNEL").as_deref(),
            Some("prerelease")
        );
        s.save_given(&conf).unwrap();

        let s = load(&conf, |_| None).unwrap();
        assert_eq!(s.wine_channel, Channel::Release);
        assert!(!s.channel_explicit);
    }

    #[test]
    fn bad_channel_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let conf = dir.path().join("lsu.conf");
        conf_set(&conf, "LSU_WINE_CHANNEL", "nightly").unwrap();
        assert!(load(&conf, |_| None).is_err());
    }
}
