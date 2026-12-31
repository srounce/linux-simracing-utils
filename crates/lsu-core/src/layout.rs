use std::path::{Path, PathBuf};

const APP: &str = "linux-simracing-utils";

/// Set for the programs lsu starts, see `on_path`.
pub const ON_PATH_ENV: &str = "LSU_ON_PATH";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Everything in one folder the user chose.
    Portable,
    /// Spread over the XDG config, data and state directories.
    Xdg,
}

/// The directories of one install.
#[derive(Debug, Clone)]
pub struct Layout {
    pub kind: Kind,
    /// The portable folder, or the XDG data directory.
    pub target: PathBuf,
    pub bin: PathBuf,
    pub var: PathBuf,
    pub log: PathBuf,
    pub pfx: PathBuf,
    pub plugins: PathBuf,
    conf: PathBuf,
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_default())
}

/// An XDG base directory: `var` when it holds an absolute path, else
/// `fallback` under the home directory.
fn xdg_base(var: &str, fallback: &str) -> PathBuf {
    std::env::var(var)
        .ok()
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home().join(fallback))
}

impl Layout {
    fn under(kind: Kind, target: PathBuf, log: PathBuf, conf: PathBuf) -> Self {
        Self {
            kind,
            bin: target.join("bin"),
            var: target.join("var"),
            pfx: target.join("pfx"),
            plugins: target.join("plugins"),
            log,
            conf,
            target,
        }
    }

    pub fn portable(target: PathBuf) -> Self {
        let (log, conf) = (target.join("log"), target.join("var/lsu.conf"));
        Self::under(Kind::Portable, target, log, conf)
    }

    pub fn xdg() -> Self {
        Self::under(
            Kind::Xdg,
            xdg_base("XDG_DATA_HOME", ".local/share").join(APP),
            xdg_base("XDG_STATE_HOME", ".local/state").join(APP),
            user_conf(),
        )
    }

    pub fn conf(&self) -> PathBuf {
        self.conf.clone()
    }

    /// Whether anything has been installed here yet.
    pub fn is_install(&self) -> bool {
        self.pfx.join("system.reg").is_file()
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
}

/// Settings that belong to the user, not to one install.
pub fn user_conf() -> PathBuf {
    xdg_base("XDG_CONFIG_HOME", ".config")
        .join(APP)
        .join("lsu.conf")
}

/// Where install.sh put installs.
pub fn default_portable() -> PathBuf {
    home().join(APP)
}

/// The `lsu` program that launchers and plugins call: this executable when
/// it is lsu, else the lsu next to it, else the one on PATH. Other programs
/// built on the core, such as lsu-tui, are never named in a launcher.
pub fn lsu_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    if exe.file_name().is_some_and(|name| name == "lsu") {
        return Some(exe);
    }
    let dir = exe.parent()?.display().to_string();
    which_in("lsu", &dir).or_else(|| which_in("lsu", &std::env::var("PATH").unwrap_or_default()))
}

/// True when the `lsu` a shell or a desktop launcher would find is the one
/// `lsu_exe` gives.
pub fn on_path() -> bool {
    // A plugin finds lsu through a PATH its host extended, so the host's own
    // answer is passed down.
    match std::env::var(ON_PATH_ENV).as_deref() {
        Ok("1") => return true,
        Ok("0") => return false,
        _ => {}
    }
    let path = std::env::var("PATH").unwrap_or_default();
    match (which_in("lsu", &path), lsu_exe()) {
        (Some(found), Some(exe)) => same_file(&found, &exe),
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// The folder the user named.
    Given,
    Xdg,
    /// An install.sh-era install, which the user can be offered to move.
    LegacyPortable,
}

/// Which install a run works on. A folder that was named wins. Otherwise the
/// XDG directories, unless only ~/linux-simracing-utils holds an install.
pub fn choose(given: bool, xdg_installed: bool, legacy_installed: bool) -> Choice {
    if given {
        Choice::Given
    } else if !xdg_installed && legacy_installed {
        Choice::LegacyPortable
    } else {
        Choice::Xdg
    }
}

pub fn resolve(target_dir: Option<&Path>) -> std::io::Result<(Layout, Choice)> {
    let xdg = Layout::xdg();
    let legacy = Layout::portable(default_portable());
    let choice = choose(target_dir.is_some(), xdg.is_install(), legacy.is_install());
    let layout = match (choice, target_dir) {
        (Choice::Given, Some(dir)) => Layout::portable(normalise_target(dir)?),
        (Choice::LegacyPortable, _) => legacy,
        _ => xdg,
    };
    Ok((layout, choice))
}

/// Launcher paths are matched as plain text, so the install directory is made
/// absolute without resolving symlinks or keeping a trailing slash.
pub fn normalise_target(dir: &Path) -> std::io::Result<PathBuf> {
    Ok(std::path::absolute(dir)?.components().collect())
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
    fn a_fresh_machine_uses_the_xdg_directories() {
        assert_eq!(choose(false, false, false), Choice::Xdg);
    }

    #[test]
    fn an_xdg_install_is_used() {
        assert_eq!(choose(false, true, false), Choice::Xdg);
    }

    #[test]
    fn a_legacy_install_alone_is_used_in_place() {
        assert_eq!(choose(false, false, true), Choice::LegacyPortable);
    }

    #[test]
    fn an_xdg_install_wins_over_a_legacy_one() {
        assert_eq!(choose(false, true, true), Choice::Xdg);
    }

    #[test]
    fn a_named_folder_wins_whatever_is_installed() {
        for xdg in [false, true] {
            for legacy in [false, true] {
                assert_eq!(choose(true, xdg, legacy), Choice::Given);
            }
        }
    }

    #[test]
    fn portable_keeps_everything_in_one_folder() {
        let layout = Layout::portable("/opt/lsu".into());
        assert_eq!(layout.conf(), PathBuf::from("/opt/lsu/var/lsu.conf"));
        assert_eq!(layout.log, PathBuf::from("/opt/lsu/log"));
    }

    #[test]
    fn normalise_strips_trailing_slash() {
        assert_eq!(
            normalise_target(Path::new("/a/b/")).unwrap(),
            PathBuf::from("/a/b")
        );
    }
}
