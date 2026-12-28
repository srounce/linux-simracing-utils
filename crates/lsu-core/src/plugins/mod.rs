//! Plugins: one per program lsu can install. An API 2 plugin is a directory
//! holding plugin.toml and the program it names, which talks to lsu over the
//! protocol in [`protocol`]. API 1 modules, single bash scripts that report
//! through a results file, still run. plugins/example/ documents the contract.

pub mod manifest;
pub mod protocol;
pub mod runner;

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};

use self::manifest::Manifest;
use self::runner::{Outcome, Program, EXIT_SKIP, EXIT_UNMET, EXIT_UNSUPPORTED};
use crate::context::Ctx;
use crate::frontend::{Level, SelectItem, SummaryRow};
use crate::layout::same_file;
use crate::settings::Channel;
use crate::wine::Wine;
use crate::{net, version};

/// The newest plugin API this host speaks.
const API: u32 = 2;

/// What an install from before plugins existed could have put in the prefix.
const LEGACY_PLUGINS: &[&str] = &["simhub", "crewchief", "pithouse"];

/// Where published plugins come from.
pub enum Source {
    /// A clone of the repository, used as is.
    Clone(PathBuf),
    /// The base URL of the repository's raw files.
    Remote(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Resolved {
    Visiting,
    Ok,
    Failed,
}

#[derive(Debug)]
struct Plugin {
    id: String,
    name: String,
    description: String,
    /// `None` until the plugin has been downloaded.
    program: Option<Program>,
    local: bool,
    installed: Option<String>,
    available: Option<String>,
    depends: Vec<String>,
    min_wine: Option<String>,
    selected: bool,
    resolved: Option<Resolved>,
    /// Ended the run installed, so its dependents can go ahead.
    ok: bool,
    result: Option<String>,
}

pub struct Plugins<'a> {
    ctx: &'a Ctx<'a>,
    source: Source,
    plugins: Vec<Plugin>,
    /// Install order, dependencies first.
    order: Vec<usize>,
    pub failed: bool,
}

fn valid_id(id: &str) -> bool {
    let ok = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    id.bytes().next().is_some_and(ok) && id.bytes().all(|b| ok(b) || b == b'-' || b == b'_')
}

fn split_list(list: &str) -> Vec<String> {
    list.split([',', ' '])
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn status_text(installed: Option<&str>, available: Option<&str>) -> String {
    match (installed, available) {
        (None, _) => "not installed".to_owned(),
        (Some(i), None) => format!("{i} installed"),
        (Some(i), Some(a)) if i == a => format!("{i}, up to date"),
        (Some(i), Some(a)) => format!("{i} installed, {a} available"),
    }
}

fn sorted_entries(dir: &Path) -> Vec<PathBuf> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    entries.sort();
    entries
}

fn copy_dir(src: &Path, dest: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dest)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let target = dest.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

impl<'a> Plugins<'a> {
    pub fn new(ctx: &'a Ctx<'a>, source: Source) -> Self {
        Self {
            ctx,
            source,
            plugins: Vec::new(),
            order: Vec::new(),
            failed: false,
        }
    }

    fn index_of(&self, id: &str) -> Option<usize> {
        self.plugins.iter().position(|p| p.id == id)
    }

    fn install_log(&self) -> String {
        self.ctx.layout.install_log().display().to_string()
    }

    fn plugin_dir(&self, id: &str) -> PathBuf {
        self.ctx.layout.plugins.join(id)
    }

    /// The module file an install from before API 2 downloaded for `id`.
    fn legacy_file(&self, id: &str) -> PathBuf {
        self.ctx.layout.modules.join(format!("{id}.sh"))
    }

    fn downloaded(&self, id: &str) -> Option<Program> {
        let dir = self.plugin_dir(id);
        let manifest = Manifest::load(&dir).ok()?;
        Some(Program::Api2 { dir, manifest })
    }

    fn fetch(&self, base: &str, rel: &str, dest: &Path) -> bool {
        net::download(&format!("{base}/{rel}"), dest).is_ok()
    }

    /// Brings the plugin list into the install directory. A failed download
    /// leaves any existing copy in place.
    fn stage_index(&self) -> bool {
        let dest = self.ctx.layout.plugins.join("index");
        if fs::create_dir_all(&self.ctx.layout.plugins).is_err() {
            return false;
        }
        match &self.source {
            Source::Clone(dir) => {
                let src = dir.join("plugins/index");
                src.is_file() && (same_file(&src, &dest) || fs::copy(&src, &dest).is_ok())
            }
            Source::Remote(base) => {
                let part = self.ctx.tmp.join("index.part");
                self.fetch(base, "plugins/index", &part) && fs::copy(&part, &dest).is_ok()
            }
        }
    }

    /// Brings a published plugin into the install directory, or refreshes it.
    fn stage(&self, id: &str) -> bool {
        let dest = self.plugin_dir(id);

        match &self.source {
            Source::Clone(dir) => {
                let src = dir.join("plugins").join(id);
                src.join(manifest::FILE_NAME).is_file()
                    && (same_file(&src, &dest) || copy_dir(&src, &dest).is_ok())
            }
            // Raw files cannot be listed, so only the manifest and the
            // program it names are fetched.
            Source::Remote(base) => {
                let staging = self.ctx.tmp.join(format!("stage-{id}"));
                if fs::create_dir_all(&staging).is_err() {
                    return false;
                }
                let manifest_part = staging.join(manifest::FILE_NAME);
                if !self.fetch(
                    base,
                    &format!("plugins/{id}/{}", manifest::FILE_NAME),
                    &manifest_part,
                ) {
                    return false;
                }
                let Ok(manifest) = Manifest::load(&staging) else {
                    return false;
                };
                let program_part = manifest.program(&staging);
                if let Some(parent) = program_part.parent() {
                    if fs::create_dir_all(parent).is_err() {
                        return false;
                    }
                }
                self.fetch(
                    base,
                    &format!("plugins/{id}/{}", manifest.exec),
                    &program_part,
                ) && copy_dir(&staging, &dest).is_ok()
            }
        }
    }

    fn run_verb(&self, i: usize, verb: &str, quiet: bool) -> Outcome {
        let p = &self.plugins[i];
        match &p.program {
            Some(program) => runner::run(self.ctx, program, &p.id, verb, quiet),
            None => Outcome {
                code: 1,
                results: Default::default(),
            },
        }
    }

    fn add(
        &mut self,
        id: &str,
        name: &str,
        description: &str,
        program: Option<Program>,
        local: bool,
    ) {
        if !valid_id(id) {
            self.ctx.warn(format!(
                "Ignoring plugin '{id}': ids are lower case letters, digits, - and _."
            ));
            return;
        }

        let plugin = Plugin {
            id: id.to_owned(),
            name: if name.is_empty() { id } else { name }.to_owned(),
            description: description.to_owned(),
            program,
            local,
            installed: None,
            available: None,
            depends: Vec::new(),
            min_wine: None,
            selected: false,
            resolved: None,
            ok: false,
            result: None,
        };

        // A local plugin with the id of a published one takes its place.
        match self.index_of(id) {
            Some(i) => self.plugins[i] = plugin,
            None => self.plugins.push(plugin),
        }
    }

    /// Published plugins from plugins/index, then the user's own from
    /// plugins/local/ and, for API 1 modules, modules/local/.
    pub fn load_list(&mut self) {
        let ctx = self.ctx;
        let index = ctx.layout.plugins.join("index");

        if !self.stage_index() {
            ctx.warn(if index.is_file() {
                "Unable to fetch the plugin list, using the one from the last run."
            } else {
                "Unable to fetch the plugin list, only local plugins are available."
            });
        }

        for line in fs::read_to_string(&index).unwrap_or_default().lines() {
            let mut fields = line.split('\t');
            let id = fields.next().unwrap_or_default();
            if id.is_empty() || id.starts_with('#') {
                continue;
            }
            let name = fields.next().unwrap_or_default();
            let description = fields.next().unwrap_or_default();
            self.add(id, name, description, self.downloaded(id), false);
        }

        let local_dirs = [
            ctx.layout.plugins.join("local"),
            ctx.layout.modules.join("local"),
        ];

        for dir in sorted_entries(&local_dirs[0]) {
            if !dir.join(manifest::FILE_NAME).is_file() {
                continue;
            }
            let manifest = match Manifest::load(&dir) {
                Ok(manifest) => manifest,
                Err(err) => {
                    ctx.warn(format!("Ignoring local plugin {}: {err:#}", dir.display()));
                    continue;
                }
            };
            if dir.file_name().and_then(|n| n.to_str()) != Some(manifest.id.as_str()) {
                ctx.warn(format!(
                    "Ignoring local plugin {}: its id '{}' does not match the directory name.",
                    dir.display(),
                    manifest.id
                ));
                continue;
            }
            let (id, name, description) = (
                manifest.id.clone(),
                manifest.name.clone(),
                manifest.description.clone(),
            );
            self.add(
                &id,
                &name,
                &description,
                Some(Program::Api2 { dir, manifest }),
                true,
            );
        }

        for file in local_dirs.iter().flat_map(|dir| sorted_entries(dir)) {
            if !file.is_file() || file.extension().is_none_or(|e| e != "sh") {
                continue;
            }
            let Some(id) = file.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let program = Program::Api1 { file: file.clone() };
            let meta = runner::run(ctx, &program, id, "meta", true);
            if meta.code != 0 {
                ctx.warn(format!(
                    "Ignoring local module {}: its meta verb failed, see {}",
                    file.display(),
                    self.install_log()
                ));
                continue;
            }
            let name = meta.get("name").unwrap_or_default();
            let description = meta.get("description").unwrap_or_default();
            self.add(id, &name, &description, Some(program), true);
        }
    }

    /// Plugins fetched on an earlier run are refreshed, including ones an
    /// older installer fetched as API 1 modules. An install from before
    /// either has none, so the plugins it could contain are fetched, and
    /// those that turn out not to be installed are dropped again.
    pub fn refresh(&mut self) {
        let ctx = self.ctx;
        let mut have_any = false;
        let mut probed = Vec::new();

        for i in 0..self.plugins.len() {
            let p = &self.plugins[i];
            if p.local || (p.program.is_none() && !self.legacy_file(&p.id).is_file()) {
                continue;
            }
            have_any = true;
            let id = p.id.clone();
            if !self.stage(&id) {
                ctx.warn(format!(
                    "Unable to update the {} plugin, using the one from the last run.",
                    self.plugins[i].name
                ));
            }
            self.plugins[i].program = self.downloaded(&id);
        }

        if !have_any && ctx.layout.pfx.join("drive_c").is_dir() {
            for id in LEGACY_PLUGINS {
                if let Some(i) = self.index_of(id) {
                    if self.stage(id) {
                        self.plugins[i].program = self.downloaded(id);
                        probed.push(i);
                    }
                }
            }
        }

        self.query_statuses();

        for i in probed {
            let dir = self.plugin_dir(&self.plugins[i].id);
            let from_clone = matches!(&self.source, Source::Clone(src)
                if same_file(&src.join("plugins").join(&self.plugins[i].id), &dir));
            if self.plugins[i].installed.is_none() && !from_clone {
                let _ = fs::remove_dir_all(&dir);
                self.plugins[i].program = None;
            }
        }
    }

    fn query_statuses(&mut self) {
        self.ctx.info("Checking installed plugins...");

        for i in 0..self.plugins.len() {
            if self.plugins[i].program.is_none() {
                continue;
            }
            let status = self.run_verb(i, "status", true);
            if status.code != 0 {
                self.ctx.warn(format!(
                    "Unable to check {} (exit {}), see {}",
                    self.plugins[i].name,
                    status.code,
                    self.install_log()
                ));
                continue;
            }
            self.plugins[i].installed = status.get("installed");
            self.plugins[i].available = status.get("available");
        }
    }

    /// `requested` picks exactly what it names. Otherwise what is installed
    /// starts selected, and an interactive run gets a menu to change that.
    pub fn select(&mut self, requested: Option<&str>) -> Result<()> {
        if let Some(requested) = requested {
            if requested == "none" {
                return Ok(());
            }
            for id in split_list(requested) {
                let Some(i) = self.index_of(&id) else {
                    let known: Vec<&str> = self.plugins.iter().map(|p| p.id.as_str()).collect();
                    bail!(
                        "Unknown plugin '{id}'. Available: {}",
                        if known.is_empty() {
                            "none".to_owned()
                        } else {
                            known.join(" ")
                        }
                    );
                };
                self.plugins[i].selected = true;
            }
            return Ok(());
        }

        for p in &mut self.plugins {
            p.selected = p.installed.is_some();
        }

        if !self.ctx.unattended && !self.plugins.is_empty() {
            let items: Vec<SelectItem> = self
                .plugins
                .iter()
                .map(|p| SelectItem {
                    label: if p.local {
                        format!("{} (local)", p.name)
                    } else {
                        p.name.clone()
                    },
                    status: status_text(p.installed.as_deref(), p.available.as_deref()),
                    description: p.description.clone(),
                })
                .collect();
            let selected = self.plugins.iter().map(|p| p.selected).collect();
            let selected = self
                .ctx
                .ui
                .select("Programs to install or update:", &items, selected);
            for (p, picked) in self.plugins.iter_mut().zip(selected) {
                p.selected = picked;
            }
        }
        Ok(())
    }

    /// Fetches a picked plugin if this is its first run and reads what it
    /// declares about itself.
    fn prepare(&mut self, i: usize) -> bool {
        let id = self.plugins[i].id.clone();

        if self.plugins[i].program.is_none() {
            if self.stage(&id) {
                self.plugins[i].program = self.downloaded(&id);
            }
            if self.plugins[i].program.is_none() {
                self.plugins[i].result = Some(format!("failed: unable to download plugins/{id}"));
                return false;
            }
        }

        let (declared, api, depends, min_wine) = match self.plugins[i].program.clone() {
            Some(Program::Api2 { manifest, .. }) => (
                manifest.id,
                Some(manifest.api),
                manifest.depends,
                manifest.min_wine.filter(|v| !v.is_empty()),
            ),
            Some(Program::Api1 { .. }) => {
                let meta = self.run_verb(i, "meta", true);
                if meta.code != 0 {
                    self.plugins[i].result = Some(format!(
                        "failed: its meta verb failed, see {}",
                        self.install_log()
                    ));
                    return false;
                }
                (
                    meta.get("id").unwrap_or_default(),
                    meta.get("api").and_then(|a| a.parse().ok()),
                    split_list(&meta.get("depends").unwrap_or_default()),
                    meta.get("min_wine"),
                )
            }
            None => return false,
        };

        let p = &mut self.plugins[i];
        if declared != id {
            p.result = Some(format!("failed: it declares id '{declared}'"));
            return false;
        }
        if !api.is_some_and(|api| api <= API) {
            p.result = Some("skipped: needs a newer lsu".to_owned());
            return false;
        }

        p.depends = depends;
        p.min_wine = min_wine;
        true
    }

    /// Depth first, so each plugin lands in the install order after what it
    /// depends on. False when it cannot be installed, which its dependents
    /// inherit.
    fn resolve_one(&mut self, i: usize) -> bool {
        match self.plugins[i].resolved {
            Some(Resolved::Ok) => return true,
            Some(Resolved::Failed) => return false,
            Some(Resolved::Visiting) => {
                self.ctx.ui.message(
                    Level::Error,
                    &format!("Plugin dependency loop through {}.", self.plugins[i].name),
                );
                return false;
            }
            None => {}
        }

        self.plugins[i].resolved = Some(Resolved::Visiting);

        if !self.prepare(i) {
            self.plugins[i].resolved = Some(Resolved::Failed);
            return false;
        }

        for dep in self.plugins[i].depends.clone() {
            let dep_index = self.index_of(&dep);
            if dep_index.is_none() {
                self.ctx.ui.message(
                    Level::Error,
                    &format!(
                        "{} depends on '{dep}', which is not a known plugin.",
                        self.plugins[i].name
                    ),
                );
            }
            if !dep_index.is_some_and(|d| self.resolve_one(d)) {
                let dep_name = dep_index.map_or(dep, |d| self.plugins[d].name.clone());
                let p = &mut self.plugins[i];
                p.result
                    .get_or_insert_with(|| format!("skipped: needs {dep_name}"));
                p.resolved = Some(Resolved::Failed);
                return false;
            }
        }

        let p = &mut self.plugins[i];
        p.resolved = Some(Resolved::Ok);
        p.selected = true;
        self.order.push(i);
        true
    }

    pub fn resolve(&mut self) {
        for i in 0..self.plugins.len() {
            if self.plugins[i].selected && !self.resolve_one(i) {
                self.plugins[i].selected = false;
            }
        }
    }

    /// Checked against the Wine about to be installed, so a plugin that needs
    /// a newer one can still have it this run: on the release channel the user
    /// is offered the prerelease channel when that would do.
    pub fn check_wine_requirements(&mut self, wine: &mut Wine) -> Result<()> {
        let ctx = self.ctx;

        for i in self.order.clone() {
            let Some(min) = self.plugins[i].min_wine.clone() else {
                continue;
            };
            let Some(target) = wine.target_version().or_else(|| wine.installed_version()) else {
                continue;
            };
            if version::at_least(&target, &min) != Some(false) {
                continue;
            }

            let name = self.plugins[i].name.clone();
            ctx.warn(format!(
                "{name} needs Wine {min} or newer, and this run would install {target}."
            ));

            if !ctx.unattended
                && !wine.settings.pinned()
                && wine.settings.wine_channel == Channel::Release
            {
                if let Some(pre) = wine.prerelease_tag() {
                    if version::at_least(&pre, &min) == Some(true)
                        && ctx
                            .ui
                            .confirm(&format!("Switch to the prerelease channel ({pre})?"), true)
                    {
                        wine.set_channel(Channel::Prerelease)?;
                        continue;
                    }
                }
            }

            ctx.warn(format!("Skipping {name}."));
            let p = &mut self.plugins[i];
            p.result = Some(format!("skipped: needs Wine {min} or newer"));
            p.selected = false;
        }
        Ok(())
    }

    /// Installs the selected plugins. One whose dependency did not end up
    /// installed is skipped.
    pub fn run(&mut self) {
        for i in self.order.clone() {
            if !self.plugins[i].selected {
                continue;
            }

            let blocked = self.plugins[i]
                .depends
                .iter()
                .filter_map(|dep| self.index_of(dep))
                .find(|&d| !self.plugins[d].ok);
            if let Some(d) = blocked {
                self.plugins[i].result = Some(format!("skipped: needs {}", self.plugins[d].name));
                continue;
            }

            self.ctx
                .ui
                .message(Level::Heading, &format!("== {} ==", self.plugins[i].name));
            let outcome = self.run_verb(i, "install", false);

            let version = outcome.get("version");
            let message = outcome.get("message");
            let p = &mut self.plugins[i];
            let previous = p.installed.clone();

            p.result = Some(match outcome.code {
                0 => {
                    p.ok = true;
                    match (&previous, &version) {
                        (None, v) => format!("installed {}", v.as_deref().unwrap_or_default()),
                        (Some(p), Some(v)) if p != v => format!("updated {p} -> {v}"),
                        (Some(p), v) => format!("reinstalled {}", v.as_deref().unwrap_or(p)),
                    }
                }
                EXIT_SKIP => match previous {
                    Some(previous) => {
                        p.ok = true;
                        format!("skipped, {previous} installed")
                    }
                    None => "skipped".to_owned(),
                },
                EXIT_UNSUPPORTED => "skipped: the plugin cannot install".to_owned(),
                EXIT_UNMET => format!(
                    "skipped: {}",
                    message.as_deref().unwrap_or("a requirement is not met")
                ),
                _ => {
                    self.failed = true;
                    match message {
                        Some(message) => format!("failed: {message}"),
                        None => "failed".to_owned(),
                    }
                }
            });
        }
    }

    /// Every downloaded plugin gets to repair what cannot wait for an update.
    pub fn fixup(&self) {
        for (i, p) in self.plugins.iter().enumerate() {
            if p.program.is_none() {
                continue;
            }
            let outcome = self.run_verb(i, "fixup", false);
            if ![0, EXIT_SKIP, EXIT_UNSUPPORTED].contains(&outcome.code) {
                self.ctx.warn(format!(
                    "{} could not repair its launchers (exit {}), see {}",
                    p.name,
                    outcome.code,
                    self.install_log()
                ));
            }
        }
    }

    pub fn summary(&self) -> Vec<SummaryRow> {
        self.plugins
            .iter()
            .filter_map(|p| {
                let text = p.result.clone()?;
                let level = if text.starts_with("failed") {
                    Level::Error
                } else if text.starts_with("skipped") {
                    Level::Warn
                } else {
                    Level::Success
                };
                Some(SummaryRow {
                    name: p.name.clone(),
                    text,
                    level,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids() {
        assert!(valid_id("simhub"));
        assert!(valid_id("7z-extra_2"));
        assert!(!valid_id("-x"));
        assert!(!valid_id("SimHub"));
        assert!(!valid_id(""));
    }

    #[test]
    fn status_wording() {
        assert_eq!(status_text(None, Some("2")), "not installed");
        assert_eq!(status_text(Some("1"), None), "1 installed");
        assert_eq!(status_text(Some("1"), Some("1")), "1, up to date");
        assert_eq!(
            status_text(Some("1"), Some("2")),
            "1 installed, 2 available"
        );
    }

    #[test]
    fn lists_split_on_commas_and_spaces() {
        assert_eq!(split_list("a, b c"), ["a", "b", "c"]);
        assert!(split_list("").is_empty());
    }
}
