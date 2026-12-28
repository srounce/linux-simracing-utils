//! Fetching a plugin from the repository the plugin list names for it.

use std::fs;
use std::path::Path;

use anyhow::{bail, Context as _, Result};

use crate::context::Ctx;
use crate::layout::which_in;
use crate::net::{self, Compression};

/// A repository URL, optionally followed by `#` and a branch or tag.
#[derive(Debug, PartialEq, Eq)]
pub struct Repo<'a> {
    pub url: &'a str,
    pub reference: Option<&'a str>,
}

impl<'a> Repo<'a> {
    pub fn parse(spec: &'a str) -> Self {
        match spec.split_once('#') {
            Some((url, reference)) if !reference.is_empty() => Self {
                url,
                reference: Some(reference),
            },
            Some((url, _)) => Self {
                url,
                reference: None,
            },
            None => Self {
                url: spec,
                reference: None,
            },
        }
    }

    /// GitHub serves any branch or tag as a tarball, which needs no git.
    fn github_archive(&self) -> Option<String> {
        let path = self.url.strip_prefix("https://github.com/")?;
        let path = path.trim_end_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        let (owner, name) = path.split_once('/')?;
        if owner.is_empty() || name.is_empty() || name.contains('/') {
            return None;
        }
        Some(format!(
            "https://github.com/{owner}/{name}/archive/{}.tar.gz",
            self.reference.unwrap_or("HEAD")
        ))
    }

    /// Puts the repository's files in `dest`, which must not exist yet.
    pub fn fetch(&self, ctx: &Ctx, dest: &Path) -> Result<()> {
        if let Some(archive_url) = self.github_archive() {
            let archive = tempfile::Builder::new()
                .prefix("plugin.")
                .suffix(".tar.gz")
                .tempfile_in(&ctx.tmp)?;
            net::download(&archive_url, archive.path())
                .with_context(|| format!("downloading {archive_url}"))?;
            return net::extract_stripped(archive.path(), Compression::Gzip, dest);
        }

        let Some(git) = which_in("git", &ctx.path_env()) else {
            bail!(
                "git is not installed, and it is needed to fetch {}. Install git and run this again.",
                self.url
            );
        };
        let mut clone = ctx.cmd(git);
        clone.args(["clone", "--quiet", "--depth", "1"]);
        if let Some(reference) = self.reference {
            clone.args(["--branch", reference]);
        }
        clone.arg("--").arg(self.url).arg(dest);
        if !ctx.run(&mut clone) {
            bail!(
                "git clone of {} failed, see {}",
                self.url,
                ctx.layout.install_log().display()
            );
        }
        let _ = fs::remove_dir_all(dest.join(".git"));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_the_reference_off() {
        let repo = Repo::parse("https://example.org/p.git#v1.2");
        assert_eq!(repo.url, "https://example.org/p.git");
        assert_eq!(repo.reference, Some("v1.2"));
        assert_eq!(Repo::parse("https://example.org/p#").reference, None);
    }

    #[test]
    fn github_repositories_are_fetched_as_archives() {
        let archive = |spec| Repo::parse(spec).github_archive();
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
    }
}
