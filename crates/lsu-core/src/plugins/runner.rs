//! Running one verb of a plugin, under either API.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use serde_json::Value;

use super::manifest::Manifest;
use super::protocol::{self, Event, PromptKind};
use crate::context::Ctx;
use crate::frontend::Level;
use crate::launchers;
use crate::layout::{on_path, Kind, ON_PATH_ENV};
use crate::scripts;

pub const EXIT_SKIP: i32 = 2;
pub const EXIT_UNSUPPORTED: i32 = 3;
pub const EXIT_UNMET: i32 = 4;

/// How long to keep collecting output once the plugin has exited. Programs it
/// started can hold its pipes open long after.
const DRAIN: Duration = Duration::from_millis(200);

#[derive(Debug, Clone)]
pub enum Program {
    /// A bash script that reports through a results file and owns the terminal.
    Api1 {
        file: PathBuf,
    },
    Api2 {
        dir: PathBuf,
        manifest: Manifest,
    },
}

pub struct Outcome {
    pub code: i32,
    pub results: HashMap<String, String>,
}

impl Outcome {
    pub fn get(&self, key: &str) -> Option<String> {
        self.results.get(key).filter(|v| !v.is_empty()).cloned()
    }

    fn failed() -> Self {
        Self {
            code: 1,
            results: HashMap::new(),
        }
    }
}

/// The last value written for a key wins.
pub fn parse_results(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|line| line.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

fn base_command(ctx: &Ctx, program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = ctx.cmd(program);
    // Plugins call back into lsu, which need not be on the user's PATH.
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    {
        cmd.env("PATH", format!("{}:{}", ctx.path_env(), dir.display()));
    }
    // So an lsu the plugin calls works on this install and writes launchers
    // the same way.
    match ctx.layout.kind {
        Kind::Portable => cmd.env("TARGET_DIR", &ctx.layout.target),
        Kind::Xdg => cmd.env_remove("TARGET_DIR"),
    };
    cmd.env(ON_PATH_ENV, if on_path() { "1" } else { "0" })
        .env("LSU_LAUNCH", launchers::launch_command(&ctx.layout));
    cmd.env("LSU_LIB", scripts::common_lib_file(&ctx.tmp))
        .env("LSU_TARGET_DIR", &ctx.layout.target)
        .env("LSU_BINDIR", &ctx.layout.bin)
        .env("LSU_VARDIR", &ctx.layout.var)
        .env("LSU_LOGDIR", &ctx.layout.log)
        .env("UNATTENDED", if ctx.unattended { "1" } else { "0" })
        .env("DEBUG", if ctx.debug { "1" } else { "0" });
    cmd
}

fn append_log(ctx: &Ctx, line: &str) {
    if let Ok(mut log) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(ctx.layout.install_log())
    {
        let _ = writeln!(log, "{line}");
    }
}

/// Runs `verb` with the environment the contract promises. A quiet run, for
/// verbs that only report, sends what the plugin prints to the log.
pub fn run(
    ctx: &Ctx,
    program: &Program,
    id: &str,
    verb: &str,
    args: &[String],
    quiet: bool,
) -> Outcome {
    let mut outcome = match program {
        Program::Api1 { file } => run_api1(ctx, file, id, verb, args, quiet),
        Program::Api2 { dir, manifest } => run_api2(ctx, dir, manifest, verb, args, quiet)
            .unwrap_or_else(|err| {
                append_log(ctx, &format!("{id} {verb}: {err}"));
                Outcome::failed()
            }),
    };

    // Bash itself exits 2 on a syntax error, so 2, 3 and 4 only count when
    // the plugin also reported the matching status.
    let expected = match outcome.code {
        EXIT_SKIP => Some("skipped"),
        EXIT_UNSUPPORTED => Some("unsupported"),
        EXIT_UNMET => Some("unmet"),
        _ => None,
    };
    if expected.is_some() && outcome.results.get("status").map(String::as_str) != expected {
        outcome.code = 1;
    }
    outcome
}

fn run_api1(ctx: &Ctx, file: &Path, id: &str, verb: &str, args: &[String], quiet: bool) -> Outcome {
    let results = ctx.tmp.join(format!("plugin-{id}-{verb}.results"));
    let _ = fs::write(&results, "");

    let mut cmd = base_command(ctx, "bash");
    cmd.arg(file)
        .arg(verb)
        .args(args)
        .env("LSU_RESULT_FILE", &results);

    if quiet {
        if let Ok(log) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(ctx.layout.install_log())
        {
            if let Ok(clone) = log.try_clone() {
                cmd.stdout(clone).stderr(log);
            }
        }
    }

    let code = cmd.status().ok().and_then(|s| s.code()).unwrap_or(1);
    Outcome {
        code,
        results: parse_results(&fs::read_to_string(&results).unwrap_or_default()),
    }
}

enum Incoming {
    Event(String),
    Output(String),
}

/// Forwards each line of `source`, which need not be UTF-8.
fn forward(source: impl Read + Send + 'static, tx: Sender<Incoming>, wrap: fn(String) -> Incoming) {
    thread::spawn(move || {
        let mut reader = BufReader::new(source);
        let mut line = Vec::new();
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let text = String::from_utf8_lossy(&line);
                    if tx
                        .send(wrap(text.trim_end_matches(['\n', '\r']).to_owned()))
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
    });
}

fn ensure_executable(path: &Path) -> io::Result<()> {
    let mut perms = fs::metadata(path)?.permissions();
    if perms.mode() & 0o100 == 0 {
        perms.set_mode(perms.mode() | 0o755);
        fs::set_permissions(path, perms)?;
    }
    Ok(())
}

/// The answer to a prompt: the user's, or the default on an unattended or
/// quiet run.
fn answer(
    ctx: &Ctx,
    ask: bool,
    kind: PromptKind,
    text: &str,
    default: Value,
    options: &[String],
) -> Value {
    match kind {
        PromptKind::Confirm => {
            let default = default.as_bool().unwrap_or(false);
            Value::Bool(if ask {
                ctx.ui.confirm(text, default)
            } else {
                default
            })
        }
        PromptKind::Input => {
            // null tells the plugin nobody answered, so it can stop asking.
            let reply = ask.then(|| ctx.ui.input(text, default.as_str().unwrap_or_default()));
            reply.flatten().map_or(Value::Null, Value::String)
        }
        PromptKind::Choice => {
            let default = default.as_u64().unwrap_or(0) as usize;
            let picked = if ask && !options.is_empty() {
                ctx.ui.choose(text, options, default.min(options.len() - 1))
            } else {
                default
            };
            Value::from(picked)
        }
    }
}

fn run_api2(
    ctx: &Ctx,
    dir: &Path,
    manifest: &Manifest,
    verb: &str,
    args: &[String],
    quiet: bool,
) -> io::Result<Outcome> {
    let program = manifest.program(dir);
    ensure_executable(&program)?;

    let (event_rx, event_tx) = io::pipe()?;
    let (reply_rx, mut reply_tx) = io::pipe()?;
    let (event_fd, reply_fd) = (event_tx.as_raw_fd(), reply_rx.as_raw_fd());

    let mut cmd = base_command(ctx, &program);
    cmd.arg(verb).args(args);
    cmd.env("LSU_PLUGIN_ID", &manifest.id)
        .env("LSU_PLUGIN_NAME", &manifest.name)
        .env("LSU_PLUGIN_DESCRIPTION", &manifest.description)
        .env(
            "LSU_PLUGIN_MIN_WINE",
            manifest.min_wine.as_deref().unwrap_or_default(),
        )
        .env("LSU_PLUGIN_DIR", dir)
        .env("LSU_EVENT_FD", event_fd.to_string())
        .env("LSU_REPLY_FD", reply_fd.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    // The plugin's ends of the pipes must survive exec; ours stay close-on-exec.
    unsafe {
        cmd.pre_exec(move || {
            for fd in [event_fd, reply_fd] {
                if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }

    let mut child = cmd.spawn()?;
    drop(event_tx);
    drop(reply_rx);

    let (tx, rx) = mpsc::channel();
    forward(event_rx, tx.clone(), Incoming::Event);
    if let Some(stdout) = child.stdout.take() {
        forward(stdout, tx.clone(), Incoming::Output);
    }
    if let Some(stderr) = child.stderr.take() {
        forward(stderr, tx.clone(), Incoming::Output);
    }
    drop(tx);

    let mut results = HashMap::new();
    let mut status = None;
    let ask = !quiet && !ctx.unattended;

    loop {
        let wait = if status.is_some() {
            DRAIN
        } else {
            Duration::from_millis(100)
        };
        let incoming = match rx.recv_timeout(wait) {
            Ok(incoming) => incoming,
            Err(RecvTimeoutError::Timeout) if status.is_none() => {
                status = child.try_wait()?;
                continue;
            }
            Err(_) => break,
        };

        match incoming {
            Incoming::Output(line) if quiet => append_log(ctx, &line),
            Incoming::Output(line) => ctx.ui.output(&line),
            Incoming::Event(line) => match Event::parse(&line) {
                Ok(Event::Result { key, value }) => {
                    results.insert(key, value);
                }
                Ok(Event::Message { text, .. }) if quiet => append_log(ctx, &text),
                Ok(Event::Message { level, text }) => ctx.ui.message(level.into(), &text),
                Ok(Event::Progress { .. }) if quiet => {}
                Ok(Event::Progress {
                    text,
                    current,
                    total,
                }) => {
                    ctx.ui.progress(&text, current, total);
                }
                Ok(Event::Prompt {
                    id,
                    kind,
                    text,
                    default,
                    options,
                }) => {
                    let value = answer(ctx, ask, kind, &text, default, &options);
                    let _ = writeln!(reply_tx, "{}", protocol::reply(id, &value));
                }
                Err(err) => append_log(
                    ctx,
                    &format!("{}: ignoring protocol line ({err}): {line}", manifest.id),
                ),
            },
        }
    }

    let status = match status {
        Some(status) => status,
        None => child.wait()?,
    };
    if status.code().is_none() {
        ctx.ui.message(
            Level::Error,
            &format!("{} was stopped by a signal.", manifest.name),
        );
    }

    Ok(Outcome {
        code: status.code().unwrap_or(1),
        results,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_last_value_wins() {
        let r = parse_results("status=skipped\nmessage=a=b\nstatus=failed\njunk\n");
        assert_eq!(r["status"], "failed");
        assert_eq!(r["message"], "a=b");
        assert_eq!(r.len(), 2);
    }
}
