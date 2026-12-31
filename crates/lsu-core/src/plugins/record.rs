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
                bail!(crate::tr!(
                    "Plugin id '{id}' is ambiguous. Use a full name:\n  {names}",
                    id = name.id,
                    names = names.join("\n  ")
                ));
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

    /// Every installed plugin that needs `identity`, directly or through
    /// others, each one before the plugins it needs itself.
    pub fn dependent_tree(&self, identity: &Identity) -> Vec<Identity> {
        let mut found: Vec<Identity> = Vec::new();
        let mut queue = vec![identity.clone()];
        while let Some(next) = queue.pop() {
            for dependent in self.dependents(&next) {
                let dependent = dependent.identity();
                if dependent != *identity && !found.contains(&dependent) {
                    found.push(dependent.clone());
                    queue.push(dependent);
                }
            }
        }

        let mut ordered = Vec::new();
        while !found.is_empty() {
            let free = found.iter().position(|candidate| {
                !self
                    .dependents(candidate)
                    .iter()
                    .any(|p| found.contains(&p.identity()))
            });
            // Only a dependency loop leaves none free.
            ordered.push(found.remove(free.unwrap_or(0)));
        }
        ordered
    }

    /// A plugin installed only for others that none needs any more, leaving
    /// out those in `kept`.
    pub fn unused_dependency(&self, kept: &[Identity]) -> Option<&Installed> {
        self.plugins.iter().find(|p| {
            p.requested == Requested::Dependency
                && !kept.contains(&p.identity())
                && self.dependents(&p.identity()).is_empty()
        })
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

    /// A record of `(id, requested, kind, ids it depends on)`.
    fn graph(plugins: &[(&str, Requested, Kind, &[&str])]) -> Record {
        let mut record = Record::default();
        for (id, requested, kind, depends) in plugins {
            let mut entry = plugin(id, &format!("example.org/{id}"), "");
            entry.requested = *requested;
            entry.kind = *kind;
            entry.depends = depends
                .iter()
                .map(|dep| format!("{dep}@example.org/{dep}"))
                .collect();
            record.upsert(entry);
        }
        record
    }

    fn tree(record: &Record, id: &str) -> Vec<String> {
        let found = record.plugins.iter().find(|p| p.id == id).unwrap();
        let tree = record.dependent_tree(&found.identity());
        tree.into_iter().map(|above| above.id).collect()
    }

    /// Removes what nothing needs until nothing is left to remove, never
    /// touching the ids in `stuck`, and returns the ids removed.
    fn prune(record: &mut Record, stuck: &[&str]) -> Vec<String> {
        let mut kept = Vec::new();
        let mut pruned = Vec::new();
        while let Some(unused) = record.unused_dependency(&kept) {
            let unused = unused.identity();
            if stuck.contains(&unused.id.as_str()) {
                kept.push(unused);
                continue;
            }
            let i = record.position(&unused).unwrap();
            pruned.push(record.plugins.remove(i).id);
        }
        pruned
    }

    use Kind::{Library, Program};
    use Requested::{Dependency, User};

    #[test]
    fn a_chain_is_removed_from_the_top() {
        let record = graph(&[
            ("c", Dependency, Library, &[]),
            ("b", Dependency, Program, &["c"]),
            ("a", User, Program, &["b"]),
        ]);
        assert_eq!(tree(&record, "c"), ["a", "b"]);
        assert_eq!(tree(&record, "b"), ["a"]);
        assert!(tree(&record, "a").is_empty());
    }

    #[test]
    fn a_diamond_lists_each_dependent_once_and_its_top_first() {
        let record = graph(&[
            ("d", Dependency, Library, &[]),
            ("b", Dependency, Program, &["d"]),
            ("c", Dependency, Program, &["d"]),
            ("a", User, Program, &["b", "c"]),
        ]);
        let above = tree(&record, "d");
        assert_eq!(above.len(), 3);
        assert_eq!(above[0], "a");
        assert_eq!(tree(&record, "b"), ["a"]);
    }

    #[test]
    fn a_dependent_reached_two_ways_still_goes_before_what_it_needs() {
        // a needs lib directly and through b, so it is found before b.
        let record = graph(&[
            ("lib", Dependency, Library, &[]),
            ("b", Dependency, Program, &["lib"]),
            ("a", User, Program, &["lib", "b"]),
        ]);
        assert_eq!(tree(&record, "lib"), ["a", "b"]);
    }

    #[test]
    fn a_shared_dependency_has_both_programs_above_it() {
        let mut record = graph(&[
            ("lib", Dependency, Library, &[]),
            ("a", User, Program, &["lib"]),
            ("b", User, Program, &["lib"]),
            ("other", User, Program, &[]),
        ]);
        let mut above = tree(&record, "lib");
        above.sort();
        assert_eq!(above, ["a", "b"]);

        // It stays for as long as one of them does.
        record.plugins.retain(|p| p.id != "a");
        assert!(prune(&mut record, &[]).is_empty());
        record.plugins.retain(|p| p.id != "b");
        assert_eq!(prune(&mut record, &[]), ["lib"]);
    }

    #[test]
    fn what_the_user_added_is_never_pruned() {
        let mut record = graph(&[
            ("lib", User, Library, &[]),
            ("tool", User, Program, &[]),
            ("a", User, Program, &["lib", "tool"]),
        ]);
        assert_eq!(tree(&record, "tool"), ["a"]);
        assert_eq!(tree(&record, "lib"), ["a"]);

        record.plugins.retain(|p| p.id != "a");
        assert!(prune(&mut record, &[]).is_empty());
        assert_eq!(record.plugins.len(), 2);
    }

    #[test]
    fn pruning_repeats_until_nothing_is_unused() {
        let mut record = graph(&[
            ("base", Dependency, Library, &[]),
            ("lib", Dependency, Library, &["base"]),
            ("tool", Dependency, Program, &["lib"]),
            ("a", User, Program, &["tool"]),
            ("mine", User, Program, &["base"]),
        ]);
        assert!(prune(&mut record, &[]).is_empty());

        record.plugins.retain(|p| p.id != "a");
        assert_eq!(prune(&mut record, &[]), ["tool", "lib"]);
        record.plugins.retain(|p| p.id != "mine");
        assert_eq!(prune(&mut record, &[]), ["base"]);
    }

    #[test]
    fn one_that_cannot_be_removed_keeps_what_it_needs() {
        let mut record = graph(&[
            ("lib", Dependency, Library, &[]),
            ("tool", Dependency, Program, &["lib"]),
            ("spare", Dependency, Library, &[]),
        ]);
        assert_eq!(prune(&mut record, &["tool"]), ["spare"]);
        assert_eq!(record.plugins.len(), 2);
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
