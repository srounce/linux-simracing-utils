//! Windows shortcuts (`.lnk`, MS-SHLLINK): reading the program one starts,
//! so lsu can start it itself and get its exit status back.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

const HEADER_SIZE: usize = 0x4c;
const LINK_CLSID: [u8; 16] = [
    0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];
const MY_COMPUTER: [u8; 16] = [
    0xe0, 0x4f, 0xd0, 0x20, 0xea, 0x3a, 0x69, 0x10, 0xa2, 0xd8, 0x08, 0x00, 0x2b, 0x30, 0x30, 0x9d,
];

const HAS_ID_LIST: u32 = 0x01;
const HAS_LINK_INFO: u32 = 0x02;
const HAS_NAME: u32 = 0x04;
const HAS_RELATIVE_PATH: u32 = 0x08;
const HAS_WORKING_DIR: u32 = 0x10;
const HAS_ARGUMENTS: u32 = 0x20;
const IS_UNICODE: u32 = 0x80;

/// The parts of a shortcut that say what to start.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shortcut {
    /// The target's full Windows path, from LinkInfo or else the item list.
    pub target: Option<String>,
    /// The target relative to the folder the shortcut is in.
    pub relative_path: Option<String>,
    /// The stored arguments, as one command line.
    pub arguments: String,
    pub working_dir: Option<String>,
}

fn u16_at(data: &[u8], at: usize) -> Option<usize> {
    let bytes = data.get(at..at.checked_add(2)?)?;
    Some(u16::from_le_bytes([bytes[0], bytes[1]]) as usize)
}

fn u32_at(data: &[u8], at: usize) -> Option<usize> {
    let bytes = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize)
}

/// ANSI text is in a code page the shortcut does not name, so only ASCII
/// is accepted.
fn ansi(bytes: &[u8]) -> Option<String> {
    bytes
        .is_ascii()
        .then(|| String::from_utf8_lossy(bytes).into_owned())
}

fn utf16(bytes: &[u8]) -> Option<String> {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    String::from_utf16(&units).ok()
}

/// The NUL-terminated ANSI string at `at`.
fn ansi_z(data: &[u8], at: usize) -> Option<String> {
    let rest = data.get(at..)?;
    let end = rest.iter().position(|&byte| byte == 0)?;
    ansi(&rest[..end])
}

/// The NUL-terminated UTF-16 string at `at`.
fn utf16_z(data: &[u8], at: usize) -> Option<String> {
    let rest = data.get(at..)?;
    let (pairs, _) = rest.as_chunks::<2>();
    let end = pairs.iter().position(|pair| *pair == [0, 0])?;
    utf16(&rest[..end * 2])
}

/// The target path in a LinkInfo block, for a target on a local drive.
fn link_info_path(info: &[u8]) -> Option<String> {
    let header = u32_at(info, 4)?;
    let flags = u32_at(info, 8)?;
    if flags & 1 == 0 {
        return None;
    }
    // Headers of 0x24 bytes and up also give the offsets of Unicode copies.
    let wide = |field| match u32_at(info, field) {
        Some(at) if header >= 0x24 && at != 0 => utf16_z(info, at),
        _ => None,
    };
    let base = wide(28).or_else(|| ansi_z(info, u32_at(info, 16)?))?;
    let suffix = wide(32)
        .or_else(|| ansi_z(info, u32_at(info, 24)?))
        .unwrap_or_default();
    Some(base + &suffix).filter(|path| !path.is_empty())
}

/// The name of a file or folder item. The long name is in an extension
/// block that the item's last two bytes give the offset of.
fn file_item_name(item: &[u8]) -> Option<String> {
    let long = || {
        let block = u16_at(item, item.len().checked_sub(2)?)?;
        let version = u16_at(item, block + 2)?;
        let signature = u32_at(item, block + 4)?;
        // Wine writes the Windows XP layout without its version or signature.
        let name = match (signature, version) {
            (0, 0) | (0xbeef_0004, 3) => 20,
            (0xbeef_0004, 7) => 38,
            (0xbeef_0004, 8) => 42,
            (0xbeef_0004, 9) => 46,
            _ => return None,
        };
        if block < 14 {
            return None;
        }
        utf16_z(&item[..item.len() - 2], block + name)
    };
    let short = || {
        if item.get(2)? & 0x04 != 0 {
            utf16_z(item, 14)
        } else {
            ansi_z(item, 14)
        }
    };
    long().or_else(short).filter(|name| !name.is_empty())
}

/// The path an item list names, when it is a file on a drive: My Computer,
/// a drive, then folders down to the file.
fn id_list_path(mut list: &[u8]) -> Option<String> {
    let mut path = String::new();
    let mut seen_drive = false;
    loop {
        let size = u16_at(list, 0)?;
        if size == 0 {
            break;
        }
        let item = list.get(..size)?;
        list = &list[size..];
        let kind = *item.get(2)?;
        match kind & 0x70 {
            0x10 if path.is_empty() && !seen_drive => {
                if kind != 0x1f || item.get(4..20)? != MY_COMPUTER {
                    return None;
                }
            }
            0x20 if !seen_drive => {
                let drive = ansi_z(item, 3)?;
                path = drive.trim_end_matches('\\').to_owned();
                seen_drive = true;
            }
            0x30 if seen_drive => {
                path.push('\\');
                path.push_str(&file_item_name(item)?);
            }
            _ => return None,
        }
    }
    (seen_drive && path.len() > 2).then_some(path)
}

/// Reads a shortcut. `None` when `data` is not one or is cut short.
pub fn parse(data: &[u8]) -> Option<Shortcut> {
    if u32_at(data, 0)? != HEADER_SIZE || data.get(4..20)? != LINK_CLSID {
        return None;
    }
    let flags = u32_at(data, 20)? as u32;
    let mut at = HEADER_SIZE;
    let mut shortcut = Shortcut::default();

    if flags & HAS_ID_LIST != 0 {
        let size = u16_at(data, at)?;
        let list = data.get(at + 2..at + 2 + size)?;
        shortcut.target = id_list_path(list);
        at += 2 + size;
    }
    if flags & HAS_LINK_INFO != 0 {
        let size = u32_at(data, at)?;
        let info = data.get(at..at.checked_add(size)?)?;
        if let Some(path) = link_info_path(info) {
            shortcut.target = Some(path);
        }
        at += size;
    }

    let unicode = flags & IS_UNICODE != 0;
    let mut string = |present: u32| -> Option<Option<String>> {
        if flags & present == 0 {
            return Some(None);
        }
        let count = u16_at(data, at)?;
        let size = if unicode { count * 2 } else { count };
        let bytes = data.get(at + 2..at + 2 + size)?;
        at += 2 + size;
        let text = if unicode { utf16(bytes) } else { ansi(bytes) }?;
        // Wine counts a closing NUL into the length.
        let text = text.trim_end_matches('\0');
        Some((!text.is_empty()).then(|| text.to_owned()))
    };
    string(HAS_NAME)?;
    shortcut.relative_path = string(HAS_RELATIVE_PATH)?;
    shortcut.working_dir = string(HAS_WORKING_DIR)?;
    shortcut.arguments = string(HAS_ARGUMENTS)?.unwrap_or_default();
    Some(shortcut)
}

/// Splits a command line's arguments the way Windows programs do.
pub fn split_arguments(line: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut arg = String::new();
    let (mut quoted, mut started) = (false, false);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                let mut slashes = 1;
                while chars.next_if_eq(&'\\').is_some() {
                    slashes += 1;
                }
                // Backslashes only escape when a quote follows them.
                if chars.peek() == Some(&'"') {
                    arg.extend(std::iter::repeat_n('\\', slashes / 2));
                    if slashes % 2 == 1 {
                        chars.next();
                        arg.push('"');
                    }
                } else {
                    arg.extend(std::iter::repeat_n('\\', slashes));
                }
                started = true;
            }
            '"' if quoted && chars.next_if_eq(&'"').is_some() => arg.push('"'),
            '"' => {
                quoted = !quoted;
                started = true;
            }
            ' ' | '\t' if !quoted => {
                if started {
                    args.push(std::mem::take(&mut arg));
                    started = false;
                }
            }
            c => {
                arg.push(c);
                started = true;
            }
        }
    }
    if started {
        args.push(arg);
    }
    args
}

/// A drive letter and what follows it, for `X:\...` and `X:/...`.
fn split_drive(windows: &str) -> Option<(char, &str)> {
    let mut chars = windows.chars();
    let drive = chars.next().filter(char::is_ascii_alphabetic)?;
    let rest = chars.as_str().strip_prefix(':')?;
    rest.starts_with(['\\', '/']).then_some((drive, rest))
}

/// The file or folder in the prefix that a Windows path names. Case is
/// ignored, as Windows ignores it.
pub fn unix_path(pfx: &Path, windows: &str) -> Option<PathBuf> {
    let (drive, rest) = split_drive(windows)?;
    let mut path = pfx
        .join("dosdevices")
        .join(format!("{}:", drive.to_ascii_lowercase()));
    for part in rest.split(['\\', '/']) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return None;
        }
        let exact = path.join(part);
        path = if exact.symlink_metadata().is_ok() {
            exact
        } else {
            let wanted = part.to_lowercase();
            fs::read_dir(&path)
                .ok()?
                .filter_map(|entry| entry.ok())
                .find(|entry| entry.file_name().to_string_lossy().to_lowercase() == wanted)?
                .path()
        };
    }
    path.exists().then_some(path)
}

/// `relative` taken from the Windows folder `dir`, with `.` and `..` resolved.
fn join_relative(dir: &str, relative: &str) -> Option<String> {
    let (drive, rest) = split_drive(dir)?;
    let mut parts: Vec<&str> = rest.split(['\\', '/']).filter(|p| !p.is_empty()).collect();
    for part in relative.split(['\\', '/']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(format!("{drive}:\\{}", parts.join("\\")))
}

fn is_shortcut(name: &str) -> bool {
    name.len() > 4
        && name.is_char_boundary(name.len() - 4)
        && name[name.len() - 4..].eq_ignore_ascii_case(".lnk")
}

/// Wine starts these itself. Anything else it opens through the shell, as it
/// does a shortcut. `.com` is left out because URLs end in it.
fn is_program(target: &str) -> bool {
    target.to_lowercase().ends_with(".exe")
}

/// The Windows paths a shortcut may mean, the stored one first. `folder` is
/// the Windows folder the shortcut is in.
fn targets(shortcut: &Shortcut, folder: Option<&str>) -> Vec<String> {
    let relative = folder
        .zip(shortcut.relative_path.as_deref())
        .and_then(|(folder, relative)| join_relative(folder, relative));
    shortcut
        .target
        .clone()
        .into_iter()
        .chain(relative)
        .collect()
}

/// The file on the prefix's own C: drive that the shortcut `file` points at.
/// `lnk` is its Windows path. Drives and folders linked out of the prefix do
/// not count, since every prefix shares them.
pub fn target_on_c(pfx: &Path, file: &Path, lnk: &str) -> Option<PathBuf> {
    let drive_c = fs::canonicalize(pfx.join("drive_c")).ok()?;
    let shortcut = parse(&fs::read(file).ok()?)?;
    let folder = lnk.rfind(['\\', '/']).map(|end| &lnk[..end]);
    targets(&shortcut, folder)
        .into_iter()
        .filter_map(|target| fs::canonicalize(unix_path(pfx, &target)?).ok())
        .find(|target| target.is_file() && target.starts_with(&drive_c))
}

/// How to start a shortcut's program without the shortcut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    /// The program's Windows path, then the arguments the shortcut stores.
    pub command: Vec<OsString>,
    /// The shortcut's working directory, as the folder it is in the prefix.
    pub dir: Option<PathBuf>,
}

/// Reads the shortcut `lnk`, a Windows path in the prefix or a Unix path.
/// `None` unless it starts a program that is there, which leaves URLs,
/// documents, folders and unreadable shortcuts for Wine to open.
pub fn launch(pfx: &Path, lnk: &str) -> Option<Launch> {
    if !is_shortcut(lnk) {
        return None;
    }
    let (file, folder) = if lnk.starts_with('/') {
        (PathBuf::from(lnk), None)
    } else {
        let end = lnk.rfind(['\\', '/'])?;
        (unix_path(pfx, lnk)?, Some(&lnk[..end]))
    };
    let shortcut = parse(&fs::read(file).ok()?)?;

    let target = targets(&shortcut, folder).into_iter().find(|target| {
        is_program(target) && unix_path(pfx, target).is_some_and(|file| file.is_file())
    })?;

    let mut command = vec![OsString::from(target)];
    command.extend(
        split_arguments(&shortcut.arguments)
            .into_iter()
            .map(OsString::from),
    );
    let dir = shortcut
        .working_dir
        .and_then(|dir| unix_path(pfx, &dir))
        .filter(|dir| dir.is_dir());
    Some(Launch { command, dir })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    const CMD: &str = r"C:\windows\system32\cmd.exe";

    // Saved in a Wine prefix by a VBScript calling WScript.Shell.CreateShortcut.
    const PLAIN: &[u8] = include_bytes!("fixtures/plain.lnk");
    const EXIT7: &[u8] = include_bytes!("fixtures/exit7.lnk");
    const IN_DIR: &[u8] = include_bytes!("fixtures/in-dir.lnk");
    const QUOTED: &[u8] = include_bytes!("fixtures/quoted.lnk");
    const WEB: &[u8] = include_bytes!("fixtures/web.lnk");

    #[test]
    fn reads_shortcuts_wine_saved() {
        assert_eq!(
            parse(PLAIN).unwrap(),
            Shortcut {
                target: Some(CMD.into()),
                ..Shortcut::default()
            }
        );
        assert_eq!(
            parse(EXIT7).unwrap(),
            Shortcut {
                target: Some(CMD.into()),
                arguments: "/c exit 7".into(),
                ..Shortcut::default()
            }
        );
        assert_eq!(
            parse(IN_DIR).unwrap(),
            Shortcut {
                target: Some(CMD.into()),
                arguments: r"/c cd > C:\lnktest\cwd.txt".into(),
                working_dir: Some(r"C:\Program Files\Common Files".into()),
                ..Shortcut::default()
            }
        );
        assert_eq!(
            parse(QUOTED).unwrap(),
            Shortcut {
                target: Some(r"C:\Program Files\Internet Explorer\iexplore.exe".into()),
                arguments: r#"-a "two words" c"#.into(),
                working_dir: Some(r"C:\lnktest".into()),
                ..Shortcut::default()
            }
        );
    }

    // Wine stores a URL as a file under the folder the shortcut was saved from.
    #[test]
    fn a_shortcut_to_a_url_has_no_program() {
        let web = parse(WEB).unwrap();
        assert_eq!(
            web.target.as_deref(),
            Some(r"C:\lnktest\https:\example.com")
        );
        assert!(!is_program(web.target.as_deref().unwrap()));
    }

    /// The item list of a real shortcut, which follows the header.
    fn id_list(lnk: &[u8]) -> &[u8] {
        let size = u16_at(lnk, HEADER_SIZE).unwrap();
        &lnk[HEADER_SIZE + 2..HEADER_SIZE + 2 + size]
    }

    #[test]
    fn falls_back_to_the_item_list_without_link_info() {
        assert_eq!(id_list_path(id_list(PLAIN)).as_deref(), Some(CMD));
        assert_eq!(
            id_list_path(id_list(QUOTED)).as_deref(),
            Some(r"C:\Program Files\Internet Explorer\iexplore.exe")
        );
        assert_eq!(id_list_path(id_list(WEB)), None);

        // The same shortcut with its LinkInfo cut out and the flag cleared.
        let list_end = HEADER_SIZE + 2 + id_list(EXIT7).len();
        let info = u32_at(EXIT7, list_end).unwrap();
        let mut lnk = EXIT7[..list_end].to_vec();
        lnk.extend_from_slice(&EXIT7[list_end + info..]);
        lnk[20] &= !(HAS_LINK_INFO as u8);
        assert_eq!(parse(&lnk), parse(EXIT7));
    }

    fn counted(text: &str, unicode: bool) -> Vec<u8> {
        let mut out = (text.chars().count() as u16).to_le_bytes().to_vec();
        if unicode {
            out.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        } else {
            out.extend(text.bytes());
        }
        out
    }

    fn header(flags: u32) -> Vec<u8> {
        let mut lnk = vec![0; HEADER_SIZE];
        lnk[..4].copy_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
        lnk[4..20].copy_from_slice(&LINK_CLSID);
        lnk[20..24].copy_from_slice(&flags.to_le_bytes());
        lnk
    }

    /// A LinkInfo block as Windows writes it, with or without Unicode copies.
    fn link_info(base: &str, suffix: &str, wide: bool) -> Vec<u8> {
        let header: u32 = if wide { 0x24 } else { 0x1c };
        let mut body = Vec::new();
        let mut offsets = Vec::new();
        let mut add = |bytes: Vec<u8>| {
            offsets.push(header + body.len() as u32);
            body.extend(bytes);
        };
        let z = |text: &str| [text.as_bytes(), &[0]].concat();
        let wz = |text: &str| -> Vec<u8> {
            text.encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect()
        };
        if wide {
            // The ANSI copies hold what the code page could not: a "?".
            add(z("C:\\?"));
            add(z(""));
            add(wz(base));
            add(wz(suffix));
        } else {
            add(z(base));
            add(z(suffix));
        }
        let mut info = Vec::new();
        for field in [header + body.len() as u32, header, 1, 0, offsets[0], 0] {
            info.extend(field.to_le_bytes());
        }
        for offset in &offsets[1..] {
            info.extend(offset.to_le_bytes());
        }
        info.extend(body);
        info
    }

    #[test]
    fn reads_ansi_and_unicode_strings() {
        for unicode in [false, true] {
            let flags = HAS_LINK_INFO
                | HAS_NAME
                | HAS_RELATIVE_PATH
                | HAS_WORKING_DIR
                | HAS_ARGUMENTS
                | if unicode { IS_UNICODE } else { 0 };
            let mut lnk = header(flags);
            lnk.extend(link_info(r"C:\Sims\", r"Dash\Dash.exe", false));
            for text in ["A comment", r"..\Dash.exe", r"C:\Sims\Dash", "--tray"] {
                lnk.extend(counted(text, unicode));
            }
            assert_eq!(
                parse(&lnk).unwrap(),
                Shortcut {
                    target: Some(r"C:\Sims\Dash\Dash.exe".into()),
                    relative_path: Some(r"..\Dash.exe".into()),
                    arguments: "--tray".into(),
                    working_dir: Some(r"C:\Sims\Dash".into()),
                }
            );
        }
    }

    #[test]
    fn prefers_the_unicode_path_in_link_info() {
        let mut lnk = header(HAS_LINK_INFO);
        lnk.extend(link_info(r"C:\Simulação\", "Painel.exe", true));
        assert_eq!(
            parse(&lnk).unwrap().target.as_deref(),
            Some(r"C:\Simulação\Painel.exe")
        );
    }

    #[test]
    fn rejects_what_is_not_a_whole_shortcut() {
        assert_eq!(parse(b""), None);
        assert_eq!(parse(b"not a shortcut at all"), None);
        assert_eq!(parse(&[0xff; 4096]), None);
        for end in 0..IN_DIR.len() - 4 {
            assert_eq!(parse(&IN_DIR[..end]), None, "cut at {end}");
        }
        // Sizes pointing past the end, in the item list and in LinkInfo.
        let mut lnk = IN_DIR.to_vec();
        lnk[HEADER_SIZE..HEADER_SIZE + 2].copy_from_slice(&[0xff, 0xff]);
        assert_eq!(parse(&lnk), None);
        let mut lnk = header(HAS_LINK_INFO);
        lnk.extend([0xff; 4]);
        assert_eq!(parse(&lnk), None);
    }

    #[test]
    fn splits_arguments_as_windows_does() {
        let split = |line| split_arguments(line);
        assert_eq!(split(""), [""; 0]);
        assert_eq!(split("/c exit 7"), ["/c", "exit", "7"]);
        assert_eq!(split(r#"-a "two words"  c"#), ["-a", "two words", "c"]);
        assert_eq!(
            split(r#"--dir="C:\My Sims\" x"#),
            [r#"--dir=C:\My Sims" x"#]
        );
        assert_eq!(split(r#""C:\My Sims\\" x"#), [r"C:\My Sims\", "x"]);
        assert_eq!(split(r#"a\\b \"q\" """#), [r"a\\b", r#""q""#, ""]);
        assert_eq!(split(r#""say ""hi""""#), [r#"say "hi""#]);
    }

    /// A prefix with a C: drive holding `files`.
    fn prefix(files: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("dosdevices")).unwrap();
        symlink("../drive_c", dir.path().join("dosdevices/c:")).unwrap();
        for file in files {
            let path = dir.path().join("drive_c").join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        dir
    }

    #[test]
    fn finds_windows_paths_in_the_prefix_ignoring_case() {
        let pfx = prefix(&["Program Files/Common Files/a.txt"]);
        let c = pfx.path().join("dosdevices/c:");
        assert_eq!(
            unix_path(pfx.path(), r"c:\PROGRAM FILES\common files\A.TXT"),
            Some(c.join("Program Files/Common Files/a.txt"))
        );
        assert_eq!(
            unix_path(pfx.path(), "C:/Program Files/"),
            Some(c.join("Program Files"))
        );
        assert_eq!(unix_path(pfx.path(), r"C:\Program Files\missing"), None);
        assert_eq!(unix_path(pfx.path(), r"D:\Program Files"), None);
        assert_eq!(unix_path(pfx.path(), r"C:\Program Files\..\x"), None);
        assert_eq!(unix_path(pfx.path(), r"\\server\share\a.exe"), None);
        assert_eq!(unix_path(pfx.path(), "https://example.com/"), None);
    }

    const MENU: &str = "ProgramData/Microsoft/Windows/Start Menu/Programs";

    fn save(pfx: &Path, name: &str, lnk: &[u8]) -> String {
        fs::write(pfx.join("drive_c").join(MENU).join(name), lnk).unwrap();
        format!(r"C:\{}\{name}", MENU.replace('/', r"\"))
    }

    #[test]
    fn starts_the_target_with_its_arguments_in_its_folder() {
        let pfx = prefix(&[
            "windows/system32/cmd.exe",
            "Program Files/Common Files/a.txt",
            &format!("{MENU}/x"),
        ]);
        let c = pfx.path().join("dosdevices/c:");

        let lnk = save(pfx.path(), "In Dir.lnk", IN_DIR);
        let expected = Launch {
            command: [CMD, "/c", "cd", ">", r"C:\lnktest\cwd.txt"]
                .map(OsString::from)
                .to_vec(),
            dir: Some(c.join("Program Files/Common Files")),
        };
        assert_eq!(launch(pfx.path(), &lnk).as_ref(), Some(&expected));
        assert_eq!(launch(pfx.path(), &lnk.to_uppercase()), Some(expected));

        // By its Unix path too, as Wine takes one.
        let lnk = save(pfx.path(), "Exit7.lnk", EXIT7);
        let unix = unix_path(pfx.path(), &lnk).unwrap();
        let by_unix = launch(pfx.path(), unix.to_str().unwrap()).unwrap();
        assert_eq!(by_unix.command, [CMD, "/c", "exit", "7"]);
        assert_eq!(by_unix.dir, None);
    }

    #[test]
    fn leaves_wine_what_is_not_a_program_in_the_prefix() {
        let pfx = prefix(&["windows/system32/cmd.exe", &format!("{MENU}/x")]);
        let lnk = |name, bytes: &[u8]| save(pfx.path(), name, bytes);

        assert_eq!(launch(pfx.path(), &lnk("Web.lnk", WEB)), None);
        // Its target, iexplore.exe, is not in this prefix.
        assert_eq!(launch(pfx.path(), &lnk("Quoted.lnk", QUOTED)), None);
        assert_eq!(
            launch(pfx.path(), &lnk("Corrupt.lnk", b"\x4c\0\0\0junk")),
            None
        );
        assert_eq!(launch(pfx.path(), &lnk("Empty.lnk", b"")), None);
        assert_eq!(launch(pfx.path(), r"C:\Missing.lnk"), None);
        assert_eq!(launch(pfx.path(), CMD), None);
        assert_eq!(launch(pfx.path(), "cmd"), None);

        // A working directory that is not there is not used.
        let moved = launch(pfx.path(), &lnk("In Dir.lnk", IN_DIR)).unwrap();
        assert_eq!(moved.dir, None);
    }

    #[test]
    fn finds_a_target_only_on_the_prefixes_own_drive() {
        let pfx = prefix(&["windows/system32/cmd.exe", &format!("{MENU}/x")]);
        let on_c = |name: &str, bytes: &[u8]| {
            let lnk = save(pfx.path(), name, bytes);
            let file = pfx.path().join("drive_c").join(MENU).join(name);
            target_on_c(pfx.path(), &file, &lnk)
        };
        let drive_c = fs::canonicalize(pfx.path().join("drive_c")).unwrap();

        assert_eq!(
            on_c("Plain.lnk", PLAIN),
            Some(drive_c.join("windows/system32/cmd.exe"))
        );
        assert_eq!(on_c("Quoted.lnk", QUOTED), None);
        assert_eq!(on_c("Web.lnk", WEB), None);
        assert_eq!(on_c("Corrupt.lnk", b"\x4c\0\0\0junk"), None);

        // A drive every prefix has: the file is there, but not in the prefix.
        let shared = tempfile::tempdir().unwrap();
        fs::write(shared.path().join("App.exe"), "").unwrap();
        symlink(shared.path(), pfx.path().join("dosdevices/z:")).unwrap();
        let mut lnk = header(HAS_LINK_INFO);
        lnk.extend(link_info(r"Z:\", "App.exe", false));
        assert!(unix_path(pfx.path(), r"Z:\App.exe").is_some());
        assert_eq!(on_c("Shared.lnk", &lnk), None);
    }

    #[test]
    fn falls_back_to_the_relative_path() {
        let pfx = prefix(&["Sims/Dash/Dash.exe", &format!("{MENU}/x")]);
        let mut lnk = header(HAS_RELATIVE_PATH | HAS_ARGUMENTS | IS_UNICODE);
        lnk.extend(counted(r"..\..\..\..\..\Sims\Dash\Dash.exe", true));
        lnk.extend(counted("--tray", true));
        let found = launch(pfx.path(), &save(pfx.path(), "Dash.lnk", &lnk)).unwrap();
        assert_eq!(found.command, [r"C:\Sims\Dash\Dash.exe", "--tray"]);

        assert_eq!(
            join_relative(r"C:\a\b", r".\c\..\d.exe").as_deref(),
            Some(r"C:\a\b\d.exe")
        );
        assert_eq!(join_relative(r"C:\a", r"..\..\x.exe"), None);
    }
}
