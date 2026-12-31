//! `lsu hidraw`: winebus's EnableHidraw list, the USB devices Wine exposes
//! through hidraw instead of SDL.

use std::fs::{self, File};
use std::process::Stdio;

use anyhow::{bail, Context as _, Result};

use crate::context::Ctx;
use crate::frontend::Question;
use crate::prefix;
use crate::tr;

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
        bail!(tr!("Invalid ID '{id}': expected 4 hex digits.", id));
    }
    Ok(digits.to_owned())
}

/// Runs `wine reg` with its output in a file. Wine's background processes
/// keep a pipe open after `wine` exits, which would hang a read from one.
fn reg(ctx: &Ctx, args: &[&str]) -> Result<(bool, String)> {
    let out = ctx.tmp.join("reg.txt");
    let file = File::create(&out)?;
    let status = ctx
        .status(
            ctx.cmd("timeout")
                .arg("120")
                .arg(ctx.layout.bin.join("wine"))
                .arg("reg")
                .args(args)
                .stdin(Stdio::null())
                .stdout(file.try_clone()?)
                .stderr(file),
        )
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

/// The devices in the list now, as `vid:pid`.
pub fn list(ctx: &Ctx) -> Result<Vec<String>> {
    prefix::settle_registry(ctx);
    Ok(read_list(ctx)?.unwrap_or_default())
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
    ctx.stop.outcome(change(ctx, action, vid, pid))
}

fn change(ctx: &Ctx, action: Action, vid: &str, pid: &str) -> Result<()> {
    let entry = format!("{}:{}", normalise_id(vid)?, normalise_id(pid)?);
    let pfx = &ctx.layout.pfx;
    let system_reg = pfx.join("system.reg");

    // A server an earlier command left behind is given the time to exit, so
    // what is on disk is current and a server still there has programs in it.
    prefix::settle_registry(ctx);
    let server_was_running = prefix::server_running(pfx);
    let on_disk_before = fs::read(&system_reg)
        .is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains("\"EnableHidraw\""));

    let mut entries = match read_list(ctx)? {
        Some(entries) => entries,
        None => {
            if on_disk_before {
                bail!(tr!(
                    "Cannot read {value}: `wine reg query` failed. The registry was not changed.",
                    value = VALUE
                ));
            }
            Vec::new()
        }
    };

    let present = has_entry(&entries, &entry);
    match action {
        Action::Add if present => {
            ctx.info(tr!(
                "{entry} is already in {value}, nothing to do.",
                entry,
                value = VALUE
            ));
            return Ok(());
        }
        Action::Remove if !present => {
            ctx.info(tr!(
                "{entry} is not in {value}, nothing to do.",
                entry,
                value = VALUE
            ));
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
            bail!(tr!(
                "Cannot remove {value}: {output}",
                value = VALUE,
                output = last_lines(&output)
            ));
        }
        if read_list(ctx)?.is_some() {
            bail!(tr!(
                "Cannot remove {value}: `reg delete` ran but the value still exists.",
                value = VALUE
            ));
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
            bail!(tr!(
                "Cannot write {value}: {output}",
                value = VALUE,
                output = last_lines(&output)
            ));
        }
        // The exit status alone is not trusted: the value is read back.
        let Some(written) = read_list(ctx)? else {
            bail!(tr!(
                "Cannot write {value}: `reg add` ran but the value cannot be read back.",
                value = VALUE
            ));
        };
        match (action, has_entry(&written, &entry)) {
            (Action::Add, false) => bail!(tr!(
                "Cannot add {entry}: `reg add` ran but the entry is not in {value}.",
                entry,
                value = VALUE
            )),
            (Action::Remove, true) => bail!(tr!(
                "Cannot remove {entry}: `reg add` ran but the entry is still in {value}.",
                entry,
                value = VALUE
            )),
            _ => {}
        }
    }

    let n = entries.len();
    ctx.success(match action {
        Action::Add => tr!(
            "Added {entry} ({n} device in {value})."
                | "Added {entry} ({n} devices in {value})." % n,
            entry,
            n,
            value = VALUE
        ),
        Action::Remove => tr!(
            "Removed {entry} ({n} device in {value})."
                | "Removed {entry} ({n} devices in {value})." % n,
            entry,
            n,
            value = VALUE
        ),
    });

    // A server started here can be stopped freely. One that was already
    // running has the user's programs in it.
    let no_restart = std::env::var("NO_RESTART").is_ok_and(|v| v == "1");
    let asked = if !server_was_running {
        Ok(true)
    } else if no_restart || ctx.unattended {
        Ok(false)
    } else {
        let question = tr!(
            "wineserver is running for {prefix}. Restarting wineserver stops all programs in the Wine prefix. Restart wineserver?",
            prefix = pfx.display()
        );
        ctx.ui.confirm(Question::new(&question), false)
    };

    // The change is already made, so a cancel still says how to apply it.
    if asked == Ok(true) {
        let _ = ctx.status(ctx.wineserver().arg("-k"));
        ctx.info(tr!(
            "Stopped wineserver. The change takes effect when wineserver next starts."
        ));
    } else {
        // The command is kept as it is, for the user to copy.
        ctx.info(tr!(
            "Restart wineserver to apply the change:\n  WINEPREFIX=\"{prefix}\" \"{wineserver}\" -k",
            prefix = pfx.display(),
            wineserver = ctx.layout.bin.join("wineserver").display()
        ));
    }
    asked?;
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
