//! plugins/installed.toml: which plugins an install holds and where each
//! came from.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context as _, Result};
use serde::{Deserialize, Serialize};

use super::manifest::Kind;
use super::source::Identity;

pub const FILE_NAME: &str = "installed.toml";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Requested {
    /// The user added it.
    User,
    /// Another plugin needed it.
    Dependency,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    pub id: String,
    pub origin: String,
    /// The branch or tag, empty when the source has none.
    #[serde(rename = "ref", default)]
    pub reference: String,
    /// What it was fetched from, as `PluginSource` reads it.
    pub source: String,
    #[serde(default)]
    pub kind: Kind,
    pub requested: Requested,
    /// The fetched copy is a link to the source folder.
    #[serde(default)]
    pub linked: bool,
    /// The user chose the branch or tag, so an update does not follow the
    /// one the plugin list names.
    #[serde(default)]
    pub pinned: bool,
    /// Identities of the installed plugins it needs.
    #[serde(default)]
    pub depends: Vec<String>,
}

impl Installed {
    pub fn identity(&self) -> Identity {
        Identity {
            id: self.id.clone(),
            origin: self.origin.clone(),
            reference: self.reference.clone(),
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Record {
    #[serde(rename = "plugin", default)]
    pub plugins: Vec<Installed>,
    #[serde(skip)]
    path: PathBuf,
}

/// A plugin as the user names it: `id`, `id#ref`, or the full
/// `id@origin#ref`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name {
    pub id: String,
    pub origin: Option<String>,
    pub reference: Option<String>,
}

impl Name {
    pub fn parse(text: &str) -> Self {
        let (rest, reference) = match text.rsplit_once('#') {
            Some((rest, reference)) => (rest, Some(reference).filter(|r| !r.is_empty())),
            None => (text, None),
        };
        let (id, origin) = match rest.split_once('@') {
            Some((id, origin)) => (id, Some(origin).filter(|o| !o.is_empty())),
            None => (rest, None),
        };
        Self {
            id: id.to_owned(),
            origin: origin.map(str::to_owned),
            reference: reference.map(str::to_owned),
        }
    }
}

impl Record {
    /// An install that has no record yet gives an empty one.
    pub fn load(plugins_dir: &Path) -> Result<Self> {
        let path = plugins_dir.join(FILE_NAME);
        let mut record: Record = match fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).with_context(|| format!("in {}", path.display()))?,
            Err(_) => Record::default(),
        };
        record.path = path;
        Ok(record)
    }

    pub fn exists(&self) -> bool {
        self.path.is_file()
    }

    pub fn save(&self) -> Result<()> {
        let text = toml::to_string(self).context("writing the plugin record")?;
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("toml.tmp");
        fs::write(&tmp, text)?;
        fs::rename(&tmp, &self.path).with_context(|| format!("writing {}", self.path.display()))
    }

    pub fn position(&self, identity: &Identity) -> Option<usize> {
        self.plugins.iter().position(|p| p.identity() == *identity)
    }

    /// The installed plugin `name` means. A short id shared by several is
    /// settled by `preferred_origin`, the one the plugin list names.
    pub fn find(&self, name: &Name, preferred_origin: Option<&str>) -> Result<Option<usize>> {
        let matches: Vec<usize> = self
            .plugins
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                p.id == name.id
                    && name
                        .origin
                        .as_ref()
                        .is_none_or(|origin| *origin == p.origin)
            })
            .map(|(i, _)| i)
            .collect();

        // Copies of one library differ only in their branch or tag.
        let at_reference: Vec<usize> = matches
            .iter()
            .copied()
            .filter(|&i| name.reference.as_deref() == Some(self.plugins[i].reference.as_str()))
            .collect();
        let matches = if matches.len() > 1 && !at_reference.is_empty() {
            at_reference
        } else {
            matches
        };

        match matches.as_slice() {
            [] => Ok(None),
            [only] => Ok(Some(*only)),
            several => {
                let preferred = several
                    .iter()
                    .find(|&&i| preferred_origin == Some(self.plugins[i].origin.as_str()));
                if let Some(&i) = preferred {
                    return Ok(Some(i));
                }
                let names: Vec<String> = several
                    .iter()
                    .map(|&i| self.plugins[i].identity().to_string())
                    .collect();
                bail!(
                    "Several installed plugins are called '{}'. Name one in full:\n  {}",
                    name.id,
                    names.join("\n  ")
                );
            }
        }
    }

    /// The installed plugins that need `identity`.
    pub fn dependents(&self, identity: &Identity) -> Vec<&Installed> {
        let wanted = identity.to_string();
        self.plugins
            .iter()
            .filter(|p| p.depends.contains(&wanted))
            .collect()
    }

    /// Adds `plugin`, or replaces the entry with its identity in place.
    pub fn upsert(&mut self, plugin: Installed) {
        match self.position(&plugin.identity()) {
            Some(i) => self.plugins[i] = plugin,
            None => self.plugins.push(plugin),
        }
    }

    /// Renames an identity everywhere, for a plugin moved to another ref.
    pub fn rename(&mut self, from: &Identity, to: &Identity) {
        let (old, new) = (from.to_string(), to.to_string());
        for plugin in &mut self.plugins {
            if plugin.identity() == *from {
                plugin.reference = to.reference.clone();
            }
            for dep in &mut plugin.depends {
                if *dep == old {
                    *dep = new.clone();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin(id: &str, origin: &str, reference: &str) -> Installed {
        Installed {
            id: id.to_owned(),
            origin: origin.to_owned(),
            reference: reference.to_owned(),
            source: format!("https://{origin}"),
            kind: Kind::Program,
            requested: Requested::User,
            linked: false,
            pinned: false,
            depends: Vec::new(),
        }
    }

    #[test]
    fn reads_the_ways_a_plugin_is_named() {
        let name = Name::parse("simhub");
        assert_eq!(
            (name.id.as_str(), name.origin, name.reference),
            ("simhub", None, None)
        );

        let name = Name::parse("simhub#v2");
        assert_eq!(name.reference.as_deref(), Some("v2"));

        let name = Name::parse("simhub@example.org/g/p#v2");
        assert_eq!(name.id, "simhub");
        assert_eq!(name.origin.as_deref(), Some("example.org/g/p"));
        assert_eq!(name.reference.as_deref(), Some("v2"));
    }

    #[test]
    fn survives_a_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut record = Record::load(dir.path()).unwrap();
        assert!(!record.exists());

        let mut a = plugin("a", "example.org/a", "v1");
        a.depends = vec!["b@example.org/b".to_owned()];
        a.pinned = true;
        record.upsert(a.clone());
        record.upsert(plugin("b", "example.org/b", ""));
        record.save().unwrap();

        let read = Record::load(dir.path()).unwrap();
        assert!(read.exists());
        assert_eq!(read.plugins.len(), 2);
        assert_eq!(read.plugins[0], a);
        assert_eq!(read.plugins[1].identity().to_string(), "b@example.org/b");
    }

    #[test]
    fn a_shared_short_id_needs_the_full_name() {
        let mut record = Record::default();
        record.upsert(plugin("x", "example.org/official", ""));
        record.upsert(plugin("x", "/home/me/fork", ""));
        record.upsert(plugin("y", "example.org/y", ""));

        let find = |text: &str, preferred| record.find(&Name::parse(text), preferred);
        assert_eq!(find("y", None).unwrap(), Some(2));
        assert_eq!(find("z", None).unwrap(), None);
        assert!(find("x", None).is_err());
        assert_eq!(find("x", Some("example.org/official")).unwrap(), Some(0));
        assert_eq!(find("x@/home/me/fork", None).unwrap(), Some(1));
    }

    #[test]
    fn copies_of_a_library_are_told_apart_by_their_tag() {
        let mut record = Record::default();
        record.upsert(plugin("lib", "example.org/lib", "v1"));
        record.upsert(plugin("lib", "example.org/lib", "v2"));

        let find = |text: &str| record.find(&Name::parse(text), None);
        assert!(find("lib").is_err());
        assert_eq!(find("lib#v2").unwrap(), Some(1));
        assert_eq!(find("lib@example.org/lib#v1").unwrap(), Some(0));
    }

    #[test]
    fn a_moved_ref_is_renamed_in_its_dependents() {
        let mut record = Record::default();
        let mut a = plugin("a", "example.org/a", "");
        a.depends = vec!["b@example.org/b#v1".to_owned()];
        record.upsert(a);
        record.upsert(plugin("b", "example.org/b", "v1"));

        let from = record.plugins[1].identity();
        let to = Identity {
            reference: "v2".to_owned(),
            ..from.clone()
        };
        assert_eq!(record.dependents(&from).len(), 1);
        record.rename(&from, &to);
        assert_eq!(record.plugins[1].reference, "v2");
        assert_eq!(record.plugins[0].depends, ["b@example.org/b#v2"]);
    }
}
