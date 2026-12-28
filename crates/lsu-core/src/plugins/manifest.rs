//! plugin.toml, which describes an API 2 plugin without running it.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Context as _, Result};
use serde::Deserialize;

pub const FILE_NAME: &str = "plugin.toml";

/// Verbs lsu itself gives a meaning, which an action cannot take over.
pub const RESERVED_VERBS: &[&str] = &["status", "install", "fixup", "remove", "meta", "help"];

#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    pub api: u32,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// The program to run, relative to the manifest.
    pub exec: String,
    #[serde(default)]
    pub depends: Vec<String>,
    #[serde(default)]
    pub min_wine: Option<String>,
    /// What `lsu do` can run besides the built-in verbs, by name.
    #[serde(default)]
    pub actions: BTreeMap<String, Action>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Action {
    #[serde(default)]
    pub description: String,
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Self> {
        let manifest: Manifest = toml::from_str(text)?;

        let inside = Path::new(&manifest.exec)
            .components()
            .all(|c| matches!(c, Component::Normal(_)));
        if manifest.exec.is_empty() || !inside {
            bail!("exec must name a file inside the plugin directory");
        }

        for name in manifest.actions.keys() {
            let ok = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
            let valid = name.bytes().next().is_some_and(ok)
                && name.bytes().all(|b| ok(b) || b == b'-' || b == b'_');
            if !valid {
                bail!("action '{name}': names are lower case letters, digits, - and _");
            }
            if RESERVED_VERBS.contains(&name.as_str()) {
                bail!("action '{name}': that name is a built-in verb");
            }
        }
        Ok(manifest)
    }

    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join(FILE_NAME);
        let text =
            fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("in {}", path.display()))
    }

    pub fn program(&self, dir: &Path) -> PathBuf {
        dir.join(&self.exec)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_with_defaults() {
        let m = Manifest::parse("api = 2\nid = \"x\"\nname = \"X\"\nexec = \"run.sh\"\n").unwrap();
        assert_eq!(m.id, "x");
        assert!(m.depends.is_empty());
        assert_eq!(m.min_wine, None);
    }

    #[test]
    fn exec_stays_inside_the_plugin() {
        for exec in ["../evil", "/bin/sh", ""] {
            let text = format!("api = 2\nid = \"x\"\nname = \"X\"\nexec = \"{exec}\"\n");
            assert!(Manifest::parse(&text).is_err(), "{exec} was accepted");
        }
    }

    #[test]
    fn actions_are_named_and_checked() {
        let base = "api = 2\nid = \"x\"\nname = \"X\"\nexec = \"run.sh\"\n";
        let m = Manifest::parse(&format!(
            "{base}[actions.clear-cache]\ndescription = \"Clear it\"\n[actions.bare]\n"
        ))
        .unwrap();
        assert_eq!(m.actions["clear-cache"].description, "Clear it");
        assert_eq!(m.actions["bare"].description, "");

        for name in ["install", "Bad", "-x"] {
            let text = format!("{base}[actions.\"{name}\"]\n");
            assert!(Manifest::parse(&text).is_err(), "{name} was accepted");
        }
    }

    #[test]
    fn the_example_manifest_parses() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/example");
        let m = Manifest::load(&dir).unwrap();
        assert_eq!(m.id, "example");
        assert!(m.program(&dir).is_file());
    }
}
