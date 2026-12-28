//! plugin.toml, which describes an API 2 plugin without running it.

use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Context as _, Result};
use serde::Deserialize;

pub const FILE_NAME: &str = "plugin.toml";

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
    fn first_party_manifests_parse() {
        let plugins = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
        for id in ["simhub", "crewchief", "pithouse", "rsf", "example"] {
            let dir = plugins.join(id);
            let m = Manifest::load(&dir).unwrap();
            assert_eq!(m.id, id);
            assert!(m.program(&dir).is_file());
        }
    }
}
