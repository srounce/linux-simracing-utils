//! Where a plugin comes from, and fetching it: a git repository, an archive
//! or a folder, anything that yields a directory holding plugin.toml.

use std::fmt;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context as _, Result};
use sha2::{Digest, Sha256};

use crate::context::Ctx;
use crate::layout::which_in;
use crate::net;
use crate::stop::Stop;
use crate::tr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    TarGz,
    TarXz,
    Zip,
}

impl Format {
    fn of(location: &str) -> Option<Self> {
        let name = location.to_ascii_lowercase();
        if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
            Some(Self::TarGz)
        } else if name.ends_with(".tar.xz") {
            Some(Self::TarXz)
        } else if name.ends_with(".zip") {
            Some(Self::Zip)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Location {
    /// `forced` is set by a `git+` prefix, and skips the GitHub archive
    /// download.
    Git {
        url: String,
        forced: bool,
    },
    /// An `http(s)://` URL of an archive.
    RemoteArchive {
        url: String,
        format: Format,
    },
    LocalArchive {
        path: PathBuf,
        format: Format,
    },
    Dir(PathBuf),
}

/// One place a plugin can be fetched from. Written as a git URL with an
/// optional `#branch-or-tag`, the URL or path of a .tar.gz, .tgz, .tar.xz or
/// .zip archive, or the path of a folder. Paths are absolute, with or
/// without `file://`. A `git+` prefix reads any of them as a git URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginSource {
    pub location: Location,
    /// Only a git source has one.
    pub reference: Option<String>,
}

fn is_scp_form(spec: &str) -> bool {
    // user@host:path, which has no scheme.
    spec.split_once(':').is_some_and(|(host, path)| {
        host.contains('@') && !host.contains('/') && !path.is_empty() && !path.starts_with("//")
    })
}

fn local_path(spec: &str) -> Option<&str> {
    let path = spec.strip_prefix("file://").unwrap_or(spec);
    path.starts_with('/').then_some(path)
}

impl PluginSource {
    pub fn parse(spec: &str) -> Result<Self> {
        let spec = spec.trim();
        if let Some(url) = spec.strip_prefix("git+") {
            let (url, reference) = split_reference(url);
            if url.is_empty() {
                bail!("invalid source '{spec}': no repository URL");
            }
            return Ok(Self {
                location: Location::Git {
                    url: url.to_owned(),
                    forced: true,
                },
                reference,
            });
        }

        if let Some(path) = local_path(spec) {
            let path = PathBuf::from(path);
            let location = match Format::of(spec) {
                Some(format) => Location::LocalArchive { path, format },
                None => Location::Dir(path.components().collect()),
            };
            return Ok(Self {
                location,
                reference: None,
            });
        }

        let remote = ["http://", "https://"].iter().any(|s| spec.starts_with(s));
        if remote {
            if let Some(format) = Format::of(spec) {
                return Ok(Self {
                    location: Location::RemoteArchive {
                        url: spec.to_owned(),
                        format,
                    },
                    reference: None,
                });
            }
        }

        let (url, reference) = split_reference(spec);
        let git =
            remote || ["ssh://", "git://"].iter().any(|s| url.starts_with(s)) || is_scp_form(url);
        if !git {
            bail!("invalid source '{spec}': expected a git URL, an archive or an absolute path");
        }
        Ok(Self {
            location: Location::Git {
                url: url.to_owned(),
                forced: false,
            },
            reference,
        })
    }

    /// The same source at another branch or tag.
    pub fn at(&self, reference: Option<&str>) -> Self {
        Self {
            location: self.location.clone(),
            reference: reference.map(str::to_owned),
        }
    }

    /// The location with everything that can differ between two spellings of
    /// it removed: scheme, credentials, a trailing `.git` or slash, and the
    /// reference. No forge's path layout is assumed.
    pub fn origin(&self) -> String {
        match &self.location {
            Location::Dir(path) | Location::LocalArchive { path, .. } => path.display().to_string(),
            Location::RemoteArchive { url, .. } => normalise_url(url),
            Location::Git { url, .. } => {
                let origin = normalise_url(url);
                let origin = origin.strip_suffix(".git").unwrap_or(&origin);
                origin.trim_end_matches('/').to_owned()
            }
        }
    }

    /// GitHub serves any branch or tag as a tarball, which needs no git.
    fn github_archive(&self) -> Option<String> {
        let Location::Git { url, forced: false } = &self.location else {
            return None;
        };
        let path = url.strip_prefix("https://github.com/")?;
        let path = path.trim_end_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        let (owner, name) = path.split_once('/')?;
        if owner.is_empty() || name.is_empty() || name.contains('/') {
            return None;
        }
        Some(format!(
            "https://github.com/{owner}/{name}/archive/{}.tar.gz",
            self.reference.as_deref().unwrap_or("HEAD")
        ))
    }

    /// Puts the plugin's files in `dest`, which must not exist yet. With
    /// `link` a folder is symlinked instead of copied, so edits to it take
    /// effect without fetching again.
    pub fn fetch(&self, ctx: &Ctx, dest: &Path, link: bool) -> Result<()> {
        if link && !matches!(self.location, Location::Dir(_)) {
            bail!("only a directory can be linked");
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }

        match &self.location {
            Location::Dir(path) => {
                if !path.is_dir() {
                    bail!("{} is not a directory", path.display());
                }
                if link {
                    symlink(path, dest).with_context(|| format!("linking {}", path.display()))
                } else {
                    copy_dir(path, dest).with_context(|| format!("copying {}", path.display()))
                }
            }
            Location::LocalArchive { path, format } => unpack(path, *format, dest, &ctx.stop),
            Location::RemoteArchive { url, format } => download_and_unpack(ctx, url, *format, dest),
            Location::Git { url, .. } => match self.github_archive() {
                Some(archive) => download_and_unpack(ctx, &archive, Format::TarGz, dest),
                None => self.clone_into(ctx, url, dest),
            },
        }
    }

    fn clone_into(&self, ctx: &Ctx, url: &str, dest: &Path) -> Result<()> {
        let Some(git) = which_in("git", &ctx.path_env()) else {
            bail!(tr!(
                "Cannot clone {url}: git is not installed. Install git and try again.",
                url
            ));
        };
        let mut clone = ctx.cmd(git);
        clone.args(["clone", "--quiet", "--depth", "1"]);
        if let Some(reference) = &self.reference {
            clone.args(["--branch", reference]);
        }
        clone.arg("--").arg(url).arg(dest);
        if !ctx.run(&mut clone) {
            ctx.check()?;
            bail!(tr!(
                "Cannot clone {url}. See {log}.",
                url,
                log = ctx.layout.install_log().display()
            ));
        }
        let _ = fs::remove_dir_all(dest.join(".git"));
        Ok(())
    }
}

/// Written the way `parse` reads it.
impl fmt::Display for PluginSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.location {
            Location::Git { url, forced } => {
                write!(f, "{}{url}", if *forced { "git+" } else { "" })?;
            }
            Location::RemoteArchive { url, .. } => write!(f, "{url}")?,
            Location::LocalArchive { path, .. } | Location::Dir(path) => {
                write!(f, "file://{}", path.display())?;
            }
        }
        match &self.reference {
            Some(reference) => write!(f, "#{reference}"),
            None => Ok(()),
        }
    }
}

fn split_reference(spec: &str) -> (&str, Option<String>) {
    match spec.rsplit_once('#') {
        Some((url, reference)) => (url, (!reference.is_empty()).then(|| reference.to_owned())),
        None => (spec, None),
    }
}

/// `host/path` of a URL or an scp-style address, with the host in lower case.
fn normalise_url(url: &str) -> String {
    let (rest, had_scheme) = match url.split_once("://") {
        Some((_, rest)) => (rest, true),
        None => (url, false),
    };
    let (authority, path) = match rest.find(['/', ':'].as_slice()) {
        // The colon of an scp-style address separates host and path. In a
        // URL it starts a port, which belongs to the host.
        Some(at) if rest.as_bytes()[at] == b':' && had_scheme => match rest.find('/') {
            Some(slash) => (&rest[..slash], &rest[slash + 1..]),
            None => (rest, ""),
        },
        Some(at) => (&rest[..at], &rest[at + 1..]),
        None => (rest, ""),
    };
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);

    let path = path.trim_matches('/');
    if host.is_empty() {
        // A file:// URL: there is no host and the path is absolute.
        return format!("/{path}");
    }
    if path.is_empty() {
        return host.to_ascii_lowercase();
    }
    format!("{}/{path}", host.to_ascii_lowercase())
}

/// Copies a folder as it is, links included, leaving out `.git`.
fn copy_dir(src: &Path, dest: &Path) -> Result<()> {
    fs::create_dir(dest)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let (from, to) = (entry.path(), dest.join(entry.file_name()));
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            symlink(fs::read_link(&from)?, &to)?;
        } else if kind.is_dir() {
            if entry.file_name() != ".git" {
                copy_dir(&from, &to)?;
            }
        } else {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

fn download_and_unpack(ctx: &Ctx, url: &str, format: Format, dest: &Path) -> Result<()> {
    let archive = tempfile::Builder::new()
        .prefix("plugin.")
        .tempfile_in(&ctx.tmp)?;
    net::download(url, archive.path(), &ctx.stop)?;
    unpack(archive.path(), format, dest, &ctx.stop)
}

/// Unpacks an archive into `dest`. An archive that holds one folder and
/// nothing else, as a forge's download does, gives that folder's contents.
fn unpack(archive: &Path, format: Format, dest: &Path, stop: &Stop) -> Result<()> {
    let parent = dest.parent().context("the target has no parent")?;
    let staging = tempfile::Builder::new()
        .prefix(".lsu-extract.")
        .tempdir_in(parent)?;
    let file = File::open(archive).with_context(|| format!("opening {}", archive.display()))?;
    let file = stop.reader(file);

    let unpacked = match format {
        Format::Zip => zip::ZipArchive::new(file)
            .and_then(|mut zip| zip.extract(staging.path()))
            .map_err(anyhow::Error::from),
        Format::TarGz | Format::TarXz => {
            let reader: Box<dyn Read> = match format {
                Format::TarXz => Box::new(xz2::read::XzDecoder::new(file)),
                _ => Box::new(flate2::read::GzDecoder::new(file)),
            };
            tar::Archive::new(reader)
                .unpack(staging.path())
                .map_err(anyhow::Error::from)
        }
    };
    stop.check()?;
    unpacked.with_context(|| format!("extracting {}", archive.display()))?;

    let entries: Vec<PathBuf> = fs::read_dir(staging.path())?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .collect();
    let root = match entries.as_slice() {
        [only] if only.is_dir() && !only.is_symlink() => only.clone(),
        _ => staging.path().to_owned(),
    };
    fs::rename(&root, dest).with_context(|| format!("moving {} into place", dest.display()))
}

/// What tells one installed plugin from every other: the id it declares,
/// where it came from and the branch or tag, written `<id>@<origin>#<ref>`.
/// Sources without a reference leave it empty.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Identity {
    pub id: String,
    pub origin: String,
    pub reference: String,
}

impl Identity {
    pub fn new(id: &str, source: &PluginSource) -> Self {
        Self {
            id: id.to_owned(),
            origin: source.origin(),
            reference: source.reference.clone().unwrap_or_default(),
        }
    }

    /// Reads what `Display` writes.
    pub fn parse(text: &str) -> Option<Self> {
        let (id, rest) = text.split_once('@')?;
        let (origin, reference) = rest.rsplit_once('#').unwrap_or((rest, ""));
        (!id.is_empty() && !origin.is_empty()).then(|| Self {
            id: id.to_owned(),
            origin: origin.to_owned(),
            reference: reference.to_owned(),
        })
    }

    /// The folder its fetched copy is kept in: readable, and distinct for
    /// every origin and reference.
    pub fn folder_name(&self) -> String {
        let digest = Sha256::digest(format!("{}#{}", self.origin, self.reference));
        let hash: String = digest.iter().take(4).map(|b| format!("{b:02x}")).collect();
        format!("{}-{hash}", self.id)
    }
}

impl fmt::Display for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.id, self.origin)?;
        if !self.reference.is_empty() {
            write!(f, "#{}", self.reference)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::process::Command;

    use super::*;
    use crate::frontend::LogFrontend;
    use crate::layout::Layout;

    fn parse(spec: &str) -> PluginSource {
        PluginSource::parse(spec).unwrap()
    }

    fn git(url: &str, forced: bool) -> Location {
        Location::Git {
            url: url.to_owned(),
            forced,
        }
    }

    #[test]
    fn reads_every_kind_of_source() {
        let source = parse("https://example.org/p.git#v1.2");
        assert_eq!(source.location, git("https://example.org/p.git", false));
        assert_eq!(source.reference.as_deref(), Some("v1.2"));
        assert_eq!(parse("https://example.org/p#").reference, None);

        assert_eq!(
            parse("git@example.org:group/p.git#main").location,
            git("git@example.org:group/p.git", false)
        );
        assert_eq!(
            parse("ssh://git@example.org/p").location,
            git("ssh://git@example.org/p", false)
        );
        assert_eq!(
            parse("git+file:///srv/p#v1").location,
            git("file:///srv/p", true)
        );
        assert_eq!(
            parse("git+https://example.org/p.zip").location,
            git("https://example.org/p.zip", true)
        );

        assert_eq!(
            parse("https://example.org/dl/p.tar.gz").location,
            Location::RemoteArchive {
                url: "https://example.org/dl/p.tar.gz".to_owned(),
                format: Format::TarGz
            }
        );
        for (spec, format) in [
            ("file:///srv/p.tgz", Format::TarGz),
            ("/srv/p.tar.xz", Format::TarXz),
            ("file:///srv/p.ZIP", Format::Zip),
        ] {
            let Location::LocalArchive { format: found, .. } = parse(spec).location else {
                panic!("{spec} is not an archive");
            };
            assert_eq!(found, format);
        }

        assert_eq!(
            parse("file:///srv/plugins/p/").location,
            Location::Dir("/srv/plugins/p".into())
        );
        assert_eq!(parse("/srv/p").location, Location::Dir("/srv/p".into()));

        for bad in ["", "simhub", "relative/path", "file://relative", "git+"] {
            assert!(PluginSource::parse(bad).is_err(), "{bad} was accepted");
        }
    }

    #[test]
    fn sources_are_written_as_they_are_read() {
        for spec in [
            "https://example.org/p.git#v1.2",
            "git@example.org:group/p.git",
            "git+file:///srv/p#v1",
            "https://example.org/dl/p.tar.gz",
            "file:///srv/p.zip",
            "file:///srv/p",
        ] {
            assert_eq!(parse(spec).to_string(), spec);
        }
        assert_eq!(parse("/srv/p").to_string(), "file:///srv/p");
        assert_eq!(
            parse("https://example.org/p#v1").at(Some("v2")).to_string(),
            "https://example.org/p#v2"
        );
    }

    #[test]
    fn origins_do_not_depend_on_the_spelling() {
        let origin = |spec| parse(spec).origin();
        for spec in [
            "https://github.com/Owner/repo",
            "https://github.com/Owner/repo.git#v2",
            "https://user:secret@GitHub.com/Owner/repo/",
            "git@github.com:Owner/repo.git",
            "ssh://git@github.com/Owner/repo.git",
            "git+https://github.com/Owner/repo",
        ] {
            assert_eq!(origin(spec), "github.com/Owner/repo", "{spec}");
        }
        assert_eq!(
            origin("https://gitlab.example.org/group/subgroup/p.git"),
            "gitlab.example.org/group/subgroup/p"
        );
        assert_eq!(
            origin("ssh://git@example.org:2222/p.git"),
            "example.org:2222/p"
        );
        assert_eq!(
            origin("https://example.org/dl/p.tar.gz"),
            "example.org/dl/p.tar.gz"
        );
        assert_eq!(origin("git+file:///srv/git/p.git"), "/srv/git/p");
        assert_eq!(origin("file:///srv/p/"), "/srv/p");
        assert_eq!(origin("/srv/p.zip"), "/srv/p.zip");
    }

    #[test]
    fn github_repositories_are_fetched_as_archives() {
        let archive = |spec| parse(spec).github_archive();
        assert_eq!(
            archive("https://github.com/o/r").as_deref(),
            Some("https://github.com/o/r/archive/HEAD.tar.gz")
        );
        assert_eq!(
            archive("https://github.com/o/r.git#v2").as_deref(),
            Some("https://github.com/o/r/archive/v2.tar.gz")
        );
        assert_eq!(archive("https://gitlab.com/o/r"), None);
        assert_eq!(archive("git@github.com:o/r.git"), None);
        assert_eq!(archive("https://github.com/o/r/tree/main"), None);
        assert_eq!(archive("git+https://github.com/o/r"), None);
    }

    #[test]
    fn identities_round_trip_and_name_their_folder() {
        let v1 = Identity::new("simhub", &parse("https://example.org/g/p.git#v1"));
        assert_eq!(v1.to_string(), "simhub@example.org/g/p#v1");
        assert_eq!(Identity::parse(&v1.to_string()), Some(v1.clone()));

        let local = Identity::new("simhub", &parse("/srv/p"));
        assert_eq!(local.to_string(), "simhub@/srv/p");
        assert_eq!(Identity::parse("simhub@/srv/p"), Some(local.clone()));
        assert_eq!(Identity::parse("simhub"), None);
        assert_eq!(Identity::parse("@x"), None);

        let v2 = Identity::new("simhub", &parse("git@example.org:g/p#v2"));
        let folders = [v1.folder_name(), v2.folder_name(), local.folder_name()];
        assert!(folders
            .iter()
            .all(|f| f.starts_with("simhub-") && f.len() == 15));
        assert!(folders[0] != folders[1] && folders[1] != folders[2]);
        assert_eq!(
            v1.folder_name(),
            Identity::new("simhub", &parse("https://example.org/g/p/#v1")).folder_name()
        );
    }

    const MANIFEST: &str = "api = 2\nid = \"x\"\nname = \"X\"\nexec = \"run.sh\"\n";

    struct Fixture {
        dir: tempfile::TempDir,
        ui: LogFrontend,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            fs::create_dir_all(dir.path().join("install/log")).unwrap();
            fs::create_dir_all(dir.path().join("tmp")).unwrap();
            let ui = LogFrontend::append(&dir.path().join("ui.log")).unwrap();
            Self { dir, ui }
        }

        fn path(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }

        fn ctx(&self) -> Ctx<'_> {
            let layout = Layout::portable(self.path("install"));
            Ctx::new(layout, &self.ui, true, false, self.path("tmp"))
        }

        /// A plugin folder with a script, a link and a `.git` folder.
        fn plugin(&self) -> PathBuf {
            let dir = self.path("plugin");
            fs::create_dir_all(dir.join(".git")).unwrap();
            fs::create_dir_all(dir.join("lib")).unwrap();
            fs::write(dir.join("plugin.toml"), MANIFEST).unwrap();
            fs::write(dir.join("run.sh"), "#!/bin/sh\n").unwrap();
            fs::write(dir.join("lib/a.sh"), "a\n").unwrap();
            fs::write(dir.join(".git/HEAD"), "").unwrap();
            symlink("run.sh", dir.join("alias")).unwrap();
            dir
        }
    }

    fn assert_is_the_plugin(dir: &Path) {
        assert_eq!(
            fs::read_to_string(dir.join("plugin.toml")).unwrap(),
            MANIFEST
        );
        assert_eq!(fs::read_to_string(dir.join("lib/a.sh")).unwrap(), "a\n");
    }

    fn tarball(dest: &Path, prefix: &str) {
        let gz = flate2::write::GzEncoder::new(File::create(dest).unwrap(), Default::default());
        let mut tar = tar::Builder::new(gz);
        for (name, text) in [("plugin.toml", MANIFEST), ("lib/a.sh", "a\n")] {
            let mut header = tar::Header::new_gnu();
            header.set_size(text.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, format!("{prefix}{name}"), text.as_bytes())
                .unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap();
    }

    fn zipfile(dest: &Path, prefix: &str) {
        let mut zip = zip::ZipWriter::new(File::create(dest).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for (name, text) in [("plugin.toml", MANIFEST), ("lib/a.sh", "a\n")] {
            zip.start_file(format!("{prefix}{name}"), options).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn archives_unpack_with_or_without_a_top_folder() {
        let fx = Fixture::new();
        let ctx = fx.ctx();
        for (name, prefix) in [
            ("nested.tar.gz", "plugin-1.0/"),
            ("flat.tgz", ""),
            ("nested.zip", "plugin-1.0/"),
            ("flat.zip", ""),
        ] {
            let archive = fx.path(name);
            if name.ends_with(".zip") {
                zipfile(&archive, prefix);
            } else {
                tarball(&archive, prefix);
            }
            let dest = fx.path(&format!("out-{name}"));
            parse(&format!("file://{}", archive.display()))
                .fetch(&ctx, &dest, false)
                .unwrap();
            assert_is_the_plugin(&dest);
        }
    }

    #[test]
    fn a_folder_is_copied_or_linked() {
        let fx = Fixture::new();
        let ctx = fx.ctx();
        let source = parse(&fx.plugin().display().to_string());

        let copy = fx.path("copy");
        source.fetch(&ctx, &copy, false).unwrap();
        assert_is_the_plugin(&copy);
        assert!(!copy.is_symlink() && !copy.join(".git").exists());
        assert_eq!(
            fs::read_link(copy.join("alias")).unwrap(),
            Path::new("run.sh")
        );

        let link = fx.path("link");
        source.fetch(&ctx, &link, true).unwrap();
        assert_eq!(fs::read_link(&link).unwrap(), fx.path("plugin"));
        assert_is_the_plugin(&link);

        let missing = parse("/nonexistent/plugin").fetch(&ctx, &fx.path("none"), false);
        assert!(missing.is_err());
        let archive = fx.path("a.zip");
        zipfile(&archive, "");
        let linked = parse(&archive.display().to_string()).fetch(&ctx, &fx.path("l"), true);
        assert!(linked.is_err());
    }

    /// With git on PATH a repository is cloned at a tag. Without it, as in a
    /// build sandbox, the error has to say that git is what is missing.
    #[test]
    fn a_repository_is_cloned_or_git_is_asked_for() {
        let fx = Fixture::new();
        let ctx = fx.ctx();
        let repo = fx.plugin();
        fs::remove_dir_all(repo.join(".git")).unwrap();
        let source = parse(&format!("git+file://{}#v1", repo.display()));
        let dest = fx.path("clone");

        if which_in("git", &ctx.path_env()).is_none() {
            let err = source.fetch(&ctx, &dest, false).unwrap_err();
            assert!(err.to_string().contains("git is not installed"), "{err}");
            return;
        }

        let git = |args: &[&str]| {
            let status = Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.org"])
                .args([
                    "-c",
                    "init.defaultBranch=main",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .current_dir(&repo)
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "--quiet"]);
        git(&["add", "."]);
        git(&["commit", "--quiet", "-m", "one"]);
        git(&["tag", "v1"]);
        fs::write(repo.join("lib/a.sh"), "later\n").unwrap();
        git(&["commit", "--quiet", "-am", "two"]);

        source.fetch(&ctx, &dest, false).unwrap();
        assert_is_the_plugin(&dest);
        assert!(!dest.join(".git").exists());

        let missing = source.at(Some("no-such-tag"));
        let err = missing.fetch(&ctx, &fx.path("none"), false).unwrap_err();
        assert!(err.to_string().contains("Cannot clone"), "{err}");
    }
}
