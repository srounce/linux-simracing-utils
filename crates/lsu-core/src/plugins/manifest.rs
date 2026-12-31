//! plugin.toml, which describes an API 2 plugin without running it.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Context as _, Result};
use serde::{Deserialize, Serialize};

use super::source::PluginSource;

pub const FILE_NAME: &str = "plugin.toml";

/// Verbs lsu itself gives a meaning, which an action cannot take over.
pub const RESERVED_VERBS: &[&str] = &["status", "install", "fixup", "remove", "meta", "help"];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Installs something into the prefix, so an install holds one copy.
    #[default]
    Program,
    /// Code other plugins use. It installs nothing, so several versions can
    /// be kept side by side.
    Library,
}

/// One entry of `depends`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dependency {
    /// A plugin the list of published plugins names.
    Id(String),
    /// A plugin fetched from where the entry says.
    Source(PluginSource),
}

impl Dependency {
    pub fn parse(entry: &str) -> Result<Self> {
        if is_name(entry) {
            return Ok(Self::Id(entry.to_owned()));
        }
        PluginSource::parse(entry)
            .map(Self::Source)
            .with_context(|| {
                format!("invalid depends entry '{entry}': expected a plugin id or a source")
            })
    }
}

/// What ids and action names are made of: lower case letters, digits, and
/// after the first character `-` and `_`.
pub fn is_name(text: &str) -> bool {
    let ok = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    text.bytes().next().is_some_and(ok) && text.bytes().all(|b| ok(b) || b == b'-' || b == b'_')
}

#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    pub api: u32,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// The program to run, relative to the manifest. A library needs none.
    #[serde(default)]
    pub exec: String,
    #[serde(default)]
    pub kind: Kind,
    /// As written. `dependencies` reads the entries.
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
        let needed = manifest.kind == Kind::Program;
        if (manifest.exec.is_empty() && needed) || !inside {
            bail!("exec must be a file path inside the plugin directory");
        }

        if !is_name(&manifest.id) {
            bail!(
                "invalid id '{}': only lowercase letters, digits, - and _ are allowed",
                manifest.id
            );
        }
        for entry in &manifest.depends {
            Dependency::parse(entry)?;
        }

        for name in manifest.actions.keys() {
            if !is_name(name) {
                bail!(
                    "invalid action name '{name}': only lowercase letters, digits, - and _ are allowed"
                );
            }
            if RESERVED_VERBS.contains(&name.as_str()) {
                bail!("invalid action name '{name}': name is reserved");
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

    pub fn dependencies(&self) -> Vec<Dependency> {
        // `parse` has checked that every entry reads.
        self.depends
            .iter()
            .filter_map(|entry| Dependency::parse(entry).ok())
            .collect()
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
    fn kind_defaults_to_program() {
        let base = "api = 2\nid = \"x\"\nname = \"X\"\nexec = \"run.sh\"\n";
        assert_eq!(Manifest::parse(base).unwrap().kind, Kind::Program);
        let library = Manifest::parse(&format!("{base}kind = \"library\"\n")).unwrap();
        assert_eq!(library.kind, Kind::Library);
        assert!(Manifest::parse(&format!("{base}kind = \"other\"\n")).is_err());

        let head = "api = 2\nid = \"x\"\nname = \"X\"\n";
        assert!(Manifest::parse(head).is_err());
        assert!(Manifest::parse(&format!("{head}kind = \"library\"\n")).is_ok());
    }

    #[test]
    fn depends_names_ids_or_sources() {
        let base = "api = 2\nid = \"x\"\nname = \"X\"\nexec = \"run.sh\"\n";
        let m = Manifest::parse(&format!(
            "{base}depends = [\"simhub\", \"https://example.org/g/lib-bash#v1.2\", \"file:///srv/lib\"]\n"
        ))
        .unwrap();
        let deps = m.dependencies();
        assert_eq!(deps[0], Dependency::Id("simhub".to_owned()));
        let Dependency::Source(source) = &deps[1] else {
            panic!("not a source");
        };
        assert_eq!(source.origin(), "example.org/g/lib-bash");
        assert_eq!(source.reference.as_deref(), Some("v1.2"));
        assert!(matches!(deps[2], Dependency::Source(_)));

        for bad in ["simhub#v2", "Sim Hub", "relative/path"] {
            let text = format!("{base}depends = [\"{bad}\"]\n");
            assert!(Manifest::parse(&text).is_err(), "{bad} was accepted");
        }
    }

    #[test]
    fn ids_are_names() {
        for id in ["Sim", "a/b", "../x", "", "a@b"] {
            let text = format!("api = 2\nid = \"{id}\"\nname = \"X\"\nexec = \"run.sh\"\n");
            assert!(Manifest::parse(&text).is_err(), "{id} was accepted");
        }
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
