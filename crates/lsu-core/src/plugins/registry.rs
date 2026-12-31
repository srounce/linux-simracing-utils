//! plugins/index: the published plugins, each a short id and where to fetch
//! it from.

use std::fs;
use std::path::{Path, PathBuf};

use super::manifest::is_name;
use super::source::PluginSource;
use crate::context::Ctx;
use crate::layout::same_file;
use crate::net;
use crate::tr;

pub const FILE_NAME: &str = "index";

/// Where the plugin list comes from.
pub enum Source {
    /// A local copy of the list, for working on it.
    File(PathBuf),
    /// The base URL of the repository's raw files.
    Remote(String),
}

impl Source {
    /// The file the user named, else the list in the repository.
    pub fn new(plugin_index: Option<PathBuf>) -> Self {
        let env = |key: &str| std::env::var(key).ok().filter(|v| !v.is_empty());
        match plugin_index {
            Some(file) => Self::File(file),
            None => Self::Remote(format!(
                "https://raw.githubusercontent.com/{}/{}",
                env("LSU_REPO").unwrap_or_else(|| "srounce/linux-simracing-utils".to_owned()),
                env("LSU_BRANCH").unwrap_or_else(|| "master".to_owned()),
            )),
        }
    }

    /// Brings the list into the install. A failed fetch leaves any existing
    /// copy in place.
    pub fn stage(&self, ctx: &Ctx) -> bool {
        let dest = ctx.layout.plugins.join(FILE_NAME);
        if fs::create_dir_all(&ctx.layout.plugins).is_err() {
            return false;
        }
        match self {
            Source::File(src) => {
                src.is_file() && (same_file(src, &dest) || fs::copy(src, &dest).is_ok())
            }
            Source::Remote(base) => {
                let part = ctx.tmp.join("index.part");
                net::download(&format!("{base}/plugins/index"), &part, &ctx.stop).is_ok()
                    && fs::copy(&part, &dest).is_ok()
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub description: String,
    pub source: PluginSource,
    /// Marked `library` in a fifth column, which keeps it out of the list of
    /// programs.
    pub library: bool,
}

#[derive(Debug, Default)]
pub struct Registry {
    pub entries: Vec<Entry>,
}

impl Registry {
    /// Reads the tab separated list. The second value holds one line per
    /// entry that was left out, saying why.
    pub fn parse(text: &str) -> (Self, Vec<String>) {
        let mut registry = Self::default();
        let mut problems = Vec::new();

        for line in text.lines() {
            let mut fields = line.split('\t');
            let id = fields.next().unwrap_or_default();
            if id.is_empty() || id.starts_with('#') {
                continue;
            }
            let name = fields.next().filter(|n| !n.is_empty()).unwrap_or(id);
            let description = fields.next().unwrap_or_default();
            let repo = fields.next().unwrap_or_default();
            let library = fields.next() == Some("library");

            if !is_name(id) {
                problems.push(tr!(
                    "Ignoring plugin '{id}': invalid id, only lowercase letters, digits, - and _ are allowed.",
                    id
                ));
                continue;
            }
            match PluginSource::parse(repo) {
                Ok(source) => registry.entries.push(Entry {
                    id: id.to_owned(),
                    name: name.to_owned(),
                    description: description.to_owned(),
                    source,
                    library,
                }),
                Err(err) => problems.push(tr!(
                    "Ignoring plugin '{id}': {err}.",
                    id,
                    err = format_args!("{err:#}")
                )),
            }
        }
        (registry, problems)
    }

    /// The list as the last fetch left it.
    pub fn load(plugins_dir: &Path) -> (Self, Vec<String>) {
        let text = fs::read_to_string(plugins_dir.join(FILE_NAME)).unwrap_or_default();
        Self::parse(&text)
    }

    pub fn get(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    /// Every id, with a space between them.
    pub fn ids(&self) -> String {
        let ids: Vec<&str> = self.entries.iter().map(|e| e.id.as_str()).collect();
        ids.join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_entries_and_reports_the_ones_it_cannot() {
        let (registry, problems) = Registry::parse(
            "# id\tname\tdescription\trepository\n\
             simhub\tSimHub\tDashboards\thttps://example.org/g/simhub#v1\n\
             bare\t\t\thttps://example.org/bare\tlibrary\n\
             Bad\tBad\t\thttps://example.org/bad\n\
             norepo\tNo repo\tx\t\n",
        );
        assert_eq!(registry.ids(), "simhub bare");
        assert_eq!(problems.len(), 2);

        let simhub = registry.get("simhub").unwrap();
        assert_eq!(simhub.name, "SimHub");
        assert_eq!(simhub.source.origin(), "example.org/g/simhub");
        assert_eq!(simhub.source.reference.as_deref(), Some("v1"));
        assert_eq!(registry.get("bare").unwrap().name, "bare");
        assert!(registry.get("bare").unwrap().library && !simhub.library);
    }

    #[test]
    fn the_published_list_reads_cleanly() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
        let (registry, problems) = Registry::load(&dir);
        assert!(problems.is_empty(), "{problems:?}");
        assert!(registry.get("simhub").is_some());
    }
}
