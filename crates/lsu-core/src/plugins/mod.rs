//! Plugins: one per program lsu can install. A plugin is a directory holding
//! plugin.toml and the program it names, which talks to lsu over the protocol
//! in [`protocol`]. plugins/example/ documents the contract.
//!
//! [`registry`] lists the published ones, [`source`] fetches one from
//! wherever it lives, and [`record`] keeps track of what an install holds.

pub mod manifest;
pub mod protocol;
pub mod record;
pub mod registry;
pub mod runner;
pub mod source;

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context as _, Result};

use self::manifest::{Dependency, Kind, Manifest};
use self::record::{Installed, Name, Record, Requested};
use self::registry::Registry;
pub use self::registry::Source;
use self::runner::{Outcome, Program, EXIT_SKIP, EXIT_UNMET, EXIT_UNSUPPORTED};
use self::source::{Identity, Location, PluginSource};
use crate::context::Ctx;
use crate::frontend::{Level, SummaryRow};
use crate::settings::Channel;
use crate::wine::{self, Wine};
use crate::{launchers, prefix, version};

/// The newest plugin API this host speaks.
const API: u32 = 2;

/// What an install from before plugins existed could have put in the prefix.
const LEGACY_PLUGINS: &[&str] = &["simhub", "crewchief", "pithouse"];

/// What `lsu do` runs for any plugin. Installing, updating and removing go
/// through `lsu plugin`, which also handles dependencies and launchers.
const BUILTIN_ACTIONS: &[(&str, &str)] = &[
    ("status", "Show the installed and available versions"),
    ("fixup", "Repair the install without updating it"),
];

/// When to fetch the plugin list before reading it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refresh {
    Always,
    /// Only when the install has no copy, or the user named a file.
    IfMissing,
    Never,
}

pub struct Plugins<'a> {
    ctx: &'a Ctx<'a>,
    registry: Registry,
    record: Record,
    /// What happened to each plugin this run, for the summary.
    results: Vec<(String, String)>,
    pub failed: bool,
}

/// One plugin to fetch and install.
struct Request {
    source: PluginSource,
    requested: Requested,
    link: bool,
    pinned: bool,
    /// The id the fetched plugin must declare.
    expect_id: Option<String>,
    /// The installed plugin this takes the place of.
    replaces: Option<Identity>,
    /// Run the install step even when the plugin reports itself current.
    force_install: bool,
}

fn status_text(installed: Option<&str>, available: Option<&str>) -> String {
    match (installed, available) {
        (None, _) => "not installed".to_owned(),
        (Some(i), None) => format!("{i} installed"),
        (Some(i), Some(a)) if i == a => format!("{i}, up to date"),
        (Some(i), Some(a)) => format!("{i} installed, {a} available"),
    }
}

/// Removes a fetched copy, which is a folder or a link to one.
fn remove_copy(path: &Path) {
    let _ = if path.is_symlink() {
        fs::remove_file(path)
    } else {
        fs::remove_dir_all(path)
    };
}

impl<'a> Plugins<'a> {
    /// Reads the plugin list and the record of what is installed.
    pub fn open(ctx: &'a Ctx<'a>, source: Source, refresh: Refresh) -> Result<Self> {
        let cached = ctx.layout.plugins.join(registry::FILE_NAME);
        let fetch = match refresh {
            Refresh::Always => true,
            Refresh::IfMissing => matches!(source, Source::File(_)) || !cached.is_file(),
            Refresh::Never => false,
        };
        if fetch && !source.stage(ctx) {
            ctx.warn(if cached.is_file() {
                "Unable to fetch the plugin list, using the one from the last run."
            } else {
                "Unable to fetch the plugin list, so plugins can only be added by their source."
            });
        }

        let (registry, problems) = Registry::load(&ctx.layout.plugins);
        for problem in problems {
            ctx.warn(problem);
        }
        Ok(Self {
            ctx,
            registry,
            record: Record::load(&ctx.layout.plugins)?,
            results: Vec::new(),
            failed: false,
        })
    }

    fn install_log(&self) -> String {
        self.ctx.layout.install_log().display().to_string()
    }

    fn folder(&self, identity: &Identity) -> PathBuf {
        self.ctx.layout.plugins.join(identity.folder_name())
    }

    fn program(&self, identity: &Identity) -> Result<Program> {
        let dir = self.folder(identity);
        let manifest = Manifest::load(&dir)?;
        Ok(Program { dir, manifest })
    }

    fn registry_origin(&self, id: &str) -> Option<String> {
        self.registry.get(id).map(|entry| entry.source.origin())
    }

    /// The installed plugin the user means by `name`.
    fn find(&self, name: &Name) -> Result<Option<usize>> {
        self.record
            .find(name, self.registry_origin(&name.id).as_deref())
    }

    fn require(&self, text: &str) -> Result<usize> {
        let name = Name::parse(text);
        if let Some(i) = self.find(&name)? {
            return Ok(i);
        }
        if self.registry.get(&name.id).is_some() {
            bail!(
                "The {} plugin is not installed. Run `lsu plugin add {}` first.",
                name.id,
                name.id
            );
        }
        let installed: Vec<&str> = self.record.plugins.iter().map(|p| p.id.as_str()).collect();
        bail!(
            "No installed plugin is called '{text}'. Installed: {}",
            if installed.is_empty() {
                "none".to_owned()
            } else {
                installed.join(" ")
            }
        );
    }

    fn note(&mut self, name: &str, text: impl Into<String>) {
        self.results.push((name.to_owned(), text.into()));
    }

    /// Fetches `request.source` into a scratch folder and reads its manifest.
    /// A plugin that is already installed falls back to the copy it has.
    fn fetch(&self, request: &Request) -> Result<(Option<tempfile::TempDir>, Program)> {
        let existing = request
            .replaces
            .as_ref()
            .map(|identity| self.folder(identity));
        let moving = request.replaces.as_ref().is_some_and(|current| {
            current.origin != request.source.origin()
                || current.reference != request.source.reference.clone().unwrap_or_default()
        });
        // A linked copy is the source folder itself.
        if let Some(dir) = existing.as_ref().filter(|_| request.link) {
            if dir.is_symlink() && dir.exists() {
                let manifest = Manifest::load(dir)?;
                return Ok((
                    None,
                    Program {
                        dir: dir.clone(),
                        manifest,
                    },
                ));
            }
        }

        fs::create_dir_all(&self.ctx.layout.plugins)?;
        let scratch = tempfile::Builder::new()
            .prefix(".fetch.")
            .tempdir_in(&self.ctx.layout.plugins)?;
        let dir = scratch.path().join("plugin");
        let fetched = request
            .source
            .fetch(self.ctx, &dir, request.link)
            .and_then(|()| Manifest::load(&dir));

        match (fetched, existing) {
            (Ok(manifest), _) => Ok((Some(scratch), Program { dir, manifest })),
            // Only the same plugin can stand in: one being moved to another
            // branch or tag has to be fetched.
            (Err(err), Some(dir)) if dir.exists() && !moving => {
                self.ctx.warn(format!(
                    "Unable to fetch {} ({err:#}), using the copy from the last run.",
                    request.source
                ));
                let manifest = Manifest::load(&dir)?;
                Ok((None, Program { dir, manifest }))
            }
            (Err(err), _) => Err(err.context(format!("Unable to fetch {}", request.source))),
        }
    }

    /// Makes sure everything `manifest` depends on is installed, and returns
    /// their identities.
    fn dependencies(
        &mut self,
        manifest: &Manifest,
        stack: &mut Vec<String>,
    ) -> Result<Vec<String>> {
        let mut identities = Vec::new();
        for dependency in manifest.dependencies() {
            let dep = match dependency {
                Dependency::Id(dep) => dep,
                Dependency::Source(source) => bail!(
                    "{} depends on {source}. Dependencies given by their source are not supported yet.",
                    manifest.name
                ),
            };
            if stack.contains(&dep) {
                bail!("Plugin dependency loop through '{dep}'.");
            }

            let name = Name::parse(&dep);
            let identity = match self.find(&name)? {
                Some(i) => self.record.plugins[i].identity(),
                None => {
                    let Some(entry) = self.registry.get(&dep) else {
                        bail!(
                            "{} depends on '{dep}', which is not a known plugin.",
                            manifest.name
                        );
                    };
                    let request = Request {
                        source: entry.source.clone(),
                        requested: Requested::Dependency,
                        link: false,
                        pinned: false,
                        expect_id: Some(dep.clone()),
                        replaces: None,
                        force_install: false,
                    };
                    self.install(request, stack)
                        .with_context(|| format!("{} needs {dep}", manifest.name))?
                }
            };
            identities.push(identity.to_string());
        }
        Ok(identities)
    }

    fn check_min_wine(&self, manifest: &Manifest) -> Result<()> {
        let Some(min) = manifest.min_wine.as_deref().filter(|v| !v.is_empty()) else {
            return Ok(());
        };
        let Some(installed) = wine::installed_version(self.ctx) else {
            return Ok(());
        };
        if version::at_least(&installed, min) == Some(false) {
            bail!(
                "{} needs Wine {min} or newer, and {installed} is installed. Run `lsu install` and choose the prerelease channel, or pin a newer LSU_WINE_VERSION.",
                manifest.name
            );
        }
        Ok(())
    }

    /// Fetches one plugin, installs what it depends on, runs its install
    /// step and records it. An error means it did not end up installed.
    fn install(&mut self, request: Request, stack: &mut Vec<String>) -> Result<Identity> {
        let ctx = self.ctx;
        let (scratch, staged) = self.fetch(&request)?;
        let manifest = staged.manifest.clone();
        let name = manifest.name.clone();

        if let Some(expected) = &request.expect_id {
            if manifest.id != *expected {
                bail!(
                    "{} holds the plugin '{}', not '{expected}'.",
                    request.source,
                    manifest.id
                );
            }
        }
        if manifest.api > API {
            bail!("{name} needs a newer lsu.");
        }
        if manifest.kind == Kind::Library {
            bail!("{name} is a library plugin, which lsu does not support yet.");
        }

        // A plugin that could not be fetched again stays what it was.
        let identity = match (&scratch, &request.replaces) {
            (None, Some(current)) => current.clone(),
            _ => Identity::new(&manifest.id, &request.source),
        };
        let previous = request
            .replaces
            .as_ref()
            .and_then(|current| self.record.position(current))
            .map(|i| self.record.plugins[i].clone());

        let mut clashes = false;
        for other in &self.record.plugins {
            let same = Some(other.identity()) == request.replaces || other.identity() == identity;
            if same || other.id != identity.id {
                continue;
            }
            if other.origin == identity.origin {
                bail!(
                    "{name} is installed from {} at '{}'. Use `lsu plugin update {}#{}` to move it.",
                    other.origin,
                    other.reference,
                    other.id,
                    identity.reference
                );
            }
            clashes = true;
            if previous.is_some() {
                continue;
            }
            ctx.warn(format!(
                "Another installed plugin is called '{}' ({}). Name this one in full: {identity}",
                other.id,
                other.identity()
            ));
        }
        if previous.is_none() && !clashes {
            if let Some(origin) = self.registry_origin(&identity.id) {
                if origin != identity.origin {
                    ctx.warn(format!(
                        "The plugin list also has a plugin called '{}', from {origin}. '{}' alone means that one once it is installed.",
                        identity.id, identity.id
                    ));
                }
            }
        }

        stack.push(manifest.id.clone());
        let depends = self.dependencies(&manifest, stack);
        stack.pop();
        let depends = depends?;
        self.check_min_wine(&manifest)?;

        let dest = self.folder(&identity);
        if scratch.is_some() {
            remove_copy(&dest);
            fs::rename(&staged.dir, &dest)
                .with_context(|| format!("moving {name} into {}", dest.display()))?;
        }
        if let Some(current) = request.replaces.as_ref().filter(|c| **c != identity) {
            remove_copy(&self.folder(current));
            self.record.rename(current, &identity);
        }
        let program = Program {
            dir: dest.clone(),
            manifest,
        };

        prefix::settle_registry(ctx);
        let status = runner::run(ctx, &program, &identity.id, "status", &[], true);
        let (before, available) = (status.get("installed"), status.get("available"));
        let current = before.is_some() && before == available;

        let (kept, text) = if current && !request.force_install {
            (true, status_text(before.as_deref(), available.as_deref()))
        } else {
            ctx.ui.message(Level::Heading, &format!("== {name} =="));
            let outcome = runner::run(ctx, &program, &identity.id, "install", &[], false);
            self.install_result(&outcome, before.as_deref())
        };

        if !kept && previous.is_none() {
            remove_copy(&dest);
            self.note(&name, text.clone());
            bail!("{name} was not installed: {text}");
        }
        self.note(&name, text);

        let user = request.requested == Requested::User
            || previous
                .as_ref()
                .is_some_and(|p| p.requested == Requested::User);
        self.record.upsert(Installed {
            id: identity.id.clone(),
            origin: identity.origin.clone(),
            reference: identity.reference.clone(),
            source: request.source.to_string(),
            kind: program.manifest.kind,
            requested: if user {
                Requested::User
            } else {
                Requested::Dependency
            },
            linked: request.link,
            pinned: request.pinned,
            depends,
        });
        self.record.save()?;
        Ok(identity)
    }

    /// Whether the plugin counts as installed after its install step, and
    /// what to say about it.
    fn install_result(&mut self, outcome: &Outcome, before: Option<&str>) -> (bool, String) {
        let version = outcome.get("version");
        let message = outcome.get("message");
        match outcome.code {
            0 => (
                true,
                match (before, &version) {
                    (None, v) => format!("installed {}", v.as_deref().unwrap_or_default()),
                    (Some(b), Some(v)) if b != v => format!("updated {b} -> {v}"),
                    (Some(b), v) => format!("reinstalled {}", v.as_deref().unwrap_or(b)),
                },
            ),
            EXIT_SKIP => match before {
                Some(before) => (true, format!("skipped, {before} installed")),
                None => (false, "skipped".to_owned()),
            },
            // A plugin need not install anything to be worth having.
            EXIT_UNSUPPORTED => (true, "added, it has no install step".to_owned()),
            EXIT_UNMET => (
                before.is_some(),
                format!(
                    "skipped: {}",
                    message.as_deref().unwrap_or("a requirement is not met")
                ),
            ),
            _ => {
                self.failed = true;
                (
                    before.is_some(),
                    match message {
                        Some(message) => format!("failed: {message}"),
                        None => "failed".to_owned(),
                    },
                )
            }
        }
    }

    /// `lsu plugin add`: a short id from the plugin list, or a source.
    pub fn add(&mut self, spec: &str, link: bool, yes: bool) -> Result<bool> {
        let ctx = self.ctx;
        let name = Name::parse(spec);
        let listed = name.origin.is_none() && manifest::is_name(&name.id);

        let request = if listed {
            let Some(entry) = self.registry.get(&name.id) else {
                bail!(
                    "Unknown plugin '{}'. Available: {}. Anything else is added by its source: a git URL, an archive or a folder.",
                    name.id,
                    self.registry.ids()
                );
            };
            if link {
                bail!("--link is for a plugin added from a folder.");
            }
            if let Some(i) = self.find(&name)? {
                let installed = &self.record.plugins[i];
                if installed.origin == entry.source.origin() {
                    return self.update(&[spec.to_owned()]);
                }
            }
            Request {
                source: match &name.reference {
                    Some(reference) => entry.source.at(Some(reference)),
                    None => entry.source.clone(),
                },
                requested: Requested::User,
                link: false,
                pinned: name.reference.is_some(),
                expect_id: Some(name.id.clone()),
                replaces: None,
                force_install: true,
            }
        } else {
            let source = PluginSource::parse(spec)?;
            if link && !matches!(source.location, Location::Dir(_)) {
                bail!("--link is for a plugin added from a folder.");
            }
            if !yes {
                if ctx.unattended {
                    bail!(
                        "{source} is not in the plugin list. Pass --yes to add it without being asked."
                    );
                }
                ctx.warn(format!(
                    "{source} is not in the plugin list. A plugin runs its own code as you."
                ));
                if !ctx.ui.confirm("Add it?", false) {
                    bail!("Cancelled.");
                }
            }
            Request {
                pinned: source.reference.is_some(),
                source,
                requested: Requested::User,
                link,
                expect_id: None,
                replaces: None,
                force_install: true,
            }
        };

        // Adding what is already installed from the same place updates it.
        let request = self.as_update(request);
        let added = self.install(request, &mut Vec::new());
        self.finish();
        added.map(|_| !self.failed)
    }

    /// Points a request at the installed plugin it would duplicate, if any.
    fn as_update(&self, mut request: Request) -> Request {
        let origin = request.source.origin();
        let reference = request.source.reference.clone().unwrap_or_default();
        let same = self.record.plugins.iter().find(|p| {
            p.origin == origin
                && p.reference == reference
                && request.expect_id.as_ref().is_none_or(|id| *id == p.id)
        });
        if let Some(installed) = same {
            request.replaces = Some(installed.identity());
            request.expect_id = Some(installed.id.clone());
        }
        request
    }

    /// What to fetch to update the plugin at `i`, with `reference` when the
    /// user asked to move it to another branch or tag.
    fn update_request(&self, i: usize, reference: Option<&str>, force: bool) -> Result<Request> {
        let installed = &self.record.plugins[i];
        let recorded = PluginSource::parse(&installed.source)?;
        let moved = reference.filter(|r| *r != installed.reference);

        let (source, pinned) = match moved {
            Some(reference) => {
                if !matches!(recorded.location, Location::Git { .. }) {
                    bail!(
                        "{} was not fetched from a git repository, so it has no branch or tag to move to.",
                        installed.id
                    );
                }
                (recorded.at(Some(reference)), true)
            }
            // What the plugin list names is followed, a pinned tag included.
            None => match self.registry.get(&installed.id) {
                Some(entry) if !installed.pinned && entry.source.origin() == installed.origin => {
                    (entry.source.clone(), false)
                }
                _ => (recorded, installed.pinned),
            },
        };

        Ok(Request {
            source,
            requested: installed.requested,
            link: installed.linked,
            pinned,
            expect_id: Some(installed.id.clone()),
            replaces: Some(installed.identity()),
            force_install: force,
        })
    }

    /// Fetches and installs again, leaving out plugins that report
    /// themselves current unless `force`.
    fn update_one(&mut self, identity: &Identity, reference: Option<&str>, force: bool) {
        let Some(i) = self.record.position(identity) else {
            // Already handled as a dependency that moved.
            return;
        };
        let updated = self
            .update_request(i, reference, force)
            .and_then(|request| self.install(request, &mut Vec::new()));
        if let Err(err) = updated {
            self.failed = true;
            self.ctx.ui.message(Level::Error, &format!("{err:#}"));
            self.note(&identity.id, format!("failed: {err:#}"));
        }
    }

    fn update_each(&mut self, names: &[String]) -> Result<()> {
        if names.is_empty() {
            let all: Vec<Identity> = self
                .record
                .plugins
                .iter()
                .map(Installed::identity)
                .collect();
            for identity in &all {
                self.update_one(identity, None, false);
            }
            return Ok(());
        }

        let mut targets = Vec::new();
        for text in names {
            let i = self.require(text)?;
            let reference = Name::parse(text).reference;
            targets.push((self.record.plugins[i].identity(), reference));
        }
        for (identity, reference) in &targets {
            self.update_one(identity, reference.as_deref(), true);
        }
        Ok(())
    }

    /// `lsu plugin update`: every installed plugin, or the ones named.
    pub fn update(&mut self, names: &[String]) -> Result<bool> {
        if names.is_empty() && self.record.plugins.is_empty() {
            self.ctx.info("No plugins are installed.");
            return Ok(true);
        }
        self.update_each(names)?;
        self.finish();
        Ok(!self.failed)
    }

    /// The plugin half of `lsu install`: everything installed is updated.
    pub fn update_installed(&mut self) -> Result<()> {
        self.update_each(&[])?;
        // An install with nothing in it is recorded too, so that it is not
        // probed for programs from before plugins on every run.
        self.record.save()
    }

    /// `lsu plugin remove`: the plugin's own remove step, then the fetched
    /// copy and the record of it.
    pub fn remove(&mut self, text: &str, force: bool) -> Result<bool> {
        let ctx = self.ctx;
        let i = self.require(text)?;
        let installed = self.record.plugins[i].clone();
        let identity = installed.identity();

        let dependents: Vec<String> = self
            .record
            .dependents(&identity)
            .iter()
            .map(|p| p.id.clone())
            .collect();
        if !dependents.is_empty() {
            bail!(
                "{} is needed by {}. Remove {} first.",
                installed.id,
                dependents.join(", "),
                if dependents.len() == 1 { "it" } else { "them" }
            );
        }

        let name = match self.program(&identity) {
            Ok(program) => {
                prefix::settle_registry(ctx);
                let name = program.manifest.name.clone();
                let outcome = runner::run(ctx, &program, &identity.id, "remove", &[], false);
                match outcome.code {
                    0 | EXIT_UNSUPPORTED => {}
                    EXIT_SKIP => {
                        ctx.info(format!("{name} was not removed."));
                        return Ok(false);
                    }
                    code if force => ctx.warn(format!(
                        "{name}'s remove step failed (exit {code}), removing the plugin anyway."
                    )),
                    code => bail!(
                        "{name}'s remove step failed (exit {code}), see {}. Nothing was removed. --force removes the plugin regardless.",
                        self.install_log()
                    ),
                }
                if outcome.code == EXIT_UNSUPPORTED {
                    ctx.warn(format!(
                        "{name} has no remove step, so what it installed in the Wine prefix stays."
                    ));
                }
                name
            }
            Err(err) if force => {
                ctx.warn(format!("{err:#}"));
                installed.id.clone()
            }
            Err(err) => {
                return Err(err.context(format!(
                    "The fetched copy of {} cannot be read. --force removes the plugin regardless.",
                    installed.id
                )))
            }
        };

        remove_copy(&self.folder(&identity));
        self.record.plugins.remove(i);
        self.record.save()?;
        ctx.success(format!("The {name} plugin is removed."));
        Ok(true)
    }

    /// Launchers for what the plugins installed, each plugin's own repairs,
    /// and what happened to each.
    fn finish(&mut self) {
        let ctx = self.ctx;
        ctx.info("Patching desktop launchers...");
        launchers::update(ctx, false);
        self.fixup();

        let rows = self.summary();
        if !rows.is_empty() {
            ctx.ui.summary(&rows);
        }
    }

    /// Every installed plugin gets to repair what cannot wait for an update.
    pub fn fixup(&self) {
        for installed in &self.record.plugins {
            let Ok(program) = self.program(&installed.identity()) else {
                continue;
            };
            let outcome = runner::run(self.ctx, &program, &installed.id, "fixup", &[], false);
            if ![0, EXIT_SKIP, EXIT_UNSUPPORTED].contains(&outcome.code) {
                self.ctx.warn(format!(
                    "{} could not repair its launchers (exit {}), see {}",
                    program.manifest.name,
                    outcome.code,
                    self.install_log()
                ));
            }
        }
    }

    /// Fetched copies from before plugins were kept by identity, as
    /// plugins/<id>/.
    fn old_copies(&self) -> Vec<String> {
        self.registry
            .entries
            .iter()
            .map(|entry| entry.id.clone())
            .filter(|id| {
                self.ctx
                    .layout
                    .plugins
                    .join(id)
                    .join(manifest::FILE_NAME)
                    .is_file()
            })
            .collect()
    }

    /// An install with no record of its plugins gets one: the plugins it can
    /// hold are fetched, and those whose program is there are recorded.
    pub fn adopt_existing(&mut self) -> Result<()> {
        let ctx = self.ctx;
        let old = self.old_copies();
        if !self.record.exists() && ctx.layout.pfx.join("drive_c").is_dir() {
            let mut candidates: Vec<String> =
                LEGACY_PLUGINS.iter().map(|id| (*id).to_owned()).collect();
            candidates.extend(old.iter().cloned());
            candidates.sort();
            candidates.dedup();

            ctx.info("Checking for installed programs...");
            prefix::settle_registry(ctx);
            for id in candidates {
                let Some(entry) = self.registry.get(&id).cloned() else {
                    continue;
                };
                if let Err(err) = self.adopt(&entry.source, &id) {
                    ctx.warn(format!("Unable to check for {}: {err:#}", entry.name));
                }
            }
            self.record.save()?;
        }
        for id in old {
            remove_copy(&ctx.layout.plugins.join(id));
        }

        let local = ctx.layout.plugins.join("local");
        for dir in fs::read_dir(&local).into_iter().flatten().flatten() {
            let dir = dir.path();
            if dir.join(manifest::FILE_NAME).is_file() {
                ctx.warn(format!(
                    "{} is no longer loaded from plugins/local. Add it with `lsu plugin add file://{}`.",
                    dir.display(),
                    dir.display()
                ));
            }
        }
        Ok(())
    }

    fn adopt(&mut self, source: &PluginSource, id: &str) -> Result<()> {
        let identity = Identity::new(id, source);
        let dest = self.folder(&identity);
        remove_copy(&dest);
        source.fetch(self.ctx, &dest, false)?;

        let adopted = self.program(&identity).and_then(|program| {
            if program.manifest.id != id {
                bail!("{source} holds the plugin '{}'", program.manifest.id);
            }
            let status = runner::run(self.ctx, &program, id, "status", &[], true);
            Ok(status.get("installed").is_some())
        });
        if !matches!(adopted, Ok(true)) {
            remove_copy(&dest);
            return adopted.map(|_| ());
        }

        self.record.upsert(Installed {
            id: id.to_owned(),
            origin: identity.origin,
            reference: identity.reference,
            source: source.to_string(),
            kind: Kind::Program,
            requested: Requested::User,
            linked: false,
            pinned: false,
            depends: Vec::new(),
        });
        Ok(())
    }

    /// Checked against the Wine about to be installed, so a plugin that needs
    /// a newer one can still have it this run: on the release channel the user
    /// is offered the prerelease channel when that would do.
    pub fn check_wine_requirements(&mut self, wine: &mut Wine) -> Result<()> {
        let ctx = self.ctx;

        for installed in &self.record.plugins {
            let Ok(program) = self.program(&installed.identity()) else {
                continue;
            };
            let Some(min) = program.manifest.min_wine.filter(|v| !v.is_empty()) else {
                continue;
            };
            let Some(target) = wine.target_version().or_else(|| wine.installed_version()) else {
                continue;
            };
            if version::at_least(&target, &min) != Some(false) {
                continue;
            }

            let name = program.manifest.name;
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
                    }
                }
            }
        }
        Ok(())
    }

    /// `lsu plugin list`: the published plugins, then the installed ones the
    /// list does not name.
    pub fn list(&self) -> Result<()> {
        let ctx = self.ctx;
        prefix::settle_registry(ctx);

        let mut lines = Vec::new();
        let mut shown = vec![false; self.record.plugins.len()];
        let describe = |installed: &Installed, listed: bool| -> String {
            let status = match self.program(&installed.identity()) {
                Ok(program) => {
                    let status = runner::run(ctx, &program, &installed.id, "status", &[], true);
                    match status.get("installed") {
                        Some(version) => {
                            status_text(Some(&version), status.get("available").as_deref())
                        }
                        None => "added, nothing installed".to_owned(),
                    }
                }
                Err(_) => "its fetched copy is missing".to_owned(),
            };
            let mut notes = Vec::new();
            if !installed.reference.is_empty() {
                notes.push(format!("at {}", installed.reference));
            }
            if !listed {
                notes.push(format!("from {}", installed.origin));
            }
            if installed.linked {
                notes.push("linked".to_owned());
            }
            if installed.requested == Requested::Dependency {
                notes.push("dependency".to_owned());
            }
            if notes.is_empty() {
                status
            } else {
                format!("{status} ({})", notes.join(", "))
            }
        };

        for entry in &self.registry.entries {
            let origin = entry.source.origin();
            let installed = self
                .record
                .plugins
                .iter()
                .position(|p| p.id == entry.id && p.origin == origin);
            let state = match installed {
                Some(i) => {
                    shown[i] = true;
                    describe(&self.record.plugins[i], true)
                }
                None => "not installed".to_owned(),
            };
            lines.push(format!("  {:<12} {:<26} {state}", entry.id, entry.name));
        }

        for (i, installed) in self.record.plugins.iter().enumerate() {
            if shown[i] {
                continue;
            }
            let name = self
                .program(&installed.identity())
                .map_or_else(|_| installed.id.clone(), |program| program.manifest.name);
            let state = describe(installed, false);
            lines.push(format!("  {:<12} {:<26} {state}", installed.id, name));
        }

        ctx.ui.message(
            Level::Plain,
            &if lines.is_empty() {
                "No plugins are known. Add one by its source with `lsu plugin add`.".to_owned()
            } else {
                lines.join("\n")
            },
        );
        Ok(())
    }

    /// The verbs `lsu do` accepts for a plugin, each with what it does.
    fn actions(program: &Program) -> Vec<(String, String)> {
        let mut actions: Vec<(String, String)> = BUILTIN_ACTIONS
            .iter()
            .map(|(name, what)| ((*name).to_owned(), (*what).to_owned()))
            .collect();
        for (name, action) in &program.manifest.actions {
            actions.push((name.clone(), action.description.clone()));
        }
        actions
    }

    /// Runs one action of one installed plugin, or lists its actions when
    /// none is named. `Ok(false)` means the action ran and failed.
    pub fn act(&self, text: &str, action: Option<&str>, args: &[String]) -> Result<bool> {
        let ctx = self.ctx;
        let i = self.require(text)?;
        let installed = &self.record.plugins[i];
        let program = self.program(&installed.identity())?;
        let name = &program.manifest.name;

        let actions = Self::actions(&program);
        let listing = || {
            actions
                .iter()
                .map(|(name, what)| format!("  {name:<16} {what}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let Some(action) = action else {
            ctx.ui
                .message(Level::Plain, &format!("Actions for {name}:\n{}", listing()));
            return Ok(true);
        };
        match action {
            "install" => bail!(
                "Use `lsu plugin update {}` to install or update {name}.",
                installed.id
            ),
            "remove" => bail!("Use `lsu plugin remove {}` to remove {name}.", installed.id),
            _ => {}
        }
        if !actions.iter().any(|(name, _)| name == action) {
            bail!("{name} has no action '{action}'. Available:\n{}", listing());
        }

        prefix::settle_registry(ctx);
        let outcome = runner::run(ctx, &program, &installed.id, action, args, false);

        let mut results: Vec<_> = outcome
            .results
            .iter()
            .filter(|(key, value)| {
                !matches!(key.as_str(), "status" | "message") && !value.is_empty()
            })
            .collect();
        results.sort();
        for (key, value) in results {
            ctx.ui.message(Level::Plain, &format!("{key}: {value}"));
        }

        match outcome.code {
            0 | EXIT_SKIP => Ok(true),
            EXIT_UNSUPPORTED => Err(anyhow!("{name} does not implement '{action}'.")),
            _ => Ok(false),
        }
    }

    pub fn summary(&self) -> Vec<SummaryRow> {
        self.results
            .iter()
            .map(|(name, text)| {
                let level = if text.starts_with("failed") {
                    Level::Error
                } else if text.starts_with("skipped") {
                    Level::Warn
                } else {
                    Level::Success
                };
                SummaryRow {
                    name: name.clone(),
                    text: text.clone(),
                    level,
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
