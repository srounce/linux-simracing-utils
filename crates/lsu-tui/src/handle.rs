//! The `Frontend` a running action talks to. The action runs on a worker
//! thread while the main thread draws, so each call only changes the shared
//! view, and a prompt blocks the worker until the main thread sends back the
//! answer.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};

use lsu_core::frontend::{Cancelled, Frontend, Level, Question, SelectItem, SummaryRow};
use lsu_core::stop::Stop;

use crate::term::lock;
use crate::view::{Answer, Prompt, State};

#[derive(Default)]
pub struct Shared {
    pub view: Mutex<State>,
    /// The view changed since it was last drawn.
    pub dirty: AtomicBool,
    reply: Mutex<Option<Sender<Answer>>>,
    /// Ends the action that is running, or the last one that ran.
    stop: Mutex<Option<Stop>>,
}

impl Shared {
    /// Gives the action about to start a stop signal of its own.
    pub fn begin(&self) {
        *lock(&self.stop) = Some(Stop::new());
    }

    /// Ends the running action and keeps the program open: the core stops
    /// what it is doing and the action returns `Cancelled`.
    pub fn stop(&self) {
        // Raised under the view's lock, as `ask` checks it there.
        self.update(|view| {
            if let Some(stop) = &*lock(&self.stop) {
                stop.raise();
            }
            view.close_prompt();
        });
        self.answer(Answer::Cancelled);
    }

    /// Whether the action that is running, or the last that ran, was stopped.
    pub fn stopped(&self) -> bool {
        lock(&self.stop).as_ref().is_some_and(Stop::raised)
    }

    pub fn update(&self, change: impl FnOnce(&mut State)) {
        change(&mut lock(&self.view));
        self.dirty.store(true, Ordering::SeqCst);
    }

    /// Hands the answer to the action waiting on a prompt, if one is.
    pub fn answer(&self, answer: Answer) {
        if let Some(reply) = lock(&self.reply).take() {
            let _ = reply.send(answer);
        }
    }

    /// Shows `prompt` under the lines that explain it, which join the log.
    /// `Ok(None)` means nobody is left to answer.
    fn ask(&self, question: Question, prompt: Prompt) -> Result<Option<Answer>, Cancelled> {
        let (tx, rx) = mpsc::channel();
        *lock(&self.reply) = Some(tx);
        // A stopped action asks nothing more. Checked with the reply channel
        // in place, so a stop from here on finds it.
        let mut stopped = false;
        self.update(|view| {
            stopped = self.stopped();
            if stopped {
                return;
            }
            if !question.detail.is_empty() {
                view.push(Some(question.level), question.detail);
            }
            view.set_prompt(prompt);
        });
        if stopped {
            return Err(Cancelled);
        }
        match rx.recv() {
            Ok(Answer::Cancelled) => Err(Cancelled),
            answer => Ok(answer.ok()),
        }
    }
}

pub struct Handle(pub Arc<Shared>);

impl Frontend for Handle {
    fn message(&self, level: Level, text: &str) {
        self.0.update(|view| view.push(Some(level), text));
    }

    fn confirm(&self, question: Question, default: bool) -> Result<bool, Cancelled> {
        let prompt = Prompt::Confirm {
            question: question.text.to_owned(),
            detail: String::new(),
            yes: default,
        };
        Ok(match self.0.ask(question, prompt)? {
            Some(Answer::Bool(yes)) => yes,
            _ => default,
        })
    }

    fn choose(
        &self,
        question: Question,
        options: &[String],
        default: usize,
    ) -> Result<usize, Cancelled> {
        let prompt = Prompt::Choose {
            title: question.text.to_owned(),
            options: options.to_vec(),
            cursor: default,
        };
        Ok(match self.0.ask(question, prompt)? {
            Some(Answer::Index(index)) => index,
            _ => default,
        })
    }

    fn input(&self, question: Question, default: &str) -> Result<Option<String>, Cancelled> {
        let prompt = Prompt::Input {
            prompt: question.text.to_owned(),
            default: default.to_owned(),
            value: String::new(),
        };
        Ok(match self.0.ask(question, prompt)? {
            Some(Answer::Text(text)) => Some(text),
            _ => None,
        })
    }

    fn select(
        &self,
        question: Question,
        items: &[SelectItem],
        selected: Vec<bool>,
    ) -> Result<Vec<bool>, Cancelled> {
        let prompt = Prompt::Select {
            title: question.text.to_owned(),
            items: items.to_vec(),
            selected: selected.clone(),
            cursor: 0,
        };
        Ok(match self.0.ask(question, prompt)? {
            Some(Answer::Flags(flags)) => flags,
            _ => selected,
        })
    }

    fn summary(&self, rows: &[SummaryRow]) {
        self.0.update(|view| view.set_summary(rows));
    }

    fn output(&self, line: &str) {
        self.0.update(|view| view.push(None, line));
    }

    fn progress(&self, text: &str, current: Option<u64>, total: Option<u64>) {
        self.0
            .update(|view| view.set_progress(text, current, total));
    }

    fn stop(&self) -> Stop {
        lock(&self.0.stop).clone().unwrap_or_else(Stop::never)
    }
}

/// For work nobody watches, such as loading the plugin list: questions get
/// their default answer, and only warnings and errors are kept.
#[derive(Default)]
pub struct Quiet {
    pub problems: Mutex<Vec<String>>,
}

impl Frontend for Quiet {
    fn message(&self, level: Level, text: &str) {
        if matches!(level, Level::Warn | Level::Error) {
            lock(&self.problems).push(text.to_owned());
        }
    }

    fn confirm(&self, _question: Question, default: bool) -> Result<bool, Cancelled> {
        Ok(default)
    }

    fn choose(
        &self,
        _question: Question,
        _options: &[String],
        default: usize,
    ) -> Result<usize, Cancelled> {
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

    fn output(&self, _line: &str) {}

    fn progress(&self, _text: &str, _current: Option<u64>, _total: Option<u64>) {}
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::Duration;

    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    use super::*;

    /// Runs `ask` on a worker and gives it `answer` once its prompt is up.
    /// Returns what it got with the screen as it was while it waited.
    fn answered<T: Send + 'static>(
        ask: impl FnOnce(&Handle) -> T + Send + 'static,
        answer: Answer,
    ) -> (T, String) {
        let shared = Arc::new(Shared::default());
        let handle = Handle(Arc::clone(&shared));
        let worker = thread::spawn(move || ask(&handle));
        while !shared.dirty.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(1));
        }

        let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
        terminal
            .draw(|frame| lock(&shared.view).draw(frame))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let screen = buffer.content().iter().map(|cell| cell.symbol()).collect();

        shared.answer(answer);
        (worker.join().unwrap(), screen)
    }

    #[test]
    fn a_cancelled_prompt_is_an_error_and_an_answer_is_not() {
        let confirm = |ui: &Handle| ui.confirm(Question::new("Add it?"), false);
        assert_eq!(answered(confirm, Answer::Cancelled).0, Err(Cancelled));
        assert_eq!(answered(confirm, Answer::Bool(true)).0, Ok(true));

        let choose = |ui: &Handle| ui.choose("Which?".into(), &["a".to_owned()], 0);
        assert_eq!(answered(choose, Answer::Cancelled).0, Err(Cancelled));
        let input = |ui: &Handle| ui.input("Where?".into(), "here");
        assert_eq!(answered(input, Answer::Cancelled).0, Err(Cancelled));
        let select = |ui: &Handle| ui.select("Which?".into(), &[], Vec::new());
        assert_eq!(answered(select, Answer::Cancelled).0, Err(Cancelled));
    }

    #[test]
    fn a_stop_ends_the_running_action_and_keeps_the_rest_going() {
        let shared = Arc::new(Shared::default());
        shared.begin();

        // An action that is waiting for a program in the core.
        let handle = Handle(Arc::clone(&shared));
        let worker = thread::spawn(move || {
            let mut sleep = std::process::Command::new("sleep");
            lsu_core::proc::status(sleep.arg("60"), &handle.stop()).unwrap()
        });
        thread::sleep(Duration::from_millis(200));
        let started = std::time::Instant::now();
        shared.stop();
        assert_eq!(worker.join().unwrap(), Err(Cancelled));
        assert!(started.elapsed() < lsu_core::proc::GRACE);

        // Once stopped it asks nothing more.
        let handle = Handle(Arc::clone(&shared));
        assert_eq!(handle.confirm("Go on?".into(), true), Err(Cancelled));
        assert!(!lock(&shared.view).asking());

        // The next action starts with a signal of its own.
        shared.begin();
        assert!(handle.stop().can_be_raised() && !handle.stop().raised());
    }

    #[test]
    fn a_stop_cancels_the_question_an_action_waits_on() {
        let shared = Arc::new(Shared::default());
        shared.begin();
        let handle = Handle(Arc::clone(&shared));
        let worker = thread::spawn(move || handle.confirm("Go on?".into(), true));
        while !lock(&shared.view).asking() {
            thread::sleep(Duration::from_millis(1));
        }
        shared.stop();
        assert_eq!(worker.join().unwrap(), Err(Cancelled));
        assert!(!lock(&shared.view).asking());
    }

    #[test]
    fn what_explains_a_question_joins_the_log() {
        let confirm = |ui: &Handle| {
            ui.confirm(
                Question::new("Add it?").warning("It runs its own code."),
                false,
            )
        };
        let (_, screen) = answered(confirm, Answer::Bool(false));
        assert!(screen.contains("It runs its own code."));
        assert!(screen.contains("Add it?"));
    }
}
