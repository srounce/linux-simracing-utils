//! Stopping a run from another thread, end to end and without Wine: a stub
//! install, and a plugin whose steps sleep and start a program of their own.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use lsu_core::action::{self, Command, Options};
use lsu_core::frontend::{is_cancel, Cancelled, Frontend, Level, Question, SelectItem, SummaryRow};
use lsu_core::proc::GRACE;
use lsu_core::stop::Stop;

/// Takes every default and hands the core the stop it was given.
struct Ui {
    stop: Stop,
    said: Mutex<Vec<String>>,
}

impl Ui {
    fn new() -> Self {
        Self {
            stop: Stop::new(),
            said: Mutex::new(Vec::new()),
        }
    }
}

impl Frontend for Ui {
    fn message(&self, _level: Level, text: &str) {
        self.said.lock().unwrap().push(text.to_owned());
    }

    fn confirm(&self, _question: Question, default: bool) -> Result<bool, Cancelled> {
        Ok(default)
    }

    fn choose(&self, _: Question, _: &[String], default: usize) -> Result<usize, Cancelled> {
        Ok(default)
    }

    fn input(&self, _question: Question, _default: &str) -> Result<Option<String>, Cancelled> {
        Ok(None)
    }

    fn select(
        &self,
        _question: Question,
        _items: &[SelectItem],
        selected: Vec<bool>,
    ) -> Result<Vec<bool>, Cancelled> {
        Ok(selected)
    }

    fn summary(&self, _rows: &[SummaryRow]) {}

    fn output(&self, line: &str) {
        self.said.lock().unwrap().push(line.to_owned());
    }

    fn progress(&self, _text: &str, _current: Option<u64>, _total: Option<u64>) {}

    fn stop(&self) -> Stop {
        self.stop.clone()
    }
}

const SCRIPT: &str = r#"#!/bin/sh
nap() {
  sleep 600 &
  echo $! > "$LSU_VARDIR/$1.child"
  echo $$ > "$LSU_VARDIR/$1.pid"
  wait
}
case "$1" in
  install) if [ "$LSU_PLUGIN_ID" = slow ]; then nap install; fi ;;
  nap) nap nap ;;
esac
"#;

fn plugin(dir: &Path, id: &str) -> String {
    let folder = dir.join(id);
    fs::create_dir_all(&folder).unwrap();
    let manifest = format!(
        "api = 2\nid = \"{id}\"\nname = \"{id}\"\nexec = \"run.sh\"\n\n[actions.nap]\ndescription = \"Sleeps\"\n"
    );
    fs::write(folder.join("plugin.toml"), manifest).unwrap();
    fs::write(folder.join("run.sh"), SCRIPT).unwrap();
    format!("file://{}", folder.display())
}

fn pid_in(file: &Path) -> Option<i32> {
    fs::read_to_string(file).ok()?.trim().parse().ok()
}

/// The processes started with `dir` in their environment, as plugins are.
fn processes_of(dir: &Path) -> Vec<String> {
    let needle = dir.to_string_lossy().into_owned();
    let me = std::process::id().to_string();
    fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy() != me)
        .filter_map(|entry| {
            let environ = fs::read(entry.path().join("environ")).ok()?;
            let command = fs::read(entry.path().join("cmdline")).ok()?;
            // A process that is gone but not reaped has neither.
            (!command.is_empty() && String::from_utf8_lossy(&environ).contains(&needle)).then(
                || {
                    format!(
                        "{} {}",
                        entry.file_name().to_string_lossy(),
                        String::from_utf8_lossy(&command).replace('\0', " ")
                    )
                },
            )
        })
        .collect()
}

/// Runs `command` and raises the stop once `started` exists. Returns what
/// the run gave and how long it took to return after the stop.
fn stopped(
    options: Options,
    command: Command,
    started: PathBuf,
) -> (anyhow::Result<bool>, Duration) {
    let ui = Ui::new();
    let stop = ui.stop.clone();
    let raiser = thread::spawn(move || {
        while pid_in(&started).is_none() {
            thread::sleep(Duration::from_millis(10));
        }
        stop.raise();
        Instant::now()
    });
    let result = action::run(options, command, &ui);
    (result, raiser.join().unwrap().elapsed())
}

#[test]
fn a_stop_ends_a_plugin_step_and_the_run_is_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    // Launchers are looked for under HOME, which must not be the user's.
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    std::env::set_var("HOME", &home);

    // What makes a folder an install, and the winetricks plugin steps need.
    let target = dir.path().join("install");
    for folder in ["pfx", "bin", "var", "plugins"] {
        fs::create_dir_all(target.join(folder)).unwrap();
    }
    fs::write(target.join("pfx/system.reg"), "").unwrap();
    fs::write(target.join("bin/winetricks"), "").unwrap();
    fs::write(target.join("bin/cabextract"), "").unwrap();
    let index = dir.path().join("index");
    fs::write(&index, "").unwrap();
    let options = || Options {
        target_dir: Some(target.clone()),
        plugin_index: Some(index.clone()),
        unattended: true,
        debug: false,
    };
    let add = |source: String| Command::Add {
        plugin: source,
        link: false,
        yes: true,
    };
    let var = target.join("var");
    let record = || fs::read_to_string(target.join("plugins/installed.toml")).unwrap_or_default();

    let ui = Ui::new();
    let added = action::run(options(), add(plugin(dir.path(), "napper")), &ui);
    assert!(added.unwrap(), "{:?}", ui.said.lock().unwrap());
    assert!(record().contains("napper"));

    // An action that sleeps and has started a program of its own.
    let nap = Command::Do {
        plugin: "napper".to_owned(),
        action: Some("nap".to_owned()),
        args: Vec::new(),
    };
    let (result, took) = stopped(options(), nap, var.join("nap.pid"));
    assert!(is_cancel(&result.unwrap_err()));
    assert!(took < GRACE, "{took:?}");
    assert_eq!(processes_of(dir.path()), Vec::<String>::new());
    for file in ["nap.pid", "nap.child"] {
        let pid = pid_in(&var.join(file)).unwrap();
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "{file} is still running");
    }

    // A new plugin stopped in its install step leaves no copy and no record.
    let slow = add(plugin(dir.path(), "slow"));
    let (result, took) = stopped(options(), slow, var.join("install.pid"));
    assert!(is_cancel(&result.unwrap_err()));
    assert!(took < GRACE, "{took:?}");
    assert_eq!(processes_of(dir.path()), Vec::<String>::new());
    assert!(!record().contains("slow"), "{}", record());
    let copies: Vec<_> = fs::read_dir(target.join("plugins"))
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("slow") || name.starts_with('.'))
        .collect();
    assert_eq!(copies, Vec::<String>::new());

    // The install is as usable as before.
    let ui = Ui::new();
    let listed = action::run(options(), Command::List, &ui);
    assert!(listed.unwrap());
    assert!(ui.said.lock().unwrap().join("\n").contains("napper"));
}
