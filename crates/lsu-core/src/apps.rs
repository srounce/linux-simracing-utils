//! The programs a user can start: the shortcuts in the prefix's Start Menu
//! and Desktop folders, which is where installers put them. A shortcut on
//! the desktop the prefixes share is listed only if its program is here.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};

use crate::layout::Layout;
use crate::{launchers, run, session, text, tr};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    /// The shortcut's file name without `.lnk`.
    pub name: String,
    /// The shortcut as Windows names it, `C:\...\Name.lnk`.
    pub shortcut: String,
}

impl App {
    /// What `run` is given to start the app with `args`. It starts the
    /// shortcut's program with the shortcut's own arguments, then `args`.
    pub fn command(&self, args: &[OsString]) -> Vec<OsString> {
        let mut command = vec![OsString::from(&self.shortcut)];
        command.extend(args.iter().cloned());
        command
    }
}

/// The apps in the prefix, sorted by name. A name found in several folders
/// is listed once, and uninstallers are left out.
pub fn list(layout: &Layout) -> Vec<App> {
    let mut apps: Vec<App> = Vec::new();
    for lnk in launchers::shortcuts(&layout.pfx) {
        let Some(name) = lnk.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let key = name.to_lowercase();
        if key.contains("uninstall") || apps.iter().any(|app| app.name.to_lowercase() == key) {
            continue;
        }
        if let Some(shortcut) = launchers::windows_path(&layout.pfx, &lnk) {
            apps.push(App {
                name: name.to_owned(),
                shortcut,
            });
        }
    }
    apps.sort_by_key(|app| app.name.to_lowercase());
    apps
}

/// The app called `name`, or else the only one whose name starts with it.
/// Case is ignored.
pub fn find<'a>(apps: &'a [App], name: &str) -> Result<&'a App> {
    if apps.is_empty() {
        bail!(tr!(
            "No apps found. Add a program with `lsu plugin add` first."
        ));
    }
    let wanted = name.to_lowercase();
    if let Some(app) = apps.iter().find(|app| app.name.to_lowercase() == wanted) {
        return Ok(app);
    }
    let matches: Vec<&App> = apps
        .iter()
        .filter(|app| app.name.to_lowercase().starts_with(&wanted))
        .collect();
    let names = |apps: &mut dyn Iterator<Item = &App>| text::join(apps.map(|app| &app.name));
    match matches.as_slice() {
        [app] => Ok(app),
        [] => bail!(tr!(
            "No app named '{name}'. Available: {apps}.",
            name,
            apps = names(&mut apps.iter())
        )),
        several => bail!(tr!(
            "'{name}' matches several apps: {apps}.",
            name,
            apps = names(&mut several.iter().copied())
        )),
    }
}

/// `lsu app run`: runs the app called `name` as `lsu run` would and returns
/// its exit status.
pub fn run(target_dir: Option<&Path>, name: &str, args: &[OsString]) -> Result<i32> {
    let layout = session::installed(target_dir)?;
    let apps = list(&layout);
    let app = find(&apps, name)?;
    run::run(target_dir, &app.command(args))
}

/// Starts `app` with winehub and returns at once, for a frontend that stays
/// up. Returns the log file its output goes to.
pub fn start(layout: &Layout, app: &App, args: &[OsString]) -> Result<PathBuf> {
    run::start_detached(layout, &app.command(args))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const START_MENU: &str = "drive_c/ProgramData/Microsoft/Windows/Start Menu/Programs";
    const USER_MENU: &str = "drive_c/users/u/AppData/Roaming/Microsoft/Windows/Start Menu/Programs";
    const DESKTOP: &str = "drive_c/users/u/Desktop";

    fn prefix(shortcuts: &[&str]) -> (tempfile::TempDir, Layout) {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::portable(dir.path().to_owned());
        for shortcut in shortcuts {
            let path = layout.pfx.join(shortcut);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        (dir, layout)
    }

    fn names(apps: &[App]) -> Vec<&str> {
        apps.iter().map(|app| app.name.as_str()).collect()
    }

    #[test]
    fn lists_shortcuts_once_each_sorted_without_uninstallers() {
        let (_dir, layout) = prefix(&[
            &format!("{START_MENU}/SimHub/SimHub.lnk"),
            &format!("{START_MENU}/SimHub/Uninstall SimHub.lnk"),
            &format!("{START_MENU}/SimHub/SimHub Uninstaller.lnk"),
            &format!("{START_MENU}/SimHub/readme.txt"),
            &format!("{USER_MENU}/crewchief.lnk"),
            &format!("{DESKTOP}/SimHub.lnk"),
            &format!("{DESKTOP}/Pit House.lnk"),
            "drive_c/Program Files/App/Elsewhere.lnk",
        ]);
        let apps = list(&layout);
        assert_eq!(names(&apps), ["crewchief", "Pit House", "SimHub"]);
        assert_eq!(
            apps[2].shortcut,
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\SimHub\SimHub.lnk"
        );
        assert_eq!(apps[1].shortcut, r"C:\users\u\Desktop\Pit House.lnk");
        assert_eq!(
            apps[1].command(&["--flag".into()]),
            [r"C:\users\u\Desktop\Pit House.lnk", "--flag"]
        );
    }

    // Saved in a Wine prefix. One starts cmd.exe, the other iexplore.exe.
    const TO_CMD: &[u8] = include_bytes!("fixtures/plain.lnk");
    const TO_IEXPLORE: &[u8] = include_bytes!("fixtures/quoted.lnk");
    const CORRUPT: &[u8] = b"\x4c\0\0\0junk";

    #[test]
    fn lists_a_shared_desktop_shortcut_only_when_its_program_is_here() {
        use std::os::unix::fs::symlink;

        let (_dir, layout) = prefix(&["drive_c/windows/system32/cmd.exe"]);
        let pfx = &layout.pfx;
        fs::create_dir_all(pfx.join("dosdevices")).unwrap();
        symlink("../drive_c", pfx.join("dosdevices/c:")).unwrap();

        // As Wine sets a prefix up: the user's Desktop is the real one.
        let desktop = tempfile::tempdir().unwrap();
        fs::create_dir_all(pfx.join("drive_c/users/u")).unwrap();
        symlink(desktop.path(), pfx.join(DESKTOP)).unwrap();
        let public = pfx.join("drive_c/users/Public/Desktop");
        let menu = pfx.join(START_MENU);
        fs::create_dir_all(&public).unwrap();
        fs::create_dir_all(&menu).unwrap();

        for (folder, name, bytes) in [
            (desktop.path(), "Here", TO_CMD),
            (desktop.path(), "Other Prefix", TO_IEXPLORE),
            (desktop.path(), "Corrupt", CORRUPT),
            (menu.as_path(), "Menu Gone", TO_IEXPLORE),
            (menu.as_path(), "Menu Unread", CORRUPT),
            (public.as_path(), "Public Unread", CORRUPT),
        ] {
            fs::write(folder.join(format!("{name}.lnk")), bytes).unwrap();
        }

        let apps = list(&layout);
        assert_eq!(
            names(&apps),
            ["Here", "Menu Gone", "Menu Unread", "Public Unread"]
        );
        assert_eq!(apps[0].shortcut, r"C:\users\u\Desktop\Here.lnk");
        assert!(find(&apps, "other").is_err());
    }

    #[test]
    fn a_prefix_without_shortcuts_has_no_apps() {
        let (_dir, layout) = prefix(&[]);
        assert!(list(&layout).is_empty());
        let err = find(&[], "simhub").unwrap_err().to_string();
        assert!(err.contains("No apps found") && err.contains("lsu plugin add"));
    }

    #[test]
    fn finds_an_app_by_name_or_unique_prefix() {
        let (_dir, layout) = prefix(&[
            &format!("{START_MENU}/SimHub.lnk"),
            &format!("{START_MENU}/SimHub Dash Studio.lnk"),
            &format!("{START_MENU}/CrewChief.lnk"),
        ]);
        let apps = list(&layout);
        let found = |name| find(&apps, name).map(|app| app.name.as_str());

        assert_eq!(found("simhub").unwrap(), "SimHub");
        assert_eq!(found("SIMHUB D").unwrap(), "SimHub Dash Studio");
        assert_eq!(found("crew").unwrap(), "CrewChief");

        let several = found("sim").unwrap_err().to_string();
        assert_eq!(
            several,
            "'sim' matches several apps: SimHub, SimHub Dash Studio."
        );
        let none = found("pithouse").unwrap_err().to_string();
        assert_eq!(
            none,
            "No app named 'pithouse'. Available: CrewChief, SimHub, SimHub Dash Studio."
        );
    }
}
