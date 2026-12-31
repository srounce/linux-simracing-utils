//! Desktop launchers for the programs in the prefix.
//!
//! Wine's launcher writer, winemenubuilder, puts a bare `wine` in every
//! launcher, which is whatever is first on PATH and often the system's Wine.
//! Wine runs it whenever a program saves a shortcut, so a launcher pointed at
//! the bundled Wine could be undone at any time. It is switched off for the
//! prefix, and launchers are only written here, which patches them at once.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::Result;

use crate::context::Ctx;
use crate::layout::{self, which_in, Kind, Layout};
use crate::shortcut;
use crate::tr;

const STAMP_NAME: &str = ".lsu-launchers";
const LEGACY_WRAPPER: &str = "/bin/lsu-launch-wrapper";

/// The stamp records when winemenubuilder was switched off: shortcuts saved
/// after it are the ones that still need a launcher.
pub fn disable_menubuilder(ctx: &Ctx) -> Result<()> {
    ctx.run(ctx.wine().args([
        "reg",
        "add",
        r"HKCU\Software\Wine\DllOverrides",
        "/v",
        "winemenubuilder.exe",
        "/t",
        "REG_SZ",
        "/d",
        "",
        "/f",
    ]));
    ctx.check()?;

    let stamp = ctx.layout.pfx.join(STAMP_NAME);
    if !stamp.exists() {
        File::create(stamp)?;
    }
    Ok(())
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_default())
}

fn desktop_dir(ctx: &Ctx) -> PathBuf {
    let reported = ctx
        .stdout(ctx.cmd("xdg-user-dir").arg("DESKTOP"))
        .map(|printed| printed.trim().to_owned())
        .unwrap_or_default();
    if reported.is_empty() || Path::new(&reported) == home() {
        home().join("Desktop")
    } else {
        PathBuf::from(reported)
    }
}

fn applications_dir() -> PathBuf {
    home().join(".local/share/applications")
}

/// Where Wine writes the launchers for the programs it installs.
fn launcher_roots(ctx: &Ctx) -> [PathBuf; 2] {
    [applications_dir().join("wine/Programs"), desktop_dir(ctx)]
}

/// Every file under `dir` with the extension `ext`, without following links
/// to directories.
fn files_with_extension(dir: &Path, ext: &str, found: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    entries.sort();

    for path in entries {
        let is_dir = fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir());
        if is_dir {
            files_with_extension(&path, ext, found);
        } else if path.extension().is_some_and(|e| e == ext) {
            found.push(path);
        }
    }
}

fn exec_value(text: &str) -> Option<&str> {
    text.lines().find_map(|line| line.strip_prefix("Exec="))
}

/// Quotes `text` for a desktop entry's Exec line. Inside the quotes the
/// shell's special characters take a backslash, and the entry's own string
/// escaping then doubles every backslash.
fn exec_quote(text: &str) -> String {
    let mut quoted = String::from('"');
    for c in text.chars() {
        match c {
            '\\' => quoted.push_str(r"\\\\"),
            '"' | '`' | '$' => {
                quoted.push_str(r"\\");
                quoted.push(c);
            }
            '%' => quoted.push_str("%%"),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// How an Exec line names lsu and this install: `lsu` for the XDG install,
/// and for a portable one `lsu --target-dir "<dir>"`. An lsu that is not on
/// PATH is named by its full path.
fn lsu_command(layout: &Layout) -> String {
    let lsu = match layout::lsu_exe() {
        Some(exe) if !layout::on_path() => exec_quote(&exe.display().to_string()),
        _ => "lsu".to_owned(),
    };
    match layout.kind {
        Kind::Xdg => lsu,
        Kind::Portable => format!(
            "{lsu} --target-dir {}",
            exec_quote(&layout.target.display().to_string())
        ),
    }
}

/// What a launcher's Exec line starts a program with, before the Windows
/// path in double quotes.
pub fn launch_command(layout: &Layout) -> String {
    format!("{} run", lsu_command(layout))
}

/// The install a patched launcher starts its program in.
#[derive(Debug, PartialEq, Eq)]
enum Owner {
    Portable(PathBuf),
    Xdg,
}

impl Owner {
    fn of(layout: &Layout) -> Self {
        match layout.kind {
            Kind::Xdg => Self::Xdg,
            Kind::Portable => Self::Portable(layout.target.clone()),
        }
    }

    fn is_install(&self) -> bool {
        match self {
            Self::Xdg => Layout::xdg().is_install(),
            Self::Portable(dir) => Layout::portable(dir.clone()).is_install(),
        }
    }
}

/// Splits the first word off an Exec value. A word may be in double quotes.
fn first_word(exec: &str) -> (&str, &str) {
    let exec = exec.trim_start();
    if let Some(quoted) = exec.strip_prefix('"') {
        return quoted.split_once('"').unwrap_or((quoted, ""));
    }
    exec.split_once(char::is_whitespace).unwrap_or((exec, ""))
}

/// Splits an Exec value lsu wrote into its install and what `run` is given.
fn lsu_form(exec: &str) -> Option<(Owner, &str)> {
    let (program, rest) = first_word(exec);
    if Path::new(program).file_name()? != "lsu" {
        return None;
    }
    let (word, rest) = first_word(rest);
    match word {
        "run" | "wine" => Some((Owner::Xdg, rest)),
        "--target-dir" => {
            let (dir, rest) = first_word(rest);
            let (word, rest) = first_word(rest);
            matches!(word, "run" | "wine").then(|| (Owner::Portable(PathBuf::from(dir)), rest))
        }
        _ => None,
    }
}

/// Reads the install out of an Exec value lsu or install.sh wrote.
fn owner(exec: &str) -> Option<Owner> {
    // install.sh wrote <dir>/bin/lsu-launch-wrapper "C:\...".
    if let Some(at) = exec.find(LEGACY_WRAPPER) {
        let dir = &exec[..at];
        let start = dir.rfind('"').map_or(0, |quote| quote + 1);
        return Some(Owner::Portable(PathBuf::from(dir[start..].trim_start())));
    }
    lsu_form(exec).map(|(owner, _)| owner)
}

/// A launcher is ours if Wine generated it against our prefix, or if it was
/// already pointed at this install. One pointed at an install that is no
/// longer there is taken over, which repoints the launchers of a folder that
/// was moved. X-LSU-Module marked launchers that once ran Wine directly.
fn is_ours(text: &str, me: &Owner, pfx: &str) -> bool {
    text.lines().any(|line| {
        if line.starts_with("X-LSU-Module=") {
            return true;
        }
        let Some(exec) = line.strip_prefix("Exec=") else {
            return false;
        };
        exec.contains(pfx) || owner(exec).is_some_and(|o| o == *me || !o.is_install())
    })
}

/// The quoted Windows path that ends `exec`, as `"C:\..."` or `"C:\..." ""`.
fn quoted_tail(exec: &str, quote: char) -> Option<&str> {
    let tail = |s: &str| -> Option<usize> {
        let body = s.strip_suffix(quote)?;
        let start = body.rfind(quote)? + quote.len_utf8();
        let path = &body.as_bytes()[start..];
        (path.len() >= 2 && path[0].is_ascii_alphabetic() && path[1] == b':').then_some(start)
    };

    let exec = exec.trim_end();
    let empty_args: String = [quote, quote].iter().collect();
    let without_args = exec
        .strip_suffix(empty_args.as_str())
        .filter(|rest| rest.ends_with(char::is_whitespace))
        .map(str::trim_end);

    for candidate in without_args.into_iter().chain([exec]) {
        if let Some(start) = tail(candidate) {
            return Some(&candidate[start..candidate.len() - quote.len_utf8()]);
        }
    }
    None
}

/// The Windows path a launcher's Exec value starts, written as it goes inside
/// double quotes. Wine writes it in double quotes. KDE rewrites an entry it
/// has saved with single quotes, inside which a backslash is escaped once.
fn launcher_target(exec: &str) -> Option<String> {
    quoted_tail(exec, '"')
        .map(str::to_owned)
        .or_else(|| quoted_tail(exec, '\'').map(|path| path.replace('\\', r"\\")))
}

/// What follows the Wine command in an Exec value: the program and its
/// arguments. Reads the forms Wine, install.sh and lsu write.
fn wine_args<'a>(exec: &'a str, bin: &str) -> Option<&'a str> {
    if let Some((_, args)) = lsu_form(exec) {
        return Some(args);
    }
    let after = |marker: &str| {
        exec.find(marker)
            .map(|at| exec[at + marker.len()..].trim_start_matches('"'))
    };
    after(LEGACY_WRAPPER)
        .or_else(|| after(&format!("\"{bin}/wine\"")))
        .or_else(|| after(" wine "))
        .or_else(|| exec.strip_prefix("wine "))
}

/// The launcher text with its Exec lines going through lsu, so they use the
/// bundled Wine. Wine writes
///   Exec=env "WINEPREFIX=<prefix>" wine "C:\\Program Files\\App\\App.exe"
/// for a program, which becomes `lsu run` so it gets winehub. For a file type
/// it writes other arguments, which go to `lsu wine` as they are. `None` when
/// the line cannot be read.
fn patched(text: &str, bin: &str, lsu: &str) -> Option<String> {
    let kept: String = text
        .split_inclusive('\n')
        .filter(|line| !line.starts_with("X-LSU-Module="))
        .collect();
    let exec = exec_value(&kept)?;

    let value = match launcher_target(exec) {
        Some(target) => format!("{lsu} run \"{target}\""),
        None => {
            let args = wine_args(exec, bin)?.trim();
            if args.is_empty() {
                return None;
            }
            format!("{lsu} wine {args}")
        }
    };
    if exec == value {
        return Some(kept);
    }

    Some(
        kept.split_inclusive('\n')
            .map(|line| {
                if line.starts_with("Exec=") {
                    let ending = if line.ends_with('\n') { "\n" } else { "" };
                    format!("Exec={value}{ending}")
                } else {
                    line.to_owned()
                }
            })
            .collect(),
    )
}

/// Returns whether the file changed. One already patched is left untouched,
/// timestamp included.
fn patch_launcher(ctx: &Ctx, path: &Path) -> bool {
    let Ok(text) = fs::read_to_string(path) else {
        return false;
    };
    let bin = ctx.layout.bin.display().to_string();
    match patched(&text, &bin, &lsu_command(&ctx.layout)) {
        Some(new) => new != text && fs::write(path, &new).is_ok(),
        None => {
            ctx.warn(tr!(
                "Skipping {path}: cannot parse the Exec line.",
                path = path.display()
            ));
            false
        }
    }
}

/// The entries Wine writes so file types open in a prefix. They sit among
/// every other program's, and every prefix's, so only these names are read.
fn file_type_launchers() -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(applications_dir())
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    name.starts_with("wine-extension-") && name.ends_with(".desktop")
                })
        })
        .collect();
    found.sort();
    found
}

fn patch_all(ctx: &Ctx) -> bool {
    let pfx = ctx.layout.pfx.display().to_string();
    let me = Owner::of(&ctx.layout);
    let mut changed = false;

    let mut launchers = file_type_launchers();
    for root in launcher_roots(ctx) {
        files_with_extension(&root, "desktop", &mut launchers);
    }
    for path in launchers {
        let ours = fs::read_to_string(&path).is_ok_and(|text| is_ours(&text, &me, &pfx));
        if ours && patch_launcher(ctx, &path) {
            changed = true;
        }
    }
    changed
}

/// The launcher winemenubuilder writes for a shortcut in the prefix: Start
/// Menu entries under the applications menu, desktop shortcuts on the
/// desktop. It ignores a shortcut anywhere else.
fn shortcut_launcher(lnk: &str, applications: &Path, desktop: &Path) -> Option<PathBuf> {
    let stem = lnk.strip_suffix(".lnk")?;
    if let Some((_, rel)) = stem.split_once("/Start Menu/") {
        return Some(applications.join("wine").join(format!("{rel}.desktop")));
    }
    if stem.contains("/Desktop/") {
        let name = stem.rsplit('/').next()?;
        return Some(desktop.join(format!("{name}.desktop")));
    }
    None
}

fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Where programs in the prefix save shortcuts.
fn shortcut_roots(pfx: &Path) -> Vec<PathBuf> {
    let drive_c = pfx.join("drive_c");
    let mut roots = vec![drive_c.join("ProgramData/Microsoft/Windows/Start Menu")];

    let mut users: Vec<PathBuf> = fs::read_dir(drive_c.join("users"))
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    users.sort();
    for user in &users {
        roots.push(user.join("AppData/Roaming/Microsoft/Windows/Start Menu"));
    }
    for user in &users {
        roots.push(user.join("Desktop"));
    }
    roots
}

/// The prefix's shortcuts in its Start Menu and Desktop folders. The user's
/// Desktop links to the real desktop, which every prefix saves to, so a
/// shortcut outside the prefix counts only if it points at a file inside.
pub(crate) fn shortcuts(pfx: &Path) -> Vec<PathBuf> {
    let Ok(drive_c) = fs::canonicalize(pfx.join("drive_c")) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for root in shortcut_roots(pfx) {
        if root.is_dir() {
            files_with_extension(&root, "lnk", &mut found);
        }
    }
    found.retain(|lnk| {
        fs::canonicalize(lnk).is_ok_and(|file| file.starts_with(&drive_c))
            || windows_path(pfx, lnk)
                .is_some_and(|windows| shortcut::target_on_c(pfx, lnk, &windows).is_some())
    });
    found
}

/// A file on the prefix's C: drive, as Windows names it.
pub(crate) fn windows_path(pfx: &Path, file: &Path) -> Option<String> {
    let rel = file.strip_prefix(pfx.join("drive_c")).ok()?;
    Some(format!(
        r"C:\{}",
        rel.display().to_string().replace('/', r"\")
    ))
}

/// Writes launchers for the shortcuts saved since the last run that do not
/// have one yet, as Wine would have. One that exists is left as it is, and
/// one the user deleted only comes back if its program saves the shortcut
/// again. Does nothing in a prefix that still runs winemenubuilder itself.
/// Returns whether winemenubuilder ran, and the launchers it wrote.
fn generate(ctx: &Ctx) -> (bool, Vec<PathBuf>) {
    let pfx = &ctx.layout.pfx;
    let stamp = pfx.join(STAMP_NAME);
    let next = pfx.join(format!("{STAMP_NAME}.next"));
    let Some(since) = modified(&stamp) else {
        return (false, Vec::new());
    };

    // Taken now, so a shortcut saved while this runs is picked up next time.
    let _ = File::create(&next);

    let applications = applications_dir();
    let desktop = desktop_dir(ctx);
    let (mut ran, mut failed, mut written) = (false, false, Vec::new());

    for lnk in shortcuts(pfx) {
        if modified(&lnk).is_none_or(|at| at <= since) {
            continue;
        }
        let Some(launcher) = shortcut_launcher(&lnk.display().to_string(), &applications, &desktop)
        else {
            continue;
        };
        if launcher.exists() {
            continue;
        }
        let Some(windows) = windows_path(pfx, &lnk) else {
            continue;
        };

        // Not with -w, as Wine runs it: a shortcut it finds no icon for
        // then waits for its parent to exit, and its parent waits for it.
        let mut cmd = ctx.cmd("timeout");
        cmd.arg("60")
            .arg(ctx.layout.bin.join("wine"))
            .args(["winemenubuilder.exe", &windows])
            .env("WINEDLLOVERRIDES", "winemenubuilder.exe=b");
        if ctx.run(&mut cmd) {
            ran = true;
            if launcher.exists() {
                written.push(launcher);
            }
        } else if ctx.stopped() {
            failed = true;
            break;
        } else {
            ctx.warn(tr!(
                "Could not write a launcher for {windows}. See {log}.",
                windows,
                log = ctx.layout.install_log().display()
            ));
            failed = true;
        }
    }

    // Left as it was after a failure, so that shortcut is tried again.
    if failed {
        let _ = fs::remove_file(&next);
    } else {
        let _ = fs::rename(&next, &stamp);
    }
    (ran, written)
}

fn refresh_desktop_database(ctx: &Ctx) {
    let applications = applications_dir().display().to_string();
    let tools: [(&str, &[&str]); 4] = [
        ("update-desktop-database", &[applications.as_str()]),
        ("kbuildsycoca6", &["--noincremental"]),
        ("kbuildsycoca5", &["--noincremental"]),
        ("xdg-desktop-menu", &["forceupdate"]),
    ];

    let mut any = false;
    for (tool, args) in tools {
        if ctx.stopped() {
            return;
        }
        if let Some(program) = which_in(tool, &ctx.path_env()) {
            ctx.run(ctx.cmd(program).args(args));
            any = true;
        }
    }
    if !any {
        ctx.warn(tr!("Could not refresh the application menu: update-desktop-database, kbuildsycoca and xdg-desktop-menu not found."));
    }
}

/// Writes launchers for new shortcuts and points every launcher for this
/// prefix at the bundled Wine through `lsu run`, or with `only_new`
/// just the ones it wrote. Patching all of them also repoints the launchers
/// of an install that was moved. A stopped run leaves the rest for the next.
pub fn update(ctx: &Ctx, only_new: bool) {
    let (ran, written) = generate(ctx);
    let mut changed = ran;
    if ctx.stopped() {
        return;
    }

    if only_new {
        for launcher in &written {
            patch_launcher(ctx, launcher);
        }
    } else if patch_all(ctx) {
        changed = true;
    }
    if changed {
        refresh_desktop_database(ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BIN: &str = "/opt/lsu/bin";
    const LSU: &str = "lsu --target-dir \"/opt/lsu\"";

    #[test]
    fn reads_the_windows_path_an_exec_value_ends_with() {
        let target = |exec| launcher_target(exec);
        assert_eq!(
            target(r#"env "WINEPREFIX=/p" wine "C:\\Program Files\\App\\App.exe""#).as_deref(),
            Some(r"C:\\Program Files\\App\\App.exe")
        );
        assert_eq!(
            target(r#"env "WINEPREFIX=/p" wine "C:\\a\\b.lnk" "" "#).as_deref(),
            Some(r"C:\\a\\b.lnk")
        );
        assert_eq!(
            target(r"env 'WINEPREFIX=/p' wine 'C:\a\b.lnk' ''").as_deref(),
            Some(r"C:\\a\\b.lnk")
        );
        assert_eq!(
            target(r#"/opt/lsu/bin/lsu-launch-wrapper "C:\\a.exe""#).as_deref(),
            Some(r"C:\\a.exe")
        );
        assert_eq!(target(r#"wine "C:\\a.exe" --flag"#), None);
        assert_eq!(target(r#"wine "relative.exe""#), None);
        assert_eq!(target("wine notepad"), None);
    }

    #[test]
    fn rebuilds_the_exec_line_around_the_windows_path() {
        let text = "[Desktop Entry]\nName=App\nExec=env \"WINEPREFIX=/p\" wine \"C:\\\\App\\\\App.exe\"\nX-LSU-Module=rsf\nType=Application\n";
        let new = patched(text, BIN, LSU).unwrap();
        assert_eq!(
            new,
            "[Desktop Entry]\nName=App\nExec=lsu --target-dir \"/opt/lsu\" run \"C:\\\\App\\\\App.exe\"\nType=Application\n"
        );
        assert_eq!(patched(&new, BIN, LSU).unwrap(), new);
    }

    #[test]
    fn repoints_a_launcher_install_sh_wrapped() {
        let text = "Exec=/old/bin/lsu-launch-wrapper \"C:\\\\a.lnk\"\n";
        assert_eq!(
            patched(text, BIN, "lsu").unwrap(),
            "Exec=lsu run \"C:\\\\a.lnk\"\n"
        );
    }

    #[test]
    fn keeps_what_follows_the_wine_command() {
        // A file type association, which ends in a field code, not a path.
        let text = "Exec=env \"WINEPREFIX=/opt/lsu/pfx\" wine start /ProgIDOpen \"regfile\" %f\n";
        let new = patched(text, BIN, LSU).unwrap();
        assert_eq!(
            new,
            "Exec=lsu --target-dir \"/opt/lsu\" wine start /ProgIDOpen \"regfile\" %f\n"
        );
        assert_eq!(patched(&new, BIN, LSU).unwrap(), new);

        // The same entry from an install that has since moved.
        let moved = "Exec=\"/x/lsu\" --target-dir \"/old\" run start /ProgIDOpen \"regfile\" %f\n";
        assert_eq!(patched(moved, BIN, LSU).unwrap(), new);

        // What earlier versions made of a line they could not wrap.
        let bare = "Exec=env FOO=1 \"/opt/lsu/bin/wine\" notepad\n";
        assert_eq!(
            patched(bare, BIN, "lsu").unwrap(),
            "Exec=lsu wine notepad\n"
        );

        assert_eq!(patched("Exec=steam -applaunch 1\n", BIN, LSU), None);
        assert_eq!(patched("Name=no exec line\n", BIN, LSU), None);
    }

    #[test]
    fn a_launcher_is_written_the_same_in_any_language() {
        let layout = Layout::portable(PathBuf::from("/opt/lsu"));
        let written = || {
            let program = "[Desktop Entry]\nName=App\nExec=env \"WINEPREFIX=/opt/lsu/pfx\" wine \"C:\\\\App\\\\App.exe\"\nType=Application\n";
            let file_type =
                "Exec=env \"WINEPREFIX=/opt/lsu/pfx\" wine start /ProgIDOpen \"regfile\" %f\n";
            let lsu = lsu_command(&layout);
            [program, file_type].map(|text| patched(text, BIN, &lsu).unwrap())
        };
        let english = written();
        assert!(english[0].contains("--target-dir \"/opt/lsu\" run \"C:\\\\App\\\\App.exe\"\n"));
        crate::i18n::pseudo::with(|| {
            assert_eq!(crate::frontend::Cancelled.to_string(), "«Cancelled.»");
            assert_eq!(written(), english);
        });
    }

    #[test]
    fn reads_the_install_a_launcher_belongs_to() {
        let portable = |dir: &str| Some(Owner::Portable(PathBuf::from(dir)));
        assert_eq!(owner(r#"lsu run "C:\\a.lnk""#), Some(Owner::Xdg));
        assert_eq!(
            owner(r#"lsu --target-dir "/my sims" run "C:\\a.lnk""#),
            portable("/my sims")
        );
        assert_eq!(
            owner(r#""/opt/tools/lsu" --target-dir "/t" run "C:\\a.lnk""#),
            portable("/t")
        );
        assert_eq!(
            owner(r#"/t/bin/lsu-launch-wrapper "C:\\a.lnk""#),
            portable("/t")
        );
        assert_eq!(owner(r#"env "WINEPREFIX=/t/pfx" wine "C:\\a.lnk""#), None);
        assert_eq!(owner(r#"notlsu run "C:\\a.lnk""#), None);
    }

    #[test]
    fn recognises_launchers_for_the_install() {
        let me = Owner::Portable(PathBuf::from("/t"));
        let ours = |text| is_ours(text, &me, "/t/pfx");
        assert!(ours("Exec=env \"WINEPREFIX=/t/pfx\" wine x\n"));
        assert!(ours("Exec=lsu --target-dir \"/t\" run \"C:\\\\a.lnk\"\n"));
        assert!(ours("Name=x\nX-LSU-Module=rsf\n"));
        // An install that is no longer there, as after moving the folder.
        assert!(ours(
            "Exec=/nowhere/bin/lsu-launch-wrapper \"C:\\\\a.lnk\"\n"
        ));
        assert!(!ours("Exec=env \"WINEPREFIX=/other\" wine x\n"));
    }

    #[test]
    fn quotes_paths_for_an_exec_line() {
        assert_eq!(exec_quote("/my sims"), "\"/my sims\"");
        assert_eq!(exec_quote("/a$b"), "\"/a\\\\$b\"");
        assert_eq!(exec_quote("/50%"), "\"/50%%\"");
    }

    #[test]
    fn maps_shortcuts_to_the_launchers_wine_writes() {
        let (apps, desktop) = (Path::new("/h/apps"), Path::new("/h/Desktop"));
        let launcher = |lnk| shortcut_launcher(lnk, apps, desktop);
        assert_eq!(
            launcher(
                "/p/drive_c/ProgramData/Microsoft/Windows/Start Menu/Programs/SimHub/SimHub.lnk"
            ),
            Some(PathBuf::from("/h/apps/wine/Programs/SimHub/SimHub.desktop"))
        );
        assert_eq!(
            launcher("/p/drive_c/users/s/Desktop/CrewChief.lnk"),
            Some(PathBuf::from("/h/Desktop/CrewChief.desktop"))
        );
        assert_eq!(launcher("/p/drive_c/Program Files/App/readme.lnk"), None);
        assert_eq!(launcher("/p/drive_c/users/s/Desktop/notes.txt"), None);
    }
}
