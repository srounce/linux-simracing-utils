//! Moving a portable install into the XDG directories.

use std::ffi::CString;
use std::fs;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{bail, Context as _, Result};

use crate::frontend::{is_cancel, Cancelled, Frontend, Level, Question};
use crate::layout::{self, Kind, Layout};
use crate::settings::{self, conf_get, conf_set};
use crate::stop::Stop;
use crate::wine::Wine;
use crate::{launchers, prefix, proc, run, scripts, session, tr};

/// Set in the user's settings once the offer has been answered.
const OFFER_KEY: &str = "LSU_MIGRATE_OFFER";

/// What an install keeps in its folder. A git clone that was used as the
/// install folder also holds `lib` and `modules`, as part of the checkout.
const STATE: &[&str] = &["bin", "var", "pfx", "plugins"];
const STATE_OUTSIDE_CLONE: &[&str] = &["lib", "modules"];

fn is_clone(dir: &Path) -> bool {
    dir.join(".git").exists()
}

fn exists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

fn is_empty_dir(path: &Path) -> bool {
    fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none())
}

/// Source and destination of everything that moves.
fn moves(from: &Layout, to: &Layout) -> Vec<(PathBuf, PathBuf)> {
    let mut names = STATE.to_vec();
    if !is_clone(&from.target) {
        names.extend(STATE_OUTSIDE_CLONE);
    }
    let mut list: Vec<_> = names
        .iter()
        .map(|name| (from.target.join(name), to.target.join(name)))
        .collect();
    list.push((from.log.clone(), to.log.clone()));
    list.retain(|(src, _)| exists(src));
    list
}

fn nearest_existing(path: &Path) -> &Path {
    path.ancestors().find(|p| p.exists()).unwrap_or(path)
}

fn device(path: &Path) -> Option<u64> {
    nearest_existing(path).metadata().ok().map(|m| m.dev())
}

fn free_bytes(path: &Path) -> Option<u64> {
    let path = CString::new(nearest_existing(path).as_os_str().as_bytes()).ok()?;
    let mut stat = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` is a valid C string and `stat` is only read on success.
    let stat = unsafe {
        if libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) != 0 {
            return None;
        }
        stat.assume_init()
    };
    Some(stat.f_bavail as u64 * stat.f_frsize as u64)
}

/// Bytes on disk under `path`, without following symlinks.
fn tree_size(path: &Path) -> u64 {
    let Ok(meta) = path.symlink_metadata() else {
        return 0;
    };
    let own = meta.blocks() * 512;
    if !meta.is_dir() {
        return own;
    }
    own + fs::read_dir(path)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok())
        .map(|entry| tree_size(&entry.path()))
        .sum::<u64>()
}

fn gib(bytes: u64) -> String {
    // A size in gibibytes, such as "1.5 GiB".
    tr!(
        "{size} GiB",
        size = format_args!("{:.1}", bytes as f64 / (1u64 << 30) as f64)
    )
}

fn remove(path: &Path) -> std::io::Result<()> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(_) => Ok(()),
    }
}

/// A rename, or across filesystems a copy that is removed from the source
/// only once it is complete. A stop ends the copy and removes it.
fn move_entry(src: &Path, dest: &Path, stop: &Stop) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    // An empty directory in the way would have `cp` nest the copy inside it.
    let _ = fs::remove_dir(dest);

    match fs::rename(src, dest) {
        Ok(()) => Ok(()),
        Err(err) if err.raw_os_error() == Some(libc::EXDEV) => {
            let mut copy = Command::new("cp");
            copy.arg("-a").arg("--").arg(src).arg(dest);
            let status = proc::status(&mut copy, stop).context("running cp")?;
            if !status.is_ok_and(|status| status.success()) {
                let _ = remove(dest);
                stop.check()?;
                bail!("copying {} failed", src.display());
            }
            remove(src).with_context(|| format!("removing {}", src.display()))
        }
        Err(err) => Err(err).with_context(|| format!("moving {}", src.display())),
    }
}

/// Fails unless the install can be moved now.
fn preflight(from: &Layout, to: &Layout, list: &[(PathBuf, PathBuf)]) -> Result<()> {
    if from.kind != Kind::Portable || !from.is_install() {
        bail!(tr!(
            "No install found at {dir}.",
            dir = from.target.display()
        ));
    }
    if to.is_install() {
        bail!(tr!(
            "An install already exists at {dir}.",
            dir = to.target.display()
        ));
    }
    if let Some((_, dest)) = list
        .iter()
        .find(|(_, dest)| exists(dest) && !is_empty_dir(dest))
    {
        bail!(tr!(
            "{path} already exists and is not empty.",
            path = dest.display()
        ));
    }
    Ok(())
}

/// Waits out a session that is ending. Fails when programs are running.
fn require_idle(from: &Layout, ui: &dyn Frontend, unattended: bool) -> Result<()> {
    let session = session::open(from.clone(), ui, unattended, false)?;
    prefix::settle_registry(&session.ctx);

    // The manager writes launchers for a moment after the wineserver exits.
    let deadline = Instant::now() + Duration::from_secs(10);
    while run::manager_running(from) && Instant::now() < deadline {
        session.ctx.stop.sleep(Duration::from_millis(200))?;
    }
    session.ctx.check()?;
    if prefix::server_running(&from.pfx) || run::manager_running(from) {
        bail!(tr!(
            "Programs are running in the Wine prefix. Close them and try again."
        ));
    }
    Ok(())
}

/// Warns before a move that has to copy, and fails when it cannot fit.
fn check_copies(list: &[(PathBuf, PathBuf)], ui: &dyn Frontend, unattended: bool) -> Result<()> {
    let copied: Vec<_> = list
        .iter()
        .filter(|(src, dest)| device(src) != device(dest))
        .collect();
    let Some((_, first_dest)) = copied.first() else {
        return Ok(());
    };

    let size: u64 = copied.iter().map(|(src, _)| tree_size(src)).sum();
    if let Some(free) = free_bytes(first_dest) {
        if size > free {
            bail!(tr!(
                "Not enough free space at the destination: {free} available, {size} required.",
                free = gib(free),
                size = gib(size)
            ));
        }
    }
    let why = tr!(
        "The destination is on another filesystem. {size} must be copied, which can take a while.",
        size = gib(size)
    );
    if unattended {
        ui.message(Level::Warn, &why);
    } else if !ui.confirm(Question::new(tr!("Continue?")).warning(&why), true)? {
        return Err(Cancelled.into());
    }
    Ok(())
}

/// Folds the portable install's settings into the user's, which an XDG
/// install reads.
fn merge_conf(old: &Path, conf: &Path) -> Result<()> {
    let Ok(text) = fs::read_to_string(old) else {
        return Ok(());
    };
    for (key, value) in text.lines().filter_map(|line| line.split_once('=')) {
        conf_set(conf, key, value)?;
    }
    fs::remove_file(old)?;
    Ok(())
}

/// Everything in the install that names its own location is written again.
fn rebuild(to: &Layout, ui: &dyn Frontend, unattended: bool) -> Result<()> {
    merge_conf(&to.var.join("lsu.conf"), &to.conf())?;

    let session = session::open(to.clone(), ui, unattended, false)?;
    let ctx = &session.ctx;
    let env = |key: &str| std::env::var(key).ok();
    Wine::new(ctx, settings::load(&to.conf(), env)?).install_bin_entries()?;

    launchers::update(ctx, false);
    ctx.check()?;
    scripts::remove_retired(to);
    Ok(())
}

/// The portable install to move: the folder that was named, else the default
/// one.
pub fn source(target_dir: Option<&Path>) -> Result<Layout> {
    Ok(Layout::portable(match target_dir {
        Some(dir) => layout::normalise_target(dir)?,
        None => layout::default_portable(),
    }))
}

/// Moves the portable install `from` into the XDG directories and returns
/// its new layout. An error means nothing was moved, a stop included. A stop
/// once everything has moved only cuts short the setup at the new place.
pub fn run(from: Layout, ui: &dyn Frontend, unattended: bool) -> Result<Layout> {
    let stop = &ui.stop();
    let to = Layout::xdg();
    let list = moves(&from, &to);

    preflight(&from, &to, &list)?;
    require_idle(&from, ui, unattended)?;
    check_copies(&list, ui, unattended)?;

    ui.message(
        Level::Info,
        &tr!(
            "Moving {from} to {to}...",
            from = from.target.display(),
            to = to.target.display()
        ),
    );
    for (done, (src, dest)) in list.iter().enumerate() {
        let moved = stop
            .check()
            .map_err(Into::into)
            .and_then(|()| move_entry(src, dest, stop));
        if let Err(err) = moved {
            // Moved back whole even after a stop, so the install stays in one place.
            for (src, dest) in list[..done].iter().rev() {
                let _ = move_entry(dest, src, &Stop::never());
            }
            return Err(err);
        }
    }

    // The copy of the installer install.sh kept would set up a new install.
    if !is_clone(&from.target) {
        let _ = fs::remove_file(from.target.join("install.sh"));
    }
    if fs::remove_dir(&from.target).is_err() && from.target.exists() {
        ui.message(
            Level::Info,
            &tr!(
                "{dir} was not removed: directory not empty.",
                dir = from.target.display()
            ),
        );
    }

    match rebuild(&to, ui, unattended) {
        Ok(()) => ui.message(
            Level::Success,
            &tr!("Moved the install to {dir}.", dir = to.target.display()),
        ),
        Err(err) => ui.message(
            Level::Warn,
            &tr!(
                "Moved the install to {dir}, but setup failed ({err}). Run `lsu install` to finish.",
                dir = to.target.display(),
                err = format_args!("{err:#}")
            ),
        ),
    }
    Ok(to)
}

/// Asks once whether to move the install `from`. Returns the new layout if
/// it was moved. A cancel is the only error, and the offer is made again.
pub fn offer(from: &Layout, ui: &dyn Frontend, unattended: bool) -> Result<Option<Layout>> {
    let conf = layout::user_conf();
    if unattended || conf_get(&conf, OFFER_KEY).is_some() {
        return Ok(None);
    }

    let why = tr!(
        "The install is in {dir}. The default location is the XDG directories ({xdg}).",
        dir = from.target.display(),
        xdg = Layout::xdg().target.display()
    );
    if !ui.confirm(
        Question::new(tr!("Move the install to the XDG directories?")).detail(&why),
        false,
    )? {
        let _ = conf_set(&conf, OFFER_KEY, "declined");
        ui.message(
            Level::Info,
            tr!("The install was not moved. Run `lsu fix migrate` to move it later."),
        );
        return Ok(None);
    }

    match run(from.clone(), ui, unattended) {
        Ok(to) => Ok(Some(to)),
        Err(err) if is_cancel(&err) => Err(err),
        Err(err) => {
            ui.message(
                Level::Warn,
                &tr!(
                    "The install was not moved: {err}",
                    err = format_args!("{err:#}")
                ),
            );
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn a_clone_keeps_its_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let from = Layout::portable(dir.path().join("old"));
        let to = Layout::portable(dir.path().join("new"));
        for name in ["bin/wine", "pfx/system.reg", "lib/lsu-common.sh", "log/a"] {
            write(&from.target.join(name), "");
        }

        let names = |list: Vec<(PathBuf, PathBuf)>| -> Vec<String> {
            list.iter()
                .map(|(src, _)| src.file_name().unwrap().to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(names(moves(&from, &to)), ["bin", "pfx", "lib", "log"]);

        fs::create_dir(from.target.join(".git")).unwrap();
        assert_eq!(names(moves(&from, &to)), ["bin", "pfx", "log"]);
    }

    #[test]
    fn moves_onto_an_empty_directory() {
        let dir = tempfile::tempdir().unwrap();
        let (src, dest) = (dir.path().join("a"), dir.path().join("b/c"));
        write(&src.join("f"), "x");
        fs::create_dir_all(&dest).unwrap();

        move_entry(&src, &dest, &Stop::never()).unwrap();
        assert_eq!(fs::read_to_string(dest.join("f")).unwrap(), "x");
        assert!(!src.exists());
    }

    #[test]
    fn portable_settings_become_the_users() {
        let dir = tempfile::tempdir().unwrap();
        let (old, conf) = (dir.path().join("var/lsu.conf"), dir.path().join("lsu.conf"));
        write(&old, "LSU_WINE_CHANNEL=release\nA=b=c\n");
        write(
            &conf,
            "LSU_MIGRATE_OFFER=declined\nLSU_WINE_CHANNEL=prerelease\n",
        );

        merge_conf(&old, &conf).unwrap();
        assert!(!old.exists());
        assert_eq!(
            fs::read_to_string(&conf).unwrap(),
            "LSU_MIGRATE_OFFER=declined\nLSU_WINE_CHANNEL=release\nA=b=c\n"
        );
    }
}
