//! Host for API 1 modules: one bash script per program, run as
//! `<id>.sh <verb>`, reporting through its exit status and `key=value` lines
//! in a results file. modules/example.sh documents the contract.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};

use crate::context::Ctx;
use crate::frontend::{Level, SelectItem, SummaryRow};
use crate::layout::same_file;
use crate::settings::Channel;
use crate::wine::Wine;
use crate::{net, version};

/// The newest module API this host speaks.
const API: u32 = 1;

/// What an install from before modules existed could have put in the prefix.
const LEGACY_MODULES: &[&str] = &["simhub", "crewchief", "pithouse"];

const EXIT_SKIP: i32 = 2;
const EXIT_UNSUPPORTED: i32 = 3;
const EXIT_UNMET: i32 = 4;

/// Where published modules come from.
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
struct Module {
    id: String,
    name: String,
    description: String,
    file: PathBuf,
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

struct Outcome {
    code: i32,
    results: HashMap<String, String>,
}

impl Outcome {
    fn get(&self, key: &str) -> Option<String> {
        self.results.get(key).filter(|v| !v.is_empty()).cloned()
    }
}

pub struct Modules<'a> {
    ctx: &'a Ctx<'a>,
    source: Source,
    mods: Vec<Module>,
    /// Install order, dependencies first.
    order: Vec<usize>,
    pub failed: bool,
}

fn valid_id(id: &str) -> bool {
    let ok = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    id.bytes().next().is_some_and(ok) && id.bytes().all(|b| ok(b) || b == b'-' || b == b'_')
}

/// The last value written for a key wins.
fn parse_results(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|line| line.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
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

impl<'a> Modules<'a> {
    pub fn new(ctx: &'a Ctx<'a>, source: Source) -> Self {
        Self {
            ctx,
            source,
            mods: Vec::new(),
            order: Vec::new(),
            failed: false,
        }
    }

    fn index_of(&self, id: &str) -> Option<usize> {
        self.mods.iter().position(|m| m.id == id)
    }

    fn install_log(&self) -> String {
        self.ctx.layout.install_log().display().to_string()
    }

    /// Brings a file under modules/ into the install directory. A failed
    /// download leaves any existing copy in place.
    fn stage(&self, rel: &str) -> bool {
        let dest = self.ctx.layout.target.join(rel);
        if let Some(dir) = dest.parent() {
            if fs::create_dir_all(dir).is_err() {
                return false;
            }
        }

        match &self.source {
            Source::Clone(dir) => {
                let src = dir.join(rel);
                src.is_file() && (same_file(&src, &dest) || fs::copy(&src, &dest).is_ok())
            }
            Source::Remote(base) => {
                let part = dest.with_extension("part");
                let fetched = net::download(&format!("{base}/{rel}"), &part).is_ok()
                    && fs::rename(&part, &dest).is_ok();
                if !fetched {
                    let _ = fs::remove_file(&part);
                }
                fetched
            }
        }
    }

    /// Runs one verb of a module with the environment the contract promises.
    /// Bash itself exits 2 on a syntax error, so 2, 3 and 4 only count when
    /// the helper that exits with them also recorded its status.
    fn run_verb(&self, file: &Path, id: &str, verb: &str, quiet: bool) -> Outcome {
        let ctx = self.ctx;
        let results = ctx.tmp.join(format!("module-{id}-{verb}.results"));
        let _ = fs::write(&results, "");

        let mut cmd = ctx.cmd("bash");
        cmd.arg(file)
            .arg(verb)
            .env("LSU_LIB", ctx.layout.common_lib())
            .env("LSU_TARGET_DIR", &ctx.layout.target)
            .env("LSU_BINDIR", &ctx.layout.bin)
            .env("LSU_VARDIR", &ctx.layout.var)
            .env("LSU_LOGDIR", &ctx.layout.log)
            .env("LSU_RESULT_FILE", &results)
            .env("UNATTENDED", if ctx.unattended { "1" } else { "0" })
            .env("DEBUG", if ctx.debug { "1" } else { "0" });

        // meta and status are meant to be quiet, so what they print is logged.
        if quiet {
            if let Ok(log) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(ctx.layout.install_log())
            {
                if let Ok(clone) = log.try_clone() {
                    cmd.stdout(clone).stderr(log);
                }
            }
        }

        let mut code = cmd.status().ok().and_then(|s| s.code()).unwrap_or(1);
        let results = parse_results(&fs::read_to_string(&results).unwrap_or_default());

        let expected = match code {
            EXIT_SKIP => Some("skipped"),
            EXIT_UNSUPPORTED => Some("unsupported"),
            EXIT_UNMET => Some("unmet"),
            _ => None,
        };
        if expected.is_some() && results.get("status").map(String::as_str) != expected {
            code = 1;
        }

        Outcome { code, results }
    }

    fn query(&self, i: usize, verb: &str) -> Outcome {
        let m = &self.mods[i];
        self.run_verb(&m.file, &m.id, verb, true)
    }

    fn add(&mut self, id: &str, name: &str, description: &str, file: PathBuf, local: bool) {
        if !valid_id(id) {
            self.ctx.warn(format!(
                "Ignoring module '{id}': ids are lower case letters, digits, - and _."
            ));
            return;
        }

        let module = Module {
            id: id.to_owned(),
            name: if name.is_empty() { id } else { name }.to_owned(),
            description: description.to_owned(),
            file,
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

        // A local module with the id of a published one takes its place.
        match self.index_of(id) {
            Some(i) => self.mods[i] = module,
            None => self.mods.push(module),
        }
    }

    /// Published modules from modules/index, then the user's own from
    /// modules/local/.
    pub fn load_list(&mut self) {
        let ctx = self.ctx;
        let modules_dir = &ctx.layout.modules;
        let index = modules_dir.join("index");

        if !self.stage("modules/index") {
            ctx.warn(if index.is_file() {
                "Unable to fetch the module list, using the one from the last run."
            } else {
                "Unable to fetch the module list, only local modules are available."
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
            let file = modules_dir.join(format!("{id}.sh"));
            self.add(id, name, description, file, false);
        }

        let mut local: Vec<PathBuf> = fs::read_dir(modules_dir.join("local"))
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "sh"))
            .collect();
        local.sort();

        for file in local {
            let Some(id) = file.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let meta = self.run_verb(&file, id, "meta", true);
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
            self.add(id, &name, &description, file.clone(), true);
        }
    }

    /// Modules fetched on an earlier run are refreshed. The first run after
    /// the switch to modules has none yet, so it fetches the ones the old
    /// installer handled, keeps those that turn out to be installed, and
    /// drops the rest.
    pub fn refresh(&mut self) {
        let ctx = self.ctx;
        let mut have_any = false;
        let mut probed = Vec::new();

        for m in &self.mods {
            if m.local || !m.file.is_file() {
                continue;
            }
            have_any = true;
            if !self.stage(&format!("modules/{}.sh", m.id)) {
                ctx.warn(format!(
                    "Unable to update the {} module, using the one from the last run.",
                    m.name
                ));
            }
        }

        if !have_any && ctx.layout.pfx.join("drive_c").is_dir() {
            for id in LEGACY_MODULES {
                if let Some(i) = self.index_of(id) {
                    if self.stage(&format!("modules/{id}.sh")) {
                        probed.push(i);
                    }
                }
            }
        }

        self.query_statuses();

        for i in probed {
            let m = &self.mods[i];
            let from_clone = matches!(&self.source, Source::Clone(dir)
                if same_file(&dir.join(format!("modules/{}.sh", m.id)), &m.file));
            if m.installed.is_none() && !from_clone {
                let _ = fs::remove_file(&m.file);
            }
        }
    }

    fn query_statuses(&mut self) {
        self.ctx.info("Checking installed modules...");

        for i in 0..self.mods.len() {
            if !self.mods[i].file.is_file() {
                continue;
            }
            let status = self.query(i, "status");
            if status.code != 0 {
                self.ctx.warn(format!(
                    "Unable to check {} (exit {}), see {}",
                    self.mods[i].name,
                    status.code,
                    self.install_log()
                ));
                continue;
            }
            self.mods[i].installed = status.get("installed");
            self.mods[i].available = status.get("available");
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
                    let known: Vec<&str> = self.mods.iter().map(|m| m.id.as_str()).collect();
                    bail!(
                        "Unknown module '{id}'. Available: {}",
                        if known.is_empty() {
                            "none".to_owned()
                        } else {
                            known.join(" ")
                        }
                    );
                };
                self.mods[i].selected = true;
            }
            return Ok(());
        }

        for m in &mut self.mods {
            m.selected = m.installed.is_some();
        }

        if !self.ctx.unattended && !self.mods.is_empty() {
            let items: Vec<SelectItem> = self
                .mods
                .iter()
                .map(|m| SelectItem {
                    label: if m.local {
                        format!("{} (local)", m.name)
                    } else {
                        m.name.clone()
                    },
                    status: status_text(m.installed.as_deref(), m.available.as_deref()),
                    description: m.description.clone(),
                })
                .collect();
            let selected = self.mods.iter().map(|m| m.selected).collect();
            let selected = self
                .ctx
                .ui
                .select("Programs to install or update:", &items, selected);
            for (m, picked) in self.mods.iter_mut().zip(selected) {
                m.selected = picked;
            }
        }
        Ok(())
    }

    /// Fetches a picked module if this is its first run and reads its meta.
    fn prepare(&mut self, i: usize) -> bool {
        let id = self.mods[i].id.clone();

        if !self.mods[i].file.is_file() && !self.stage(&format!("modules/{id}.sh")) {
            self.mods[i].result = Some(format!("failed: unable to download modules/{id}.sh"));
            return false;
        }

        let meta = self.query(i, "meta");
        let log = self.install_log();
        let m = &mut self.mods[i];

        if meta.code != 0 {
            m.result = Some(format!("failed: its meta verb failed, see {log}"));
            return false;
        }

        let declared = meta.get("id").unwrap_or_default();
        if declared != id {
            m.result = Some(format!(
                "failed: {} declares id '{declared}'",
                m.file.display()
            ));
            return false;
        }

        let api = meta.get("api").and_then(|a| a.parse::<u32>().ok());
        if !api.is_some_and(|api| api <= API) {
            m.result = Some("skipped: needs a newer installer".to_owned());
            return false;
        }

        m.depends = split_list(&meta.get("depends").unwrap_or_default());
        m.min_wine = meta.get("min_wine");
        true
    }

    /// Depth first, so each module lands in the install order after what it
    /// depends on. False when it cannot be installed, which its dependents
    /// inherit.
    fn resolve_one(&mut self, i: usize) -> bool {
        match self.mods[i].resolved {
            Some(Resolved::Ok) => return true,
            Some(Resolved::Failed) => return false,
            Some(Resolved::Visiting) => {
                self.ctx.ui.message(
                    Level::Error,
                    &format!("Module dependency loop through {}.", self.mods[i].name),
                );
                return false;
            }
            None => {}
        }

        self.mods[i].resolved = Some(Resolved::Visiting);

        if !self.prepare(i) {
            self.mods[i].resolved = Some(Resolved::Failed);
            return false;
        }

        for dep in self.mods[i].depends.clone() {
            let dep_index = self.index_of(&dep);
            if dep_index.is_none() {
                self.ctx.ui.message(
                    Level::Error,
                    &format!(
                        "{} depends on '{dep}', which is not a known module.",
                        self.mods[i].name
                    ),
                );
            }
            if !dep_index.is_some_and(|d| self.resolve_one(d)) {
                let dep_name = dep_index.map_or(dep, |d| self.mods[d].name.clone());
                let m = &mut self.mods[i];
                m.result
                    .get_or_insert_with(|| format!("skipped: needs {dep_name}"));
                m.resolved = Some(Resolved::Failed);
                return false;
            }
        }

        let m = &mut self.mods[i];
        m.resolved = Some(Resolved::Ok);
        m.selected = true;
        self.order.push(i);
        true
    }

    pub fn resolve(&mut self) {
        for i in 0..self.mods.len() {
            if self.mods[i].selected && !self.resolve_one(i) {
                self.mods[i].selected = false;
            }
        }
    }

    /// Checked against the Wine about to be installed, so a module that needs
    /// a newer one can still have it this run: on the release channel the user
    /// is offered the prerelease channel when that would do.
    pub fn check_wine_requirements(&mut self, wine: &mut Wine) -> Result<()> {
        let ctx = self.ctx;

        for i in self.order.clone() {
            let Some(min) = self.mods[i].min_wine.clone() else {
                continue;
            };
            let Some(target) = wine.target_version().or_else(|| wine.installed_version()) else {
                continue;
            };
            if version::at_least(&target, &min) != Some(false) {
                continue;
            }

            let name = self.mods[i].name.clone();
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
            let m = &mut self.mods[i];
            m.result = Some(format!("skipped: needs Wine {min} or newer"));
            m.selected = false;
        }
        Ok(())
    }

    /// Installs the selected modules. One whose dependency did not end up
    /// installed is skipped.
    pub fn run(&mut self) {
        for i in self.order.clone() {
            if !self.mods[i].selected {
                continue;
            }

            let blocked = self.mods[i]
                .depends
                .iter()
                .filter_map(|dep| self.index_of(dep))
                .find(|&d| !self.mods[d].ok);
            if let Some(d) = blocked {
                self.mods[i].result = Some(format!("skipped: needs {}", self.mods[d].name));
                continue;
            }

            let m = &self.mods[i];
            self.ctx
                .ui
                .message(Level::Heading, &format!("== {} ==", m.name));
            let outcome = self.run_verb(&m.file, &m.id, "install", false);

            let previous = m.installed.clone();
            let version = outcome.get("version");
            let message = outcome.get("message");
            let m = &mut self.mods[i];

            m.result = Some(match outcome.code {
                0 => {
                    m.ok = true;
                    match (&previous, &version) {
                        (None, v) => format!("installed {}", v.as_deref().unwrap_or_default()),
                        (Some(p), Some(v)) if p != v => format!("updated {p} -> {v}"),
                        (Some(p), v) => format!("reinstalled {}", v.as_deref().unwrap_or(p)),
                    }
                }
                EXIT_SKIP => match previous {
                    Some(p) => {
                        m.ok = true;
                        format!("skipped, {p} installed")
                    }
                    None => "skipped".to_owned(),
                },
                EXIT_UNSUPPORTED => "skipped: the module cannot install".to_owned(),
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

    /// Every downloaded module gets to repair what cannot wait for an update.
    pub fn fixup(&self) {
        for m in &self.mods {
            if !m.file.is_file() {
                continue;
            }
            let outcome = self.run_verb(&m.file, &m.id, "fixup", false);
            if ![0, EXIT_SKIP, EXIT_UNSUPPORTED].contains(&outcome.code) {
                self.ctx.warn(format!(
                    "{} could not repair its launchers (exit {}), see {}",
                    m.name,
                    outcome.code,
                    self.install_log()
                ));
            }
        }
    }

    pub fn summary(&self) -> Vec<SummaryRow> {
        self.mods
            .iter()
            .filter_map(|m| {
                let text = m.result.clone()?;
                let level = if text.starts_with("failed") {
                    Level::Error
                } else if text.starts_with("skipped") {
                    Level::Warn
                } else {
                    Level::Success
                };
                Some(SummaryRow {
                    name: m.name.clone(),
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
    fn results_last_value_wins() {
        let r = parse_results("status=skipped\nmessage=a=b\nstatus=failed\njunk\n");
        assert_eq!(r["status"], "failed");
        assert_eq!(r["message"], "a=b");
        assert_eq!(r.len(), 2);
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
