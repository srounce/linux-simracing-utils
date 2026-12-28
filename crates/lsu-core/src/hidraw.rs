//! `lsu hidraw`: winebus's EnableHidraw list, the USB devices Wine exposes
//! through hidraw instead of SDL.

use std::fs::{self, File};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{bail, Context as _, Result};

use crate::context::Ctx;
use crate::prefix;

const KEY: &str = r"HKLM\System\CurrentControlSet\Services\winebus";
const VALUE: &str = "EnableHidraw";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Add,
    Remove,
}

/// `0x1234`, `1234` or `0X12AB` as four lower case hex digits.
pub fn normalise_id(id: &str) -> Result<String> {
    let lower = id.to_ascii_lowercase();
    let digits = lower.strip_prefix("0x").unwrap_or(&lower);
    if digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("'{id}' is not a 4-digit hex ID");
    }
    Ok(digits.to_owned())
}

/// A wineserver changes into a directory named after its prefix, which is
/// how one for this prefix is told from any other.
fn server_running(pfx: &Path) -> bool {
    let Ok(meta) = fs::metadata(pfx) else {
        return false;
    };
    // SAFETY: getuid cannot fail.
    let uid = unsafe { libc::getuid() };
    let dir = PathBuf::from(format!(
        "/tmp/.wine-{uid}/server-{:x}-{:x}",
        meta.dev(),
        meta.ino()
    ));

    fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|proc| {
            fs::read_to_string(proc.join("comm")).is_ok_and(|comm| comm.trim() == "wineserver")
        })
        .any(|proc| fs::read_link(proc.join("cwd")).is_ok_and(|cwd| cwd == dir))
}

/// Runs `wine reg` with its output in a file. Wine's background processes
/// keep a pipe open after `wine` exits, which would hang a read from one.
fn reg(ctx: &Ctx, args: &[&str]) -> Result<(bool, String)> {
    let out = ctx.tmp.join("reg.txt");
    let file = File::create(&out)?;
    let status = ctx
        .cmd("timeout")
        .arg("120")
        .arg(ctx.layout.bin.join("wine"))
        .arg("reg")
        .args(args)
        .stdin(Stdio::null())
        .stdout(file.try_clone()?)
        .stderr(file)
        .status()
        .context("running wine reg")?;
    let text = String::from_utf8_lossy(&fs::read(&out)?).into_owned();
    Ok((status.success(), text))
}

/// The entries in `reg query` output, or `None` when it shows no value.
/// reg.exe separates the strings with a literal backslash and zero.
fn parse_list(output: &str) -> Option<Vec<String>> {
    let line = output.lines().find(|line| line.contains("REG_MULTI_SZ"))?;
    let (_, data) = line.split_once("REG_MULTI_SZ")?;
    Some(
        data.trim_end_matches('\r')
            .split(r"\0")
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}

fn read_list(ctx: &Ctx) -> Result<Option<Vec<String>>> {
    let (ok, output) = reg(ctx, &["query", KEY, "/v", VALUE])?;
    Ok(if ok { parse_list(&output) } else { None })
}

fn has_entry(list: &[String], entry: &str) -> bool {
    list.iter().any(|e| e.eq_ignore_ascii_case(entry))
}

fn last_lines(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(5)..].join("\n")
}

/// Adds or removes one device. The change only applies when the wineserver
/// next starts, so a running one is restarted if the user agrees.
pub fn run(ctx: &Ctx, action: Action, vid: &str, pid: &str) -> Result<()> {
    let entry = format!("{}:{}", normalise_id(vid)?, normalise_id(pid)?);
    let pfx = &ctx.layout.pfx;
    let system_reg = pfx.join("system.reg");

    // A server an earlier command left behind is given the time to exit, so
    // what is on disk is current and a server still there has programs in it.
    prefix::settle_registry(ctx);
    let server_was_running = server_running(pfx);
    let on_disk_before = fs::read(&system_reg)
        .is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains("\"EnableHidraw\""));

    let mut entries = match read_list(ctx)? {
        Some(entries) => entries,
        None => {
            if on_disk_before {
                bail!("{VALUE} exists in system.reg but `wine reg query` failed, not touching it");
            }
            Vec::new()
        }
    };

    let present = has_entry(&entries, &entry);
    match action {
        Action::Add if present => {
            ctx.info(format!("{entry} already in {VALUE}, nothing to do"));
            return Ok(());
        }
        Action::Remove if !present => {
            ctx.info(format!("{entry} not in {VALUE}, nothing to do"));
            return Ok(());
        }
        Action::Add => entries.push(entry.clone()),
        Action::Remove => entries.retain(|e| !e.eq_ignore_ascii_case(&entry)),
    }

    // One backup, never overwritten by later runs.
    let backup = pfx.join("system.reg.bak-hidraw");
    if !backup.exists() {
        fs::copy(&system_reg, &backup)?;
    }

    if entries.is_empty() {
        // An empty list is the same as no value, and without one winebus
        // falls back to its default.
        let (ok, output) = reg(ctx, &["delete", KEY, "/v", VALUE, "/f"])?;
        if !ok {
            bail!("reg delete failed: {}", last_lines(&output));
        }
        if read_list(ctx)?.is_some() {
            bail!("reg delete ran but {VALUE} still exists");
        }
    } else {
        let data = entries.join(r"\0");
        let (ok, output) = reg(
            ctx,
            &[
                "add",
                KEY,
                "/v",
                VALUE,
                "/t",
                "REG_MULTI_SZ",
                "/d",
                &data,
                "/f",
            ],
        )?;
        if !ok {
            bail!("reg add failed: {}", last_lines(&output));
        }
        // The exit status alone is not trusted: the value is read back.
        let Some(written) = read_list(ctx)? else {
            bail!("reg add ran but {VALUE} is unreadable");
        };
        match (action, has_entry(&written, &entry)) {
            (Action::Add, false) => bail!("reg add ran but {entry} is not in {VALUE}"),
            (Action::Remove, true) => bail!("reg add ran but {entry} is still in {VALUE}"),
            _ => {}
        }
    }

    let verb = match action {
        Action::Add => "added",
        Action::Remove => "removed",
    };
    ctx.success(format!(
        "{verb} {entry} (list now has {} entries)",
        entries.len()
    ));

    // A server started here can be stopped freely. One that was already
    // running has the user's programs in it.
    let no_restart = std::env::var("NO_RESTART").is_ok_and(|v| v == "1");
    let restart = !server_was_running
        || (!no_restart
            && !ctx.unattended
            && ctx.ui.confirm(
                &format!(
                    "The wineserver for {} is running. Restarting it now will terminate every program running in it. Restart wineserver?",
                    pfx.display()
                ),
                false,
            ));

    if restart {
        let _ = ctx.wineserver().arg("-k").status();
        ctx.info("wineserver stopped, the change applies on next start");
    } else {
        ctx.info(format!(
            "the change will not take effect until wineserver is restarted:\n  WINEPREFIX=\"{}\" \"{}\" -k",
            pfx.display(),
            ctx.layout.bin.join("wineserver").display()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalises_usb_ids() {
        assert_eq!(normalise_id("0x1209").unwrap(), "1209");
        assert_eq!(normalise_id("0X12AB").unwrap(), "12ab");
        assert_eq!(normalise_id("ffb0").unwrap(), "ffb0");
        for bad in ["", "123", "12345", "0x12g4", "0x"] {
            assert!(normalise_id(bad).is_err(), "{bad} was accepted");
        }
    }

    #[test]
    fn reads_the_list_reg_query_prints() {
        let output = "\r\nHKEY_LOCAL_MACHINE\\System\\CurrentControlSet\\Services\\winebus\r\n    EnableHidraw    REG_MULTI_SZ    1209:ffb0\\0346E:0005\r\n\r\n";
        assert_eq!(
            parse_list(output),
            Some(vec!["1209:ffb0".to_owned(), "346E:0005".to_owned()])
        );
        assert_eq!(
            parse_list("reg: Unable to find the specified registry value\r\n"),
            None
        );
        assert!(has_entry(&parse_list(output).unwrap(), "346e:0005"));
    }
}
