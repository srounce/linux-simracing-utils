//! Runs `lsu install` as a front end with a stop button would, to try a stop
//! at a chosen point:
//!
//!     cargo run -p lsu-core --example stop -- <target dir> <plugin index> <text> <ms>
//!
//! The stop is raised `<ms>` after the first message containing `<text>`.
//! Exits with 130 when the install came back cancelled.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use lsu_core::frontend::{is_cancel, Cancelled, Frontend, Level, Question, SelectItem, SummaryRow};
use lsu_core::install::{self, Options};
use lsu_core::stop::Stop;

struct Ui {
    stop: Stop,
    trigger: String,
    delay: Duration,
    began: Instant,
    raised: Mutex<Option<Instant>>,
}

impl Ui {
    fn line(&self, text: &str) {
        println!("[{:7.2}s] {text}", self.began.elapsed().as_secs_f32());
        let mut raised = self.raised.lock().unwrap();
        if raised.is_none() && text.contains(&self.trigger) {
            let (stop, delay) = (self.stop.clone(), self.delay);
            *raised = Some(Instant::now() + delay);
            thread::spawn(move || {
                thread::sleep(delay);
                stop.raise();
            });
        }
    }
}

impl Frontend for Ui {
    fn message(&self, _level: Level, text: &str) {
        self.line(text);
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

    fn summary(&self, rows: &[SummaryRow]) {
        for row in rows {
            self.line(&format!("{}: {}", row.name, row.text));
        }
    }

    fn output(&self, line: &str) {
        self.line(line);
    }

    fn progress(&self, text: &str, _current: Option<u64>, _total: Option<u64>) {
        self.line(text);
    }

    fn stop(&self) -> Stop {
        self.stop.clone()
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [target, index, trigger, delay] = args.as_slice() else {
        eprintln!("usage: stop <target dir> <plugin index> <text> <ms>");
        return ExitCode::FAILURE;
    };
    let ui = Ui {
        stop: Stop::new(),
        trigger: trigger.clone(),
        delay: Duration::from_millis(delay.parse().expect("<ms> is a number")),
        began: Instant::now(),
        raised: Mutex::new(None),
    };
    let options = Options {
        target_dir: Some(PathBuf::from(target)),
        plugin_index: Some(PathBuf::from(index)),
        unattended: std::env::var("UNATTENDED").is_ok_and(|v| v == "1"),
        debug: false,
    };

    let result = install::run(options, &ui);
    let after = ui.raised.lock().unwrap().map(|at| at.elapsed());
    match (result, after) {
        (Err(err), Some(after)) if is_cancel(&err) => {
            println!(
                "Cancelled, {:.2}s after the stop was raised.",
                after.as_secs_f32()
            );
            ExitCode::from(130)
        }
        (Ok(ok), _) => {
            println!("Finished without a stop: {ok}");
            ExitCode::SUCCESS
        }
        (Err(err), _) => {
            println!("Failed: {err:#}");
            ExitCode::FAILURE
        }
    }
}
