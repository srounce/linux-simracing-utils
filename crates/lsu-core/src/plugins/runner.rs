//! Running one verb of a plugin.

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
use std::time::{Duration, Instant};

use serde_json::Value;

use super::manifest::Manifest;
use super::protocol::{self, Event, PromptKind};
use super::source::Identity;
use crate::context::Ctx;
use crate::frontend::{Cancelled, Level, Question};
use crate::launchers;
use crate::layout::{on_path, Kind, ON_PATH_ENV};
use crate::proc::{Running, GRACE};
use crate::tr;

/// Tells a plugin which installed plugin it is, as `<id>@<origin>#<ref>`.
pub const IDENTITY_ENV: &str = "LSU_PLUGIN_IDENTITY";

pub const EXIT_SKIP: i32 = 2;
pub const EXIT_UNSUPPORTED: i32 = 3;
pub const EXIT_UNMET: i32 = 4;

/// How long to keep collecting output once the plugin has exited. Programs it
/// started can hold its pipes open long after.
const DRAIN: Duration = Duration::from_millis(200);

#[derive(Debug, Clone)]
pub struct Program {
    pub dir: PathBuf,
    pub manifest: Manifest,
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
    if let Some(dir) = crate::layout::lsu_exe().and_then(|exe| exe.parent().map(Path::to_path_buf))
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
    cmd.env("LSU_TARGET_DIR", &ctx.layout.target)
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

/// Runs `verb` with the environment the contract promises. A cancel at one
/// of the plugin's questions stops the plugin and comes back as the error,
/// and so does a stop of the run.
pub fn run(
    ctx: &Ctx,
    program: &Program,
    identity: &Identity,
    verb: &str,
    args: &[String],
) -> Result<Outcome, Cancelled> {
    run_checked(ctx, program, identity, verb, args, false)
}

/// Runs a verb that only reports, such as `status`. What the plugin prints
/// goes to the log and its questions get their default, so nothing is asked.
pub fn report(ctx: &Ctx, program: &Program, identity: &Identity, verb: &str) -> Outcome {
    run_checked(ctx, program, identity, verb, &[], true).unwrap_or_else(|_| Outcome::failed())
}

fn run_checked(
    ctx: &Ctx,
    program: &Program,
    identity: &Identity,
    verb: &str,
    args: &[String],
    quiet: bool,
) -> Result<Outcome, Cancelled> {
    let Program { dir, manifest } = program;
    let mut outcome =
        run_plugin(ctx, dir, manifest, identity, verb, args, quiet).unwrap_or_else(|err| {
            append_log(ctx, &format!("{identity} {verb}: {err}"));
            Ok(Outcome::failed())
        })?;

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
    Ok(outcome)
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
) -> Result<Value, Cancelled> {
    let question = Question::new(text);
    Ok(match kind {
        PromptKind::Confirm => {
            let default = default.as_bool().unwrap_or(false);
            Value::Bool(if ask {
                ctx.ui.confirm(question, default)?
            } else {
                default
            })
        }
        PromptKind::Input => {
            // null tells the plugin nobody answered, so it can stop asking.
            let reply = if ask {
                ctx.ui
                    .input(question, default.as_str().unwrap_or_default())?
            } else {
                None
            };
            reply.map_or(Value::Null, Value::String)
        }
        PromptKind::Choice => {
            let default = default.as_u64().unwrap_or(0) as usize;
            let picked = if ask && !options.is_empty() {
                ctx.ui
                    .choose(question, options, default.min(options.len() - 1))?
            } else {
                default
            };
            Value::from(picked)
        }
    })
}

fn run_plugin(
    ctx: &Ctx,
    dir: &Path,
    manifest: &Manifest,
    identity: &Identity,
    verb: &str,
    args: &[String],
    quiet: bool,
) -> io::Result<Result<Outcome, Cancelled>> {
    if ctx.stopped() {
        return Ok(Err(Cancelled));
    }
    let program = manifest.program(dir);
    ensure_executable(&program)?;

    let (event_rx, event_tx) = io::pipe()?;
    let (reply_rx, reply_tx) = io::pipe()?;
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
        .env(IDENTITY_ENV, identity.to_string())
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

    let mut plugin = Running::spawn(&mut cmd, &ctx.stop)?;
    drop(event_tx);
    drop(reply_rx);

    let (tx, rx) = mpsc::channel();
    forward(event_rx, tx.clone(), Incoming::Event);
    if let Some(stdout) = plugin.child().stdout.take() {
        forward(stdout, tx.clone(), Incoming::Output);
    }
    if let Some(stderr) = plugin.child().stderr.take() {
        forward(stderr, tx.clone(), Incoming::Output);
    }
    drop(tx);

    let mut results = HashMap::new();
    let mut status = None;
    let ask = !quiet && !ctx.unattended;
    let mut reply_tx = Some(reply_tx);
    // Set once the user cancels a prompt or stops the run: when to stop
    // waiting for the exit.
    let mut cancelled: Option<Instant> = None;

    loop {
        // A stop ends the plugin the way a cancel at its question does.
        if cancelled.is_none() && ctx.stopped() {
            plugin.signal(libc::SIGTERM);
            reply_tx = None;
            cancelled = Some(Instant::now() + GRACE);
        }
        if cancelled.is_some_and(|deadline| Instant::now() > deadline) {
            break;
        }
        let wait = if status.is_some() {
            DRAIN
        } else {
            Duration::from_millis(100)
        };
        let incoming = match rx.recv_timeout(wait) {
            Ok(incoming) => incoming,
            Err(RecvTimeoutError::Timeout) if status.is_none() => {
                status = plugin.child().try_wait()?;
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
                    let Some(reply) = reply_tx.as_mut() else {
                        continue;
                    };
                    match answer(ctx, ask, kind, &text, default, &options) {
                        Ok(value) => {
                            let _ = writeln!(reply, "{}", protocol::reply(id, &value));
                        }
                        // Published plugins know no cancel reply, and take
                        // their default when the reply channel just closes.
                        Err(Cancelled) => {
                            plugin.signal(libc::SIGTERM);
                            reply_tx = None;
                            cancelled = Some(Instant::now() + GRACE);
                        }
                    }
                }
                Err(err) => append_log(
                    ctx,
                    &format!("{}: ignoring protocol line ({err}): {line}", manifest.id),
                ),
            },
        }
    }

    // What a cancelled plugin started gets the rest of its time, then is killed.
    if let Some(deadline) = cancelled {
        plugin.end(deadline)?;
        return Ok(Err(Cancelled));
    }
    let status = match status {
        Some(status) => status,
        None => plugin.child().wait()?,
    };
    if status.code().is_none() {
        ctx.ui.message(
            Level::Error,
            &tr!("{name} was terminated by a signal.", name = manifest.name),
        );
    }

    Ok(Ok(Outcome {
        code: status.code().unwrap_or(1),
        results,
    }))
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    const MANIFEST: &str = r#"api = 2
id = "asker"
name = "Asker"
description = "Asks before it installs"
exec = "asker.sh"
"#;

    // Started through sh, as bash has no fixed path on every system.
    const START: &str = "#!/bin/sh\nexec bash \"$LSU_PLUGIN_DIR/asker.bash\" \"$@\"\n";

    const BODY: &str = r#"case "$1" in
  status) printf '{"type":"result","key":"installed","value":""}\n' >&"$LSU_EVENT_FD" ;;
  *)
    echo $$ > "$LSU_VARDIR/asker.pid"
    printf '{"type":"prompt","id":1,"kind":"confirm","text":"Go on?","default":true}\n' >&"$LSU_EVENT_FD"
    IFS= read -r -u "$LSU_REPLY_FD" reply
    echo "$reply" > "$LSU_VARDIR/asker.answered"
    ;;
esac
"#;

    /// Writes a plugin into `dir` whose every step but status asks one
    /// question, then records the reply in var/asker.answered.
    pub fn asker(dir: &Path) -> Program {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("plugin.toml"), MANIFEST).unwrap();
        fs::write(dir.join("asker.sh"), START).unwrap();
        fs::write(dir.join("asker.bash"), BODY).unwrap();
        Program {
            dir: dir.to_owned(),
            manifest: Manifest::load(dir).unwrap(),
        }
    }

    /// Whether the asker that last ran in `ctx` is still a process.
    pub fn asker_runs(ctx: &Ctx) -> bool {
        let pid = fs::read_to_string(ctx.layout.var.join("asker.pid")).unwrap();
        let pid: libc::pid_t = pid.trim().parse().unwrap();
        unsafe { libc::kill(pid, 0) == 0 }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{asker, asker_runs};
    use super::*;
    use crate::frontend::testing::Scripted;
    use crate::stop::Stop;

    #[test]
    fn a_plugin_gets_the_answer_to_its_question() {
        let dir = tempfile::tempdir().unwrap();
        let ui = Scripted::new([false]);
        let ctx = Ctx::for_test(dir.path(), &ui);
        let program = asker(&dir.path().join("asker"));
        let identity = Identity::parse("asker@example.org/asker").unwrap();

        let outcome = run(&ctx, &program, &identity, "install", &[]).unwrap();
        assert_eq!(outcome.code, 0);
        assert_eq!(ui.asked.borrow()[0].0, "Go on?");
        let answered = fs::read_to_string(ctx.layout.var.join("asker.answered")).unwrap();
        assert_eq!(answered.trim(), r#"{"id":1,"value":false}"#);
    }

    #[test]
    fn a_cancel_at_its_question_stops_the_plugin() {
        let dir = tempfile::tempdir().unwrap();
        let ui = Scripted::default();
        let ctx = Ctx::for_test(dir.path(), &ui);
        let program = asker(&dir.path().join("asker"));
        let identity = Identity::parse("asker@example.org/asker").unwrap();

        assert_eq!(
            run(&ctx, &program, &identity, "install", &[]).err(),
            Some(Cancelled)
        );
        assert!(!asker_runs(&ctx));
        // It never read a reply, so it did not go on with its default.
        assert!(!ctx.layout.var.join("asker.answered").exists());
        assert!(ui.said.borrow().is_empty());
    }

    const SLEEPER: &str = r#"#!/bin/sh
sleep 60 &
echo $! > "$LSU_VARDIR/child.pid"
echo $$ > "$LSU_VARDIR/plugin.pid"
wait
"#;

    fn pid_in(file: &Path) -> Option<libc::pid_t> {
        fs::read_to_string(file).ok()?.trim().parse().ok()
    }

    #[test]
    fn a_stop_ends_the_plugin_and_what_it_started() {
        let dir = tempfile::tempdir().unwrap();
        let stop = Stop::new();
        let ui = Scripted::stopped_by(&stop);
        let ctx = Ctx::for_test(dir.path(), &ui);
        let folder = dir.path().join("sleeper");
        fs::create_dir_all(&folder).unwrap();
        let manifest = "api = 2\nid = \"sleeper\"\nname = \"Sleeper\"\nexec = \"run.sh\"\n";
        fs::write(folder.join("plugin.toml"), manifest).unwrap();
        fs::write(folder.join("run.sh"), SLEEPER).unwrap();
        let program = Program {
            manifest: Manifest::load(&folder).unwrap(),
            dir: folder,
        };
        let identity = Identity::parse("sleeper@example.org/sleeper").unwrap();

        // Raised once the plugin and the program it started are both running.
        let (plugin_pid, child_pid) = (
            ctx.layout.var.join("plugin.pid"),
            ctx.layout.var.join("child.pid"),
        );
        let raiser = {
            let (stop, written) = (stop.clone(), plugin_pid.clone());
            thread::spawn(move || {
                while pid_in(&written).is_none() {
                    thread::sleep(Duration::from_millis(10));
                }
                stop.raise();
                Instant::now()
            })
        };
        let stopped = run(&ctx, &program, &identity, "install", &[]);
        let took = raiser.join().unwrap().elapsed();
        assert_eq!(stopped.err(), Some(Cancelled));
        assert!(took < GRACE, "{took:?}");
        for file in [plugin_pid, child_pid] {
            let pid = pid_in(&file).unwrap();
            assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "{pid} is still running");
        }

        // A stopped run starts no further step.
        assert_eq!(
            run(&ctx, &program, &identity, "fixup", &[]).err(),
            Some(Cancelled)
        );
        assert_eq!(report(&ctx, &program, &identity, "status").code, 1);
    }

    #[test]
    fn a_step_that_only_reports_asks_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let ui = Scripted::default();
        let ctx = Ctx::for_test(dir.path(), &ui);
        let program = asker(&dir.path().join("asker"));
        let identity = Identity::parse("asker@example.org/asker").unwrap();

        let outcome = report(&ctx, &program, &identity, "fixup");
        assert_eq!(outcome.code, 0);
        assert!(ui.asked.borrow().is_empty());
        let answered = fs::read_to_string(ctx.layout.var.join("asker.answered")).unwrap();
        assert_eq!(answered.trim(), r#"{"id":1,"value":true}"#);
    }

    #[test]
    fn results_last_value_wins() {
        let r = parse_results("status=skipped\nmessage=a=b\nstatus=failed\njunk\n");
        assert_eq!(r["status"], "failed");
        assert_eq!(r["message"], "a=b");
        assert_eq!(r.len(), 2);
    }
}
