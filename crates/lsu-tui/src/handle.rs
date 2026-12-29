//! The `Frontend` a running action talks to. The action runs on a worker
//! thread while the main thread draws, so each call only changes the shared
//! view, and a prompt blocks the worker until the main thread sends back the
//! answer.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};

use lsu_core::frontend::{Frontend, Level, SelectItem, SummaryRow};

use crate::term::lock;
use crate::view::{Answer, Prompt, State};

#[derive(Default)]
pub struct Shared {
    pub view: Mutex<State>,
    /// The view changed since it was last drawn.
    pub dirty: AtomicBool,
    reply: Mutex<Option<Sender<Answer>>>,
}

impl Shared {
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

    fn ask(&self, prompt: Prompt) -> Option<Answer> {
        let (tx, rx) = mpsc::channel();
        *lock(&self.reply) = Some(tx);
        self.update(|view| view.set_prompt(prompt));
        rx.recv().ok()
    }
}

pub struct Handle(pub Arc<Shared>);

impl Frontend for Handle {
    fn message(&self, level: Level, text: &str) {
        self.0.update(|view| view.push(Some(level), text));
    }

    fn confirm(&self, question: &str, default: bool) -> bool {
        let prompt = Prompt::Confirm {
            question: question.to_owned(),
            default,
            yes: default,
        };
        match self.0.ask(prompt) {
            Some(Answer::Bool(yes)) => yes,
            _ => default,
        }
    }

    fn choose(&self, title: &str, options: &[String], default: usize) -> usize {
        let prompt = Prompt::Choose {
            title: title.to_owned(),
            options: options.to_vec(),
            default,
            cursor: default,
        };
        match self.0.ask(prompt) {
            Some(Answer::Index(index)) => index,
            _ => default,
        }
    }

    fn input(&self, prompt: &str, default: &str) -> Option<String> {
        let prompt = Prompt::Input {
            prompt: prompt.to_owned(),
            default: default.to_owned(),
            value: String::new(),
        };
        match self.0.ask(prompt) {
            Some(Answer::Text(text)) => Some(text),
            _ => None,
        }
    }

    fn select(&self, title: &str, items: &[SelectItem], selected: Vec<bool>) -> Vec<bool> {
        let prompt = Prompt::Select {
            title: title.to_owned(),
            items: items.to_vec(),
            initial: selected.clone(),
            selected: selected.clone(),
            cursor: 0,
        };
        match self.0.ask(prompt) {
            Some(Answer::Flags(flags)) => flags,
            _ => selected,
        }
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

    fn confirm(&self, _question: &str, default: bool) -> bool {
        default
    }

    fn choose(&self, _title: &str, _options: &[String], default: usize) -> usize {
        default
    }

    fn input(&self, _prompt: &str, _default: &str) -> Option<String> {
        None
    }

    fn select(&self, _title: &str, _items: &[SelectItem], selected: Vec<bool>) -> Vec<bool> {
        selected
    }

    fn summary(&self, _rows: &[SummaryRow]) {}

    fn output(&self, _line: &str) {}

    fn progress(&self, _text: &str, _current: Option<u64>, _total: Option<u64>) {}
}
