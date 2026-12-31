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
pub mod status;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context as _, Result};

use self::manifest::{Dependency, Kind, Manifest};
use self::record::{Installed, Name, Record, Requested};
use self::registry::Registry;
pub use self::registry::Source;
use self::runner::{Outcome, Program, EXIT_SKIP, EXIT_UNMET, EXIT_UNSUPPORTED};
use self::source::{Identity, Location, PluginSource};
use self::status::Note;
pub use self::status::{Status, Tag};
use crate::context::Ctx;
use crate::frontend::{is_cancel, Cancelled, Level, Question, SummaryRow};
use crate::layout::Layout;
use crate::settings::Channel;
use crate::wine::{self, Wine};
use crate::{launchers, prefix, text, tr, version};

/// The newest plugin API this host speaks.
const API: u32 = 2;

/// What an install from before plugins existed could have put in the prefix.
const LEGACY_PLUGINS: &[&str] = &["simhub", "crewchief", "pithouse", "rsf"];

/// What `lsu do` runs for any plugin. Installing, updating and removing go
/// through `lsu plugin`, which also handles dependencies and launchers.
fn builtin_actions() -> [(&'static str, &'static str); 2] {
    [
        ("status", tr!("Show the installed and available versions")),
        (
            "fixup",
            tr!("Repair the installed program without updating it"),
        ),
    ]
}

/// The columns of the plugin list and of a plugin's list of actions.
const ID_COLUMN: usize = 12;
const LABEL_COLUMN: usize = 26;
const ACTION_COLUMN: usize = 16;

pub fn libraries_heading() -> &'static str {
    tr!("Libraries (shared by plugins):")
}

/// One line of the plugin list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub id: String,
    /// The plugin's name, or for a library its branch or tag.
    pub label: String,
    pub status: Status,
    /// Shown in brackets after the status.
    pub tags: Vec<Tag>,
    /// What names it in a command: the short id for a published plugin,
    /// else its full identity.
    pub name: String,
    /// `name` without a branch or tag.
    pub base: String,
    /// What `lsu do` runs for it, each with what it does.
    pub actions: Vec<(String, String)>,
}

impl Row {
    /// The status and tags as the plugin list words them.
    pub fn state(&self) -> String {
        let status = self.status.text();
        if self.tags.is_empty() {
            return status;
        }
        let tags = text::join(self.tags.iter().map(Tag::text));
        // One line of the plugin list: the state of a plugin, then what else
        // is said about it, such as "1.2 installed (at v2, linked)".
        tr!("{status} ({tags})", status, tags)
    }

    pub fn installed(&self) -> bool {
        self.status != Status::NotInstalled
    }

    pub fn library(&self) -> bool {
        matches!(
            self.status,
            Status::LibraryInUse { .. } | Status::LibraryUnused { .. }
        )
    }
}

/// A remove that failed where `lsu plugin remove --force` would go through.
/// `downcast_ref` on the error finds it under any context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeedsForce {
    /// What went wrong, without the advice to force it.
    pub why: String,
    /// The same with the advice, which is what the error says.
    pub with_advice: String,
}

impl NeedsForce {
    fn step_failed(name: &str, code: i32, log: &str) -> Self {
        Self {
            why: tr!(
                "{name} was not removed: remove step failed (exit {code}). See {log}.",
                name,
                code,
                log
            ),
            with_advice: tr!(
                "{name} was not removed: remove step failed (exit {code}). See {log}. Use `lsu plugin remove --force` to remove it anyway.",
                name,
                code,
                log
            ),
        }
    }

    fn unreadable(id: &str, err: &anyhow::Error) -> Self {
        Self {
            why: tr!(
                "Cannot read the plugin files for '{id}' ({err}).",
                id,
                err = format_args!("{err:#}")
            ),
            with_advice: tr!(
                "Cannot read the plugin files for '{id}' ({err}). Use `lsu plugin remove --force` to remove it anyway.",
                id,
                err = format_args!("{err:#}")
            ),
        }
    }
}

impl std::fmt::Display for NeedsForce {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.with_advice)
    }
}

impl std::error::Error for NeedsForce {}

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
    results: Vec<(String, Note)>,
    /// Plugins fetched to see what they need, by source, before the user
    /// was asked about them.
    prefetched: HashMap<String, (tempfile::TempDir, Program)>,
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

/// What a source is called on the stack of plugins being installed, which
/// also holds ids.
fn source_key(source: &PluginSource) -> String {
    format!(
        "@{}#{}",
        source.origin(),
        source.reference.as_deref().unwrap_or_default()
    )
}

/// `lsu helper dep`: the folder holding the copy of dependency `id` that the
/// asking plugin's manifest named. The plugin asking is the installed one
/// whose folder holds `from`, else the one `identity` names.
pub fn dependency_dir(
    layout: &Layout,
    identity: Option<&str>,
    from: Option<&Path>,
    id: &str,
) -> Result<PathBuf> {
    let record = Record::load(&layout.plugins)?;
    let folder = |p: &Installed| layout.plugins.join(p.identity().folder_name());

    let asking = match (from, identity) {
        (Some(from), _) => {
            let from = from
                .canonicalize()
                .with_context(|| format!("reading {}", from.display()))?;
            record
                .plugins
                .iter()
                .find(|p| {
                    folder(p)
                        .canonicalize()
                        .is_ok_and(|dir| from.starts_with(dir))
                })
                .with_context(|| {
                    tr!(
                        "{path} is not inside an installed plugin.",
                        path = from.display()
                    )
                })?
        }
        (None, Some(identity)) => record
            .plugins
            .iter()
            .find(|p| p.identity().to_string() == identity)
            .with_context(|| tr!("'{identity}' is not an installed plugin.", identity))?,
        (None, None) => bail!(tr!(
            "{variable} is not set. To run `lsu helper dep` manually, pass --from with a path inside the installed plugin.",
            variable = runner::IDENTITY_ENV
        )),
    };

    let needs: Vec<Identity> = asking
        .depends
        .iter()
        .filter_map(|text| Identity::parse(text))
        .collect();
    match needs.iter().find(|dep| dep.id == id) {
        Some(dep) => Ok(layout.plugins.join(dep.folder_name())),
        None if needs.is_empty() => bail!(tr!(
            "'{plugin}' does not depend on '{id}'. Dependencies: none",
            plugin = asking.id,
            id
        )),
        None => {
            let ids: Vec<&str> = needs.iter().map(|dep| dep.id.as_str()).collect();
            bail!(tr!(
                "'{plugin}' does not depend on '{id}'. Dependencies: {ids}",
                plugin = asking.id,
                id,
                ids = ids.join(" ")
            ))
        }
    }
}

/// One identity to a line, for a list in a message.
fn indented(identities: &[Identity]) -> String {
    let lines: Vec<String> = identities.iter().map(|i| format!("  {i}")).collect();
    lines.join("\n")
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
                tr!("Could not download the plugin list, using the cached copy.")
            } else {
                tr!("Could not download the plugin list. Plugins can only be added by source.")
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
            prefetched: HashMap::new(),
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
            bail!(tr!(
                "Plugin '{id}' is not installed. Run `lsu plugin add {id}` first.",
                id = name.id
            ));
        }
        if self.record.plugins.is_empty() {
            bail!(tr!(
                "No installed plugin matches '{text}'. Installed: none",
                text
            ));
        }
        let installed: Vec<&str> = self.record.plugins.iter().map(|p| p.id.as_str()).collect();
        bail!(tr!(
            "No installed plugin matches '{text}'. Installed: {ids}",
            text,
            ids = installed.join(" ")
        ));
    }

    fn note(&mut self, name: &str, note: Note) {
        self.results.push((name.to_owned(), note));
    }

    /// Fetches `request.source` into a scratch folder and reads its manifest.
    /// A plugin that is already installed falls back to the copy it has.
    fn fetch(&mut self, request: &Request) -> Result<(Option<tempfile::TempDir>, Program)> {
        if let Some((scratch, program)) = self.prefetched.remove(&request.source.to_string()) {
            return Ok((Some(scratch), program));
        }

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
        // A fetch that was cut short is not made up for with the old copy.
        self.ctx.check()?;

        match (fetched, existing) {
            (Ok(manifest), _) => Ok((Some(scratch), Program { dir, manifest })),
            // Only the same plugin can stand in: one being moved to another
            // branch or tag has to be fetched.
            (Err(err), Some(dir)) if dir.exists() && !moving => {
                self.ctx.warn(tr!(
                    "Could not download {source} ({err}), using the cached copy.",
                    source = request.source,
                    err = format_args!("{err:#}")
                ));
                let manifest = Manifest::load(&dir)?;
                Ok((None, Program { dir, manifest }))
            }
            (Err(err), _) => Err(err.context(format!("downloading {}", request.source))),
        }
    }

    /// The installed plugin fetched from `source` at its branch or tag.
    fn installed_at(&self, source: &PluginSource) -> Option<&Installed> {
        let origin = source.origin();
        let reference = source.reference.clone().unwrap_or_default();
        self.record
            .plugins
            .iter()
            .find(|p| p.origin == origin && p.reference == reference)
    }

    /// Fetches `source` and everything it needs by source, running nothing,
    /// and adds each one that is not installed yet to `found`.
    fn prefetch(
        &mut self,
        source: &PluginSource,
        link: bool,
        found: &mut Vec<String>,
    ) -> Result<()> {
        let key = source.to_string();
        if found.contains(&key) {
            return Ok(());
        }
        found.push(key.clone());

        fs::create_dir_all(&self.ctx.layout.plugins)?;
        let scratch = tempfile::Builder::new()
            .prefix(".fetch.")
            .tempdir_in(&self.ctx.layout.plugins)?;
        let dir = scratch.path().join("plugin");
        let manifest = source
            .fetch(self.ctx, &dir, link)
            .and_then(|()| Manifest::load(&dir))
            .with_context(|| format!("downloading {source}"))?;
        let dependencies = manifest.dependencies();
        self.prefetched
            .insert(key, (scratch, Program { dir, manifest }));

        for dependency in dependencies {
            if let Dependency::Source(needed) = dependency {
                if self.installed_at(&needed).is_none() {
                    self.prefetch(&needed, false, found)?;
                }
            }
        }
        Ok(())
    }

    /// The installed program plugin a short id in `depends` means, if any.
    fn installed_program(&self, id: &str) -> Result<Option<Identity>> {
        let programs: Vec<&Installed> = self
            .record
            .plugins
            .iter()
            .filter(|p| p.id == id && p.kind == Kind::Program)
            .collect();
        let listed = self.registry_origin(id);
        let preferred = programs
            .iter()
            .find(|p| listed.as_deref() == Some(p.origin.as_str()));
        match (preferred, programs.as_slice()) {
            (Some(program), _) => Ok(Some(program.identity())),
            (None, []) => Ok(None),
            (None, [only]) => Ok(Some(only.identity())),
            (None, _) => bail!(tr!("Plugin id '{id}' is ambiguous.", id)),
        }
    }

    /// Makes sure the plugin at `source` is installed for `needed_by`, and
    /// returns the copy that serves it.
    fn dependency(
        &mut self,
        source: PluginSource,
        expect_id: Option<String>,
        pinned: bool,
        needed_by: &str,
        stack: &mut Vec<String>,
    ) -> Result<Identity> {
        if stack.contains(&source_key(&source)) {
            bail!(tr!(
                "Dependency cycle detected: '{source}' depends on itself.",
                source
            ));
        }
        if let Some(installed) = self.installed_at(&source) {
            return Ok(installed.identity());
        }

        // A program is in the prefix once, whichever branch or tag is asked for.
        let origin = source.origin();
        let other = self
            .record
            .plugins
            .iter()
            .find(|p| p.origin == origin && p.kind == Kind::Program);
        if let Some(other) = other {
            self.ctx.warn(tr!(
                "{needed_by} requires {source}, but '{id}' is installed at '{installed}'. Run `lsu plugin update {id}#{wanted}` to switch.",
                needed_by,
                source,
                id = other.id,
                installed = other.reference,
                wanted = source.reference.as_deref().unwrap_or_default()
            ));
            return Ok(other.identity());
        }

        let request = Request {
            source: source.clone(),
            requested: Requested::Dependency,
            link: false,
            pinned,
            expect_id,
            replaces: None,
            force_install: false,
        };
        self.install(request, stack)
            .with_context(|| format!("installing {source}, required by {needed_by}"))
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
            self.ctx.check()?;
            let identity = match dependency {
                Dependency::Id(dep) => {
                    if stack.contains(&dep) {
                        bail!(tr!(
                            "Dependency cycle detected: '{source}' depends on itself.",
                            source = dep
                        ));
                    }
                    match self.installed_program(&dep)? {
                        Some(identity) => identity,
                        None => {
                            let Some(entry) = self.registry.get(&dep).cloned() else {
                                bail!(tr!(
                                    "{name} depends on '{dep}', which is not in the plugin list.",
                                    name = manifest.name,
                                    dep
                                ));
                            };
                            self.dependency(entry.source, Some(dep), false, &manifest.name, stack)?
                        }
                    }
                }
                // The branch or tag is the one the dependent asked for, so
                // an update does not move it.
                Dependency::Source(source) => {
                    self.dependency(source, None, true, &manifest.name, stack)?
                }
            };
            let identity = identity.to_string();
            if !identities.contains(&identity) {
                identities.push(identity);
            }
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
            bail!(tr!(
                "{name} requires Wine {min} or newer (found: {installed}). Run `lsu install` and choose the prerelease channel, or set LSU_WINE_VERSION to a newer release.",
                name = manifest.name,
                min,
                installed
            ));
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
                bail!(tr!(
                    "{source} contains plugin '{id}', expected '{expected}'.",
                    source = request.source,
                    id = manifest.id,
                    expected
                ));
            }
        }
        if manifest.api > API {
            bail!(tr!("{name} requires a newer lsu.", name));
        }
        let library = manifest.kind == Kind::Library;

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
            // Libraries are never named on their own, and sit side by side.
            if same || library || other.kind == Kind::Library || other.id != identity.id {
                continue;
            }
            if other.origin == identity.origin {
                bail!(tr!(
                    "{name} is already installed from {origin} at '{installed}'. Run `lsu plugin update {id}#{wanted}` to switch.",
                    name,
                    origin = other.origin,
                    installed = other.reference,
                    id = other.id,
                    wanted = identity.reference
                ));
            }
            clashes = true;
            if previous.is_some() {
                continue;
            }
            ctx.warn(tr!(
                "Plugin id '{id}' is also used by {other}. Full name of this plugin: '{identity}'.",
                id = other.id,
                other = other.identity(),
                identity
            ));
        }
        if previous.is_none() && !clashes && !library {
            if let Some(origin) = self.registry_origin(&identity.id) {
                if origin != identity.origin {
                    ctx.warn(tr!(
                        "Plugin id '{id}' is also in the plugin list, from {origin}. Once both are installed, '{id}' resolves to the listed plugin.",
                        id = identity.id,
                        origin
                    ));
                }
            }
        }

        stack.push(manifest.id.clone());
        stack.push(source_key(&request.source));
        let depends = self.dependencies(&manifest, stack);
        stack.truncate(stack.len() - 2);
        let depends = depends?;
        self.check_min_wine(&manifest)?;
        // The last point at which nothing of this plugin is in place yet.
        ctx.check()?;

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

        // Recorded before its steps run, so that they can ask where its
        // dependencies are.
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

        if library {
            if previous.is_none() && request.requested == Requested::User {
                self.note(&name, Note::LibraryAdded);
            }
            return Ok(identity);
        }

        prefix::settle_registry(ctx);
        let status = runner::report(ctx, &program, &identity, "status");
        let (before, available) = (status.get("installed"), status.get("available"));
        let current = before.is_some() && before == available;

        // A status step cut short by a stop reports nothing, like a cancel.
        let mut cancelled = ctx.stopped();
        let (kept, note) = if cancelled {
            (before.is_some(), Note::Cancelled)
        } else if current && !request.force_install {
            (true, Note::UpToDate(before.clone().unwrap_or_default()))
        } else {
            ctx.ui.message(Level::Heading, &name);
            match runner::run(ctx, &program, &identity, "install", &[]) {
                Ok(outcome) => self.install_result(&outcome, before.as_deref()),
                Err(Cancelled) => {
                    cancelled = true;
                    (before.is_some(), Note::Cancelled)
                }
            }
        };

        if !kept && previous.is_none() {
            remove_copy(&dest);
            if let Some(i) = self.record.position(&identity) {
                self.record.plugins.remove(i);
                self.record.save()?;
            }
        }
        if cancelled {
            return Err(Cancelled.into());
        }
        if !kept && previous.is_none() {
            let why = note.not_installed(&name);
            self.note(&name, note);
            bail!(why);
        }
        self.note(&name, note);
        Ok(identity)
    }

    /// Whether the plugin counts as installed after its install step, and
    /// what to say about it.
    fn install_result(&mut self, outcome: &Outcome, before: Option<&str>) -> (bool, Note) {
        let version = outcome.get("version");
        let message = outcome.get("message");
        match outcome.code {
            0 => (
                true,
                match (before, version) {
                    (None, v) => Note::Installed(v),
                    (Some(b), Some(v)) if b != v => Note::Updated {
                        from: b.to_owned(),
                        to: v,
                    },
                    (Some(b), v) => Note::Reinstalled(v.unwrap_or_else(|| b.to_owned())),
                },
            ),
            EXIT_SKIP => match before {
                Some(before) => (true, Note::SkippedInstalled(before.to_owned())),
                None => (false, Note::Skipped),
            },
            // A plugin need not install anything to be worth having.
            EXIT_UNSUPPORTED => (true, Note::NoInstallStep),
            EXIT_UNMET => (before.is_some(), Note::Unmet(message)),
            _ => {
                self.failed = true;
                (before.is_some(), Note::Failed(message))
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
                if self.registry.entries.is_empty() {
                    bail!(tr!(
                        "Unknown plugin '{id}'. Available: none. To add a plugin that is not in the plugin list, give its source: a git URL, an archive or a directory.",
                        id = name.id
                    ));
                }
                bail!(tr!(
                    "Unknown plugin '{id}'. Available: {ids}. To add a plugin that is not in the plugin list, give its source: a git URL, an archive or a directory.",
                    id = name.id,
                    ids = self.registry.ids()
                ));
            };
            if link {
                bail!(tr!("--link can only be used with a directory."));
            }
            if let Some(i) = self.find(&name)? {
                if self.record.plugins[i].origin == entry.source.origin() {
                    // Asked for by name, it is the user's from here on.
                    self.record.plugins[i].requested = Requested::User;
                    self.record.save()?;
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
                bail!(tr!("--link can only be used with a directory."));
            }
            if !yes {
                if ctx.unattended {
                    bail!(tr!(
                        "{source} is not in the plugin list. Pass --yes to add it without confirmation.",
                        source
                    ));
                }
                // Fetched first, running nothing, so that one question
                // covers everything it brings with it.
                let mut sources = Vec::new();
                self.prefetch(&source, link, &mut sources)?;
                let (why, question) = if sources.len() == 1 {
                    (
                        tr!(
                            "{source} is not in the plugin list. Plugin code runs as your user.",
                            source
                        ),
                        tr!("Add this plugin?"),
                    )
                } else {
                    (
                        tr!(
                            "{source} is not in the plugin list. The following dependencies will also be added:\n  {dependencies}\nPlugin code runs as your user.",
                            source,
                            dependencies = sources[1..].join("\n  ")
                        ),
                        tr!("Add these plugins?"),
                    )
                };
                if !ctx
                    .ui
                    .confirm(Question::new(question).warning(&why), false)?
                {
                    return Err(Cancelled.into());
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
        if added.as_ref().is_err_and(is_cancel) {
            return added.map(|_| false);
        }
        self.finish()?;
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
                let needed_by = self.record.dependents(&installed.identity());
                if installed.kind == Kind::Library && !needed_by.is_empty() {
                    bail!(tr!(
                        "Cannot switch '{id}' from '{reference}': '{needed_by}' requires that version.",
                        id = installed.id,
                        reference = installed.reference,
                        needed_by = needed_by[0].id
                    ));
                }
                if !matches!(recorded.location, Location::Git { .. }) {
                    bail!(tr!(
                        "Cannot switch '{id}': source is not a git repository.",
                        id = installed.id
                    ));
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
    /// themselves current unless `force`. A failure is noted, and only a
    /// cancel is returned.
    fn update_one(
        &mut self,
        identity: &Identity,
        reference: Option<&str>,
        force: bool,
    ) -> Result<()> {
        let Some(i) = self.record.position(identity) else {
            // Already handled as a dependency that moved.
            return Ok(());
        };
        let updated = self
            .update_request(i, reference, force)
            .and_then(|request| self.install(request, &mut Vec::new()));
        match updated {
            Err(err) if is_cancel(&err) => return Err(err),
            Err(err) => {
                self.failed = true;
                self.ctx.ui.message(Level::Error, &format!("{err:#}"));
                self.note(&identity.id, Note::Failed(Some(format!("{err:#}"))));
            }
            Ok(_) => {}
        }
        Ok(())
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
                self.ctx.check()?;
                self.update_one(identity, None, false)?;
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
            self.ctx.check()?;
            self.update_one(identity, reference.as_deref(), true)?;
        }
        Ok(())
    }

    /// `lsu plugin update`: every installed plugin, or the ones named.
    pub fn update(&mut self, names: &[String]) -> Result<bool> {
        if names.is_empty() && self.record.plugins.is_empty() {
            self.ctx.info(tr!("No plugins are installed."));
            return Ok(true);
        }
        self.update_each(names)?;
        self.finish()?;
        Ok(!self.failed)
    }

    /// The plugin half of `lsu install`: everything installed is updated.
    pub fn update_installed(&mut self) -> Result<()> {
        self.update_each(&[])?;
        self.prune(Vec::new())?;
        // An install with nothing in it is recorded too, so that it is not
        // probed for programs from before plugins on every run.
        self.record.save()
    }

    /// `lsu plugin remove`: the plugin's own remove step, then the fetched
    /// copy and the record of it. The plugins that need it go first, once
    /// the user agrees or `yes` says so.
    pub fn remove(&mut self, text: &str, force: bool, yes: bool) -> Result<bool> {
        let ctx = self.ctx;
        let i = self.require(text)?;
        let installed = self.record.plugins[i].clone();
        let identity = installed.identity();

        let mut targets = self.record.dependent_tree(&identity);
        if !targets.is_empty() && !yes {
            let (id, list) = (&installed.id, indented(&targets));
            if ctx.unattended {
                bail!(tr!(
                    "The following installed plugins depend on '{id}':\n{list}\nNo changes made. Pass --yes to remove them too.",
                    id,
                    list
                ));
            }
            let why = tr!(
                "The following installed plugins depend on '{id}':\n{list}\nThey will be removed with '{id}'.",
                id,
                list
            );
            if !ctx.ui.confirm(
                Question::new(tr!("Remove all listed plugins?")).warning(&why),
                false,
            )? {
                ctx.info(tr!("No changes made."));
                return Err(Cancelled.into());
            }
        }
        targets.push(identity);

        let mut stopped = None;
        for (done, target) in targets.iter().enumerate() {
            match self.remove_plugin(target, force) {
                Ok(true) => {}
                outcome => {
                    stopped = Some((done, outcome.err()));
                    break;
                }
            }
        }
        let Some((done, err)) = stopped else {
            self.prune(Vec::new())?;
            return Ok(!self.failed);
        };
        if done == 0 {
            return err.map_or(Ok(false), Err);
        }

        let cancel = err.as_ref().is_some_and(is_cancel);
        if let Some(err) = err.as_ref().filter(|_| !cancel) {
            ctx.ui.message(Level::Error, &format!("{err:#}"));
        }
        ctx.warn(tr!(
            "Stopped. Still installed:\n{list}",
            list = indented(&targets[done..])
        ));
        if cancel {
            return Err(Cancelled.into());
        }
        // What was removed so far may have left dependencies unused.
        self.prune(vec![targets[done].clone()])?;
        Ok(false)
    }

    /// Runs the remove step of one installed plugin, then deletes its
    /// fetched copy and its record. `Ok(false)` means the plugin declined.
    fn remove_plugin(&mut self, identity: &Identity, force: bool) -> Result<bool> {
        let ctx = self.ctx;
        let Some(i) = self.record.position(identity) else {
            return Ok(false);
        };
        let installed = self.record.plugins[i].clone();

        let name = match self.program(identity) {
            Ok(program) if program.manifest.kind == Kind::Library => program.manifest.name,
            Ok(program) => {
                prefix::settle_registry(ctx);
                let name = program.manifest.name.clone();
                let outcome = runner::run(ctx, &program, identity, "remove", &[])?;
                match outcome.code {
                    0 | EXIT_UNSUPPORTED => {}
                    EXIT_SKIP => {
                        ctx.info(tr!("{name} was not removed.", name));
                        return Ok(false);
                    }
                    code if force => ctx.warn(tr!(
                        "{name}'s remove step failed (exit {code}). Installed files require manual removal.",
                        name,
                        code
                    )),
                    code => {
                        let log = self.install_log();
                        return Err(NeedsForce::step_failed(&name, code, &log).into());
                    }
                }
                if outcome.code == EXIT_UNSUPPORTED {
                    ctx.warn(tr!(
                        "{name} has no remove step. Installed files require manual removal.",
                        name
                    ));
                }
                name
            }
            Err(err) if force => {
                ctx.warn(format!("{err:#}"));
                installed.id.clone()
            }
            Err(err) => return Err(NeedsForce::unreadable(&installed.id, &err).into()),
        };

        remove_copy(&self.folder(identity));
        self.record.plugins.remove(i);
        self.record.save()?;
        ctx.success(tr!("Removed {name}.", name));
        Ok(true)
    }

    /// Removes every plugin installed only for others that none needs any
    /// more, but for those in `kept`. One whose remove step fails stays.
    fn prune(&mut self, mut kept: Vec<Identity>) -> Result<()> {
        let ctx = self.ctx;
        while let Some(unused) = self.record.unused_dependency(&kept) {
            ctx.check()?;
            let (identity, kind) = (unused.identity(), unused.kind);
            ctx.info(tr!("Removing unused dependency '{identity}'...", identity));

            let removed = if kind == Kind::Library {
                remove_copy(&self.folder(&identity));
                self.record.plugins.retain(|p| p.identity() != identity);
                self.record.save()?;
                true
            } else {
                match self.remove_plugin(&identity, false) {
                    Ok(removed) => removed,
                    Err(err) if is_cancel(&err) => return Err(err),
                    Err(err) => {
                        self.failed = true;
                        ctx.ui.message(Level::Error, &format!("{err:#}"));
                        self.note(&identity.id, Note::NotRemoved);
                        false
                    }
                }
            };
            if removed {
                self.note(&identity.id, Note::RemovedUnused);
            } else {
                kept.push(identity);
            }
        }
        Ok(())
    }

    /// Launchers for what the plugins installed, each plugin's own repairs,
    /// and what happened to each. Only a cancel is an error.
    fn finish(&mut self) -> Result<()> {
        let ctx = self.ctx;
        match self.prune(Vec::new()) {
            Err(err) if is_cancel(&err) => return Err(err),
            Err(err) => ctx.warn(format!("{err:#}")),
            Ok(()) => {}
        }
        ctx.info(tr!("Patching desktop launchers..."));
        launchers::update(ctx, false);
        ctx.check()?;
        self.fixup()?;

        let rows = self.summary();
        if !rows.is_empty() {
            ctx.ui.summary(&rows);
        }
        Ok(())
    }

    /// Every installed plugin gets to repair what cannot wait for an update.
    pub fn fixup(&self) -> Result<(), Cancelled> {
        for installed in &self.record.plugins {
            let identity = installed.identity();
            let Ok(program) = self.program(&identity) else {
                continue;
            };
            if installed.kind == Kind::Library {
                continue;
            }
            let outcome = runner::run(self.ctx, &program, &identity, "fixup", &[])?;
            if ![0, EXIT_SKIP, EXIT_UNSUPPORTED].contains(&outcome.code) {
                self.ctx.warn(tr!(
                    "Fixup of {name} failed (exit {code}). See {log}.",
                    name = program.manifest.name,
                    code = outcome.code,
                    log = self.install_log()
                ));
            }
        }
        Ok(())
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

            ctx.info(tr!("Checking for installed programs..."));
            prefix::settle_registry(ctx);
            for id in candidates {
                ctx.check()?;
                let Some(entry) = self.registry.get(&id).cloned() else {
                    continue;
                };
                if let Err(err) = self.adopt(&entry.source, &id) {
                    ctx.check()?;
                    ctx.warn(tr!(
                        "Could not check for {name} ({err}).",
                        name = entry.name,
                        err = format_args!("{err:#}")
                    ));
                }
            }
            // Not saved after a stop, so the next run checks them all again.
            ctx.check()?;
            self.record.save()?;
            self.prune(Vec::new())?;
        }
        for id in old {
            remove_copy(&ctx.layout.plugins.join(id));
        }

        let local = ctx.layout.plugins.join("local");
        for dir in fs::read_dir(&local).into_iter().flatten().flatten() {
            let dir = dir.path();
            if dir.join(manifest::FILE_NAME).is_file() {
                ctx.warn(tr!(
                    "Ignoring {dir}: plugins/local is no longer supported. Run `lsu plugin add file://{dir}` to add it.",
                    dir = dir.display()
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

        let adopted = self.adopt_fetched(source, &identity);
        if !matches!(adopted, Ok(true)) {
            remove_copy(&dest);
            if let Some(i) = self.record.position(&identity) {
                self.record.plugins.remove(i);
            }
        }
        adopted.map(|_| ())
    }

    /// Whether the program of the plugin just fetched is in the prefix. The
    /// plugin is recorded with its dependencies first, since its status step
    /// asks where they are.
    fn adopt_fetched(&mut self, source: &PluginSource, identity: &Identity) -> Result<bool> {
        let program = self.program(identity)?;
        if program.manifest.id != identity.id {
            bail!(tr!(
                "{source} contains plugin '{id}', expected '{expected}'.",
                source,
                id = program.manifest.id,
                expected = identity.id
            ));
        }
        let mut stack = vec![identity.id.clone(), source_key(source)];
        let depends = self.dependencies(&program.manifest, &mut stack)?;

        self.record.upsert(Installed {
            id: identity.id.clone(),
            origin: identity.origin.clone(),
            reference: identity.reference.clone(),
            source: source.to_string(),
            kind: Kind::Program,
            requested: Requested::User,
            linked: false,
            pinned: false,
            depends,
        });
        self.record.save()?;

        let status = runner::report(self.ctx, &program, identity, "status");
        Ok(status.get("installed").is_some())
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
            let why = tr!(
                "{name} requires Wine {min} or newer. The selected release is {target}.",
                name,
                min,
                target
            );

            let may_switch = !ctx.unattended
                && !wine.settings.pinned()
                && wine.settings.wine_channel == Channel::Release;
            let newer = may_switch
                .then(|| wine.prerelease_tag())
                .flatten()
                .filter(|pre| version::at_least(pre, &min) == Some(true));
            let Some(pre) = newer else {
                ctx.warn(why);
                continue;
            };
            let question = tr!("Switch to the prerelease channel ({pre})?", pre);
            if ctx
                .ui
                .confirm(Question::new(&question).warning(&why), true)?
            {
                wine.set_channel(Channel::Prerelease)?;
            }
        }
        Ok(())
    }

    /// The plugin list as data: the published programs, then the installed
    /// ones the list does not name, then the libraries.
    pub fn rows(&self) -> Vec<Row> {
        let ctx = self.ctx;
        prefix::settle_registry(ctx);

        let mut rows = Vec::new();
        let mut shown = vec![false; self.record.plugins.len()];
        type Described = (Status, Vec<Tag>, Vec<(String, String)>);
        let describe = |installed: &Installed, listed: bool| -> Described {
            let identity = installed.identity();
            let (status, actions) = match self.program(&identity) {
                Ok(program) => {
                    let status = runner::report(ctx, &program, &identity, "status");
                    let status = match status.get("installed") {
                        Some(version) => {
                            Status::of(Some(&version), status.get("available").as_deref())
                        }
                        None => Status::NothingInstalled,
                    };
                    (status, Self::actions(&program))
                }
                Err(_) => (Status::FilesMissing, Vec::new()),
            };
            let mut tags = Vec::new();
            if !installed.reference.is_empty() {
                tags.push(Tag::At(installed.reference.clone()));
            }
            if !listed {
                tags.push(Tag::From(installed.origin.clone()));
            }
            if installed.linked {
                tags.push(Tag::Linked);
            }
            if installed.requested == Requested::Dependency {
                tags.push(Tag::Dependency);
            }
            (status, tags, actions)
        };

        for (i, installed) in self.record.plugins.iter().enumerate() {
            shown[i] = installed.kind == Kind::Library;
        }
        for entry in self.registry.entries.iter().filter(|e| !e.library) {
            let origin = entry.source.origin();
            let installed =
                self.record.plugins.iter().position(|p| {
                    p.id == entry.id && p.origin == origin && p.kind == Kind::Program
                });
            let (status, tags, actions) = match installed {
                Some(i) => {
                    shown[i] = true;
                    describe(&self.record.plugins[i], true)
                }
                None => (Status::NotInstalled, Vec::new(), Vec::new()),
            };
            rows.push(Row {
                id: entry.id.clone(),
                label: entry.name.clone(),
                status,
                tags,
                name: entry.id.clone(),
                base: entry.id.clone(),
                actions,
            });
        }

        for (i, installed) in self.record.plugins.iter().enumerate() {
            if shown[i] {
                continue;
            }
            let label = self
                .program(&installed.identity())
                .map_or_else(|_| installed.id.clone(), |program| program.manifest.name);
            let (status, tags, actions) = describe(installed, false);
            rows.push(Row {
                id: installed.id.clone(),
                label,
                status,
                tags,
                name: installed.identity().to_string(),
                base: format!("{}@{}", installed.id, installed.origin),
                actions,
            });
        }

        for library in self
            .record
            .plugins
            .iter()
            .filter(|p| p.kind == Kind::Library)
        {
            let plugins: Vec<String> = self
                .record
                .dependents(&library.identity())
                .iter()
                .map(|p| p.id.clone())
                .collect();
            let by_user = library.requested == Requested::User;
            let origin = library.origin.clone();
            let reference = if library.reference.is_empty() {
                "-"
            } else {
                &library.reference
            };
            rows.push(Row {
                id: library.id.clone(),
                label: reference.to_owned(),
                status: if plugins.is_empty() && !by_user {
                    Status::LibraryUnused { origin }
                } else {
                    Status::LibraryInUse {
                        plugins,
                        by_user,
                        origin,
                    }
                },
                tags: Vec::new(),
                name: library.identity().to_string(),
                base: format!("{}@{}", library.id, library.origin),
                actions: Vec::new(),
            });
        }
        rows
    }

    /// `lsu plugin list`.
    pub fn list(&self) -> Result<()> {
        let rows = self.rows();
        let line = |row: &Row| {
            let id = text::pad(&row.id, ID_COLUMN);
            let label = text::pad(&row.label, LABEL_COLUMN);
            format!("  {id} {label} {}", row.state())
        };

        let mut lines: Vec<String> = rows.iter().filter(|r| !r.library()).map(line).collect();
        if rows.iter().any(Row::library) {
            lines.push(format!("\n{}", libraries_heading()));
            lines.extend(rows.iter().filter(|r| r.library()).map(line));
        }

        self.ctx.ui.message(
            Level::Plain,
            &if lines.is_empty() {
                tr!("No plugins available. Run `lsu plugin add <source>` to add a plugin by source.")
                    .to_owned()
            } else {
                lines.join("\n")
            },
        );
        Ok(())
    }

    /// The verbs `lsu do` accepts for a plugin, each with what it does.
    fn actions(program: &Program) -> Vec<(String, String)> {
        let mut actions: Vec<(String, String)> = builtin_actions()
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
        let identity = installed.identity();
        let program = self.program(&identity)?;
        let name = &program.manifest.name;
        if installed.kind == Kind::Library {
            bail!(tr!("{name} is a library and has no actions.", name));
        }

        let actions = Self::actions(&program);
        let listing = || {
            actions
                .iter()
                .map(|(name, what)| format!("  {} {what}", text::pad(name, ACTION_COLUMN)))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let Some(action) = action else {
            ctx.ui.message(
                Level::Plain,
                &tr!("Actions for {name}:\n{actions}", name, actions = listing()),
            );
            return Ok(true);
        };
        match action {
            "install" => bail!(tr!(
                "Run `lsu plugin update {id}` to install or update {name}.",
                id = installed.id,
                name
            )),
            "remove" => bail!(tr!(
                "Run `lsu plugin remove {id}` to remove {name}.",
                id = installed.id,
                name
            )),
            _ => {}
        }
        if !actions.iter().any(|(name, _)| name == action) {
            bail!(tr!(
                "Unknown action '{action}' for {name}. Available:\n{actions}",
                action,
                name,
                actions = listing()
            ));
        }

        prefix::settle_registry(ctx);
        let outcome = runner::run(ctx, &program, &identity, action, args)?;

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
            EXIT_UNSUPPORTED => Err(anyhow!(tr!(
                "{name} does not support '{action}'.",
                name,
                action
            ))),
            _ => Ok(false),
        }
    }

    pub fn summary(&self) -> Vec<SummaryRow> {
        self.results
            .iter()
            .map(|(name, note)| SummaryRow {
                name: name.clone(),
                text: note.text(),
                level: note.level(),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frontend::testing::Scripted;

    #[test]
    fn each_plugin_is_pointed_at_the_library_version_it_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::portable(dir.path().to_owned());
        let plugin = |id: &str, reference: &str, depends: &[&str]| Installed {
            id: id.to_owned(),
            origin: format!("example.org/{id}"),
            reference: reference.to_owned(),
            source: format!("https://example.org/{id}"),
            kind: Kind::Program,
            requested: Requested::User,
            linked: false,
            pinned: false,
            depends: depends.iter().map(|d| (*d).to_owned()).collect(),
        };
        let mut record = Record::load(&layout.plugins).unwrap();
        record.upsert(plugin("lib", "v1", &[]));
        record.upsert(plugin("lib", "v2", &[]));
        record.upsert(plugin("a", "", &["lib@example.org/lib#v1"]));
        record.upsert(plugin("b", "", &["lib@example.org/lib#v2"]));
        record.save().unwrap();

        let folder = |i: usize| {
            layout
                .plugins
                .join(record.plugins[i].identity().folder_name())
        };
        let dep = |identity, from, id| dependency_dir(&layout, identity, from, id);
        assert_eq!(
            dep(Some("a@example.org/a"), None, "lib").unwrap(),
            folder(0)
        );
        assert_eq!(
            dep(Some("b@example.org/b"), None, "lib").unwrap(),
            folder(1)
        );
        assert!(dep(Some("a@example.org/a"), None, "other").is_err());
        assert!(dep(None, None, "lib").is_err());

        // A path inside a plugin's own folder says who is asking.
        let inside = folder(3).join("sub");
        fs::create_dir_all(&inside).unwrap();
        assert_eq!(
            dep(Some("a@example.org/a"), Some(&inside), "lib").unwrap(),
            folder(1)
        );
        assert!(dep(None, Some(dir.path()), "lib").is_err());
    }

    fn open<'a>(ctx: &'a Ctx<'a>) -> Plugins<'a> {
        Plugins::open(ctx, Source::new(None), Refresh::Never).unwrap()
    }

    fn fetched_copies(ctx: &Ctx) -> Vec<String> {
        fs::read_dir(&ctx.layout.plugins)
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.path().is_dir())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn cancelling_the_question_about_an_unlisted_source_adds_nothing() {
        // A cancel, then a no, which stops the add the same way.
        for ui in [Scripted::default(), Scripted::new([false])] {
            let dir = tempfile::tempdir().unwrap();
            let ctx = Ctx::for_test(&dir.path().join("install"), &ui);
            let source = dir.path().join("asker");
            runner::testing::asker(&source);

            let mut plugins = open(&ctx);
            let err = plugins
                .add(source.to_str().unwrap(), false, false)
                .unwrap_err();
            assert!(is_cancel(&err), "{err:#}");
            drop(plugins);

            let asked = ui.asked.borrow();
            assert_eq!(asked.len(), 1);
            assert_eq!(asked[0].0, "Add this plugin?");
            assert!(asked[0].1.contains("is not in the plugin list"));
            assert!(asked[0].1.contains("Plugin code runs as your user"));
            // The reason travels with the question, and is not also printed.
            assert!(ui.said.borrow().is_empty());
            assert!(fetched_copies(&ctx).is_empty());
            assert!(!ctx.layout.plugins.join(record::FILE_NAME).exists());
        }
    }

    #[test]
    fn cancelling_a_new_plugins_own_question_leaves_it_out() {
        let dir = tempfile::tempdir().unwrap();
        let ui = Scripted::default();
        let ctx = Ctx::for_test(&dir.path().join("install"), &ui);
        let source = dir.path().join("asker");
        runner::testing::asker(&source);

        let mut plugins = open(&ctx);
        let err = plugins
            .add(source.to_str().unwrap(), false, true)
            .unwrap_err();
        assert!(is_cancel(&err), "{err:#}");
        assert!(plugins.record.plugins.is_empty());
        drop(plugins);

        assert_eq!(ui.asked.borrow()[0].0, "Go on?");
        assert!(!runner::testing::asker_runs(&ctx));
        assert!(!ctx.layout.var.join("asker.answered").exists());
        assert!(fetched_copies(&ctx).is_empty());
        let record = Record::load(&ctx.layout.plugins).unwrap();
        assert!(record.plugins.is_empty());
    }

    #[test]
    fn cancelling_the_question_about_dependents_removes_nothing() {
        for ui in [Scripted::default(), Scripted::new([false])] {
            let dir = tempfile::tempdir().unwrap();
            let ctx = Ctx::for_test(dir.path(), &ui);
            let plugin = |id: &str, depends: &[&str]| Installed {
                id: id.to_owned(),
                origin: format!("example.org/{id}"),
                reference: String::new(),
                source: format!("https://example.org/{id}"),
                kind: Kind::Program,
                requested: Requested::User,
                linked: false,
                pinned: false,
                depends: depends.iter().map(|d| (*d).to_owned()).collect(),
            };
            let mut record = Record::load(&ctx.layout.plugins).unwrap();
            record.upsert(plugin("base", &[]));
            record.upsert(plugin("app", &["base@example.org/base"]));
            record.save().unwrap();

            let mut plugins = open(&ctx);
            let err = plugins.remove("base", false, false).unwrap_err();
            assert!(is_cancel(&err), "{err:#}");

            let asked = ui.asked.borrow();
            assert_eq!(asked.len(), 1);
            assert_eq!(asked[0].0, "Remove all listed plugins?");
            assert!(asked[0]
                .1
                .starts_with("The following installed plugins depend on 'base':"));
            assert!(asked[0].1.contains("app@example.org/app"));
            assert!(asked[0].1.ends_with("They will be removed with 'base'."));
            let record = Record::load(&ctx.layout.plugins).unwrap();
            assert_eq!(record.plugins.len(), 2);
        }
    }

    #[test]
    fn a_remove_that_force_would_carry_through_says_so_in_its_type() {
        let dir = tempfile::tempdir().unwrap();
        let ui = Scripted::default();
        let ctx = Ctx::for_test(dir.path(), &ui);
        // Recorded as installed, with no fetched copy to run a remove step from.
        let mut record = Record::load(&ctx.layout.plugins).unwrap();
        record.upsert(Installed {
            id: "app".to_owned(),
            origin: "example.org/app".to_owned(),
            reference: String::new(),
            source: "https://example.org/app".to_owned(),
            kind: Kind::Program,
            requested: Requested::User,
            linked: false,
            pinned: false,
            depends: Vec::new(),
        });
        record.save().unwrap();

        let mut plugins = open(&ctx);
        let err = plugins.remove("app", false, false).unwrap_err();
        let text = format!("{err:#}");
        assert!(text.starts_with("Cannot read the plugin files for 'app' (reading "));
        assert!(text.ends_with("). Use `lsu plugin remove --force` to remove it anyway."));
        assert!(!text.contains(".: "), "{text}");
        let err = err.context("removing app");
        let needs = err.downcast_ref::<NeedsForce>().unwrap();
        assert!(needs
            .why
            .starts_with("Cannot read the plugin files for 'app' ("));
        assert!(plugins.remove("app", true, false).unwrap());

        let failed = NeedsForce::step_failed("App", 1, "install.log");
        assert_eq!(
            failed.why,
            "App was not removed: remove step failed (exit 1). See install.log."
        );
        assert_eq!(
            anyhow::Error::from(failed).to_string(),
            "App was not removed: remove step failed (exit 1). See install.log. Use `lsu plugin remove --force` to remove it anyway."
        );
        assert!(anyhow::anyhow!("other")
            .downcast_ref::<NeedsForce>()
            .is_none());
    }

    #[test]
    fn a_row_words_its_status_and_tags() {
        let mut row = Row {
            id: "app".to_owned(),
            label: "App".to_owned(),
            status: Status::of(Some("1.2"), Some("1.2")),
            tags: Vec::new(),
            name: "app".to_owned(),
            base: "app".to_owned(),
            actions: Vec::new(),
        };
        assert_eq!(row.state(), "1.2, up to date");
        assert!(row.installed() && !row.library());

        row.tags = vec![
            Tag::At("v2".to_owned()),
            Tag::From("example.org/app".to_owned()),
            Tag::Linked,
            Tag::Dependency,
        ];
        assert_eq!(
            row.state(),
            "1.2, up to date (at v2, from example.org/app, linked, dependency)"
        );

        row.tags.clear();
        row.status = Status::NotInstalled;
        assert!(!row.installed() && !row.library());
        row.status = Status::LibraryUnused {
            origin: "example.org/lib".to_owned(),
        };
        assert!(row.installed() && row.library());
    }
}
