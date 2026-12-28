use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The directories of one install.
#[derive(Debug, Clone)]
pub struct Layout {
    pub target: PathBuf,
    pub bin: PathBuf,
    pub var: PathBuf,
    pub log: PathBuf,
    pub pfx: PathBuf,
    pub lib: PathBuf,
    pub plugins: PathBuf,
    /// Where installs from before API 2 keep their modules.
    pub modules: PathBuf,
}

impl Layout {
    pub fn new(target: PathBuf) -> Self {
        Self {
            bin: target.join("bin"),
            var: target.join("var"),
            log: target.join("log"),
            pfx: target.join("pfx"),
            lib: target.join("lib"),
            plugins: target.join("plugins"),
            modules: target.join("modules"),
            target,
        }
    }

    pub fn conf(&self) -> PathBuf {
        self.var.join("lsu.conf")
    }

    pub fn wine_dir(&self) -> PathBuf {
        self.var.join("wine")
    }

    pub fn install_log(&self) -> PathBuf {
        self.log.join("install.log")
    }

    pub fn prefix_log(&self) -> PathBuf {
        self.log.join("prefix_setup.log")
    }

    pub fn common_lib(&self) -> PathBuf {
        self.lib.join("lsu-common.sh")
    }
}

/// Launcher paths are matched as plain text, so the install directory is made
/// absolute without resolving symlinks or keeping a trailing slash.
pub fn normalise_target(dir: &Path) -> std::io::Result<PathBuf> {
    Ok(std::path::absolute(dir)?.components().collect())
}

/// True for the top level of a clone that tracks install.sh, forks included.
/// A directory merely inside some other repository does not count.
pub fn is_lsu_clone(dir: &Path) -> bool {
    let git = |args: &[&str]| {
        Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
    };

    let Some(top) = git(&["rev-parse", "--show-toplevel"]) else {
        return false;
    };
    let top = PathBuf::from(String::from_utf8_lossy(&top.stdout).trim_end());

    same_file(&top, dir) && git(&["ls-files", "--error-unmatch", "install.sh"]).is_some()
}

pub fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// First match for `name` on `path`, a PATH-style list.
pub fn which_in(name: &str, path: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;

    path.split(':')
        .filter(|dir| !dir.is_empty())
        .map(|dir| Path::new(dir).join(name))
        .find(|p| {
            p.metadata()
                .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
                .unwrap_or(false)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalise_strips_trailing_slash() {
        assert_eq!(
            normalise_target(Path::new("/a/b/")).unwrap(),
            PathBuf::from("/a/b")
        );
    }
}
