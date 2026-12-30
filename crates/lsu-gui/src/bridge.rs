//! The `Frontend` a job talks to. A job runs on a worker thread while the
//! toolkit's event loop owns the main thread, so every call is turned into an
//! event for that loop, and a question blocks the worker until the window
//! sends back the answer.

use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard};

use lsu_core::frontend::{Frontend, Level, SelectItem, SummaryRow};

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, Clone, PartialEq)]
pub enum Prompt {
    Confirm {
        question: String,
        /// What going ahead does, when the question alone does not say.
        detail: String,
        /// The label of the button for each answer.
        yes: String,
        no: String,
        default: bool,
    },
    Choose {
        title: String,
        options: Vec<String>,
        default: usize,
        /// Whether the dialog has a Cancel button.
        cancel: bool,
    },
    Input {
        prompt: String,
        /// What to type, when the prompt alone does not say.
        detail: String,
        default: String,
        cancel: bool,
    },
    Select {
        title: String,
        items: Vec<(String, String, String)>,
        selected: Vec<bool>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Bool(bool),
    Index(usize),
    Text(String),
    Flags(Vec<bool>),
    /// The user cancelled a question that offers that.
    Cancelled,
}

/// Questions the window words itself. Unlike the core's, they name their
/// buttons and can be cancelled.
pub trait Ask: Frontend {
    /// Asks before doing something. `yes` labels the button that goes ahead,
    /// and Cancel is the default.
    fn decide(&self, question: &str, detail: &str, yes: &str) -> bool;

    /// The index of the option picked, or `None` when cancelled.
    fn pick(&self, title: &str, options: &[String]) -> Option<usize>;

    /// The text typed, or `None` when cancelled. `detail` says what to type.
    fn text(&self, prompt: &str, detail: &str, default: &str) -> Option<String>;
}

/// What a job tells the window.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A message at a level, or with none a line a plugin printed.
    Line(Option<Level>, String),
    Progress {
        text: String,
        current: Option<u64>,
        total: Option<u64>,
    },
    Summary(Vec<(String, String, Level)>),
    Prompt(Prompt),
}

/// Where events go: the event loop, or a test.
pub trait Sink: Send + Sync {
    fn send(&self, event: Event);
}

/// Holds the way back to a job that is waiting on a question.
#[derive(Clone, Default)]
pub struct Replies(Arc<Mutex<Option<Sender<Answer>>>>);

impl Replies {
    /// Hands the answer to the waiting job. False when none is waiting.
    pub fn answer(&self, answer: Answer) -> bool {
        match lock(&self.0).take() {
            Some(reply) => reply.send(answer).is_ok(),
            None => false,
        }
    }

    /// Lets a waiting job go on with the default, for when the window is gone.
    pub fn abandon(&self) {
        lock(&self.0).take();
    }
}

pub struct Bridge<S: Sink> {
    sink: S,
    replies: Replies,
}

impl<S: Sink> Bridge<S> {
    pub fn new(sink: S, replies: Replies) -> Self {
        Self { sink, replies }
    }

    fn ask(&self, prompt: Prompt) -> Answer {
        let (tx, rx) = mpsc::channel();
        *lock(&self.replies.0) = Some(tx);
        self.sink.send(Event::Prompt(prompt));
        rx.recv().unwrap_or(Answer::Cancelled)
    }
}

impl<S: Sink> Ask for Bridge<S> {
    fn decide(&self, question: &str, detail: &str, yes: &str) -> bool {
        let prompt = Prompt::Confirm {
            question: question.to_owned(),
            detail: detail.to_owned(),
            yes: yes.to_owned(),
            no: "Cancel".to_owned(),
            default: false,
        };
        self.ask(prompt) == Answer::Bool(true)
    }

    fn pick(&self, title: &str, options: &[String]) -> Option<usize> {
        let prompt = Prompt::Choose {
            title: title.to_owned(),
            options: options.to_vec(),
            default: 0,
            cancel: true,
        };
        match self.ask(prompt) {
            Answer::Index(index) if index < options.len() => Some(index),
            _ => None,
        }
    }

    fn text(&self, prompt: &str, detail: &str, default: &str) -> Option<String> {
        let ask = Prompt::Input {
            prompt: prompt.to_owned(),
            detail: detail.to_owned(),
            default: default.to_owned(),
            cancel: true,
        };
        match self.ask(ask) {
            Answer::Text(text) => Some(text),
            _ => None,
        }
    }
}

impl<S: Sink> Frontend for Bridge<S> {
    fn message(&self, level: Level, text: &str) {
        self.sink.send(Event::Line(Some(level), text.to_owned()));
    }

    fn confirm(&self, question: &str, default: bool) -> bool {
        let prompt = Prompt::Confirm {
            question: question.to_owned(),
            detail: String::new(),
            yes: "Yes".to_owned(),
            no: "No".to_owned(),
            default,
        };
        match self.ask(prompt) {
            Answer::Bool(yes) => yes,
            _ => default,
        }
    }

    fn choose(&self, title: &str, options: &[String], default: usize) -> usize {
        let prompt = Prompt::Choose {
            title: title.to_owned(),
            options: options.to_vec(),
            default,
            cancel: false,
        };
        match self.ask(prompt) {
            Answer::Index(index) if index < options.len() => index,
            _ => default,
        }
    }

    fn input(&self, prompt: &str, default: &str) -> Option<String> {
        let ask = Prompt::Input {
            prompt: prompt.to_owned(),
            detail: String::new(),
            default: default.to_owned(),
            cancel: false,
        };
        Some(match self.ask(ask) {
            Answer::Text(text) if !text.is_empty() => text,
            _ => default.to_owned(),
        })
    }

    fn select(&self, title: &str, items: &[SelectItem], selected: Vec<bool>) -> Vec<bool> {
        let prompt = Prompt::Select {
            title: title.to_owned(),
            items: items
                .iter()
                .map(|i| (i.label.clone(), i.status.clone(), i.description.clone()))
                .collect(),
            selected: selected.clone(),
        };
        match self.ask(prompt) {
            Answer::Flags(flags) if flags.len() == selected.len() => flags,
            _ => selected,
        }
    }

    fn summary(&self, rows: &[SummaryRow]) {
        let rows = rows
            .iter()
            .map(|r| (r.name.clone(), r.text.clone(), r.level))
            .collect();
        self.sink.send(Event::Summary(rows));
    }

    fn output(&self, line: &str) {
        self.sink.send(Event::Line(None, line.to_owned()));
    }

    fn progress(&self, text: &str, current: Option<u64>, total: Option<u64>) {
        self.sink.send(Event::Progress {
            text: text.to_owned(),
            current,
            total,
        });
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

impl Ask for Quiet {
    fn decide(&self, _question: &str, _detail: &str, _yes: &str) -> bool {
        false
    }

    fn pick(&self, _title: &str, _options: &[String]) -> Option<usize> {
        None
    }

    fn text(&self, _prompt: &str, _detail: &str, _default: &str) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    /// Records events, and answers each question with the next answer given.
    struct Script {
        events: Arc<Mutex<Vec<Event>>>,
        answers: Mutex<Vec<Answer>>,
        replies: Replies,
    }

    impl Sink for Script {
        fn send(&self, event: Event) {
            let question = matches!(event, Event::Prompt(_));
            lock(&self.events).push(event);
            if question {
                let answer = lock(&self.answers).remove(0);
                // From another thread, as the window would.
                let replies = self.replies.clone();
                thread::spawn(move || replies.answer(answer));
            }
        }
    }

    fn bridge(answers: Vec<Answer>) -> (Bridge<Script>, Arc<Mutex<Vec<Event>>>) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let replies = Replies::default();
        let script = Script {
            events: Arc::clone(&events),
            answers: Mutex::new(answers),
            replies: replies.clone(),
        };
        (Bridge::new(script, replies), events)
    }

    #[test]
    fn calls_become_events_in_order() {
        let (ui, events) = bridge(Vec::new());
        ui.message(Level::Warn, "careful");
        ui.output("from a plugin");
        ui.progress("step", Some(1), Some(3));
        ui.summary(&[SummaryRow {
            name: "Wine".into(),
            text: "11".into(),
            level: Level::Plain,
        }]);
        assert_eq!(
            *lock(&events),
            [
                Event::Line(Some(Level::Warn), "careful".into()),
                Event::Line(None, "from a plugin".into()),
                Event::Progress {
                    text: "step".into(),
                    current: Some(1),
                    total: Some(3)
                },
                Event::Summary(vec![("Wine".into(), "11".into(), Level::Plain)]),
            ]
        );
    }

    #[test]
    fn a_question_waits_for_its_answer() {
        let (ui, events) = bridge(vec![
            Answer::Bool(true),
            Answer::Index(2),
            Answer::Text("typed".into()),
            Answer::Flags(vec![false, true]),
        ]);
        assert!(ui.confirm("Sure?", false));
        let options = ["a".to_owned(), "b".to_owned(), "c".to_owned()];
        assert_eq!(ui.choose("Which?", &options, 0), 2);
        assert_eq!(ui.input("Name", "x").as_deref(), Some("typed"));
        let items = [SelectItem {
            label: "one".into(),
            status: String::new(),
            description: String::new(),
        }];
        let items = [items[0].clone(), items[0].clone()];
        assert_eq!(ui.select("Pick", &items, vec![true, false]), [false, true]);
        assert_eq!(lock(&events).len(), 4);
    }

    #[test]
    fn a_bad_answer_is_the_default() {
        let (ui, _) = bridge(vec![
            Answer::Cancelled,
            Answer::Index(9),
            Answer::Cancelled,
            Answer::Text(String::new()),
            Answer::Flags(vec![true]),
        ]);
        assert!(ui.confirm("Sure?", true));
        let options = ["a".to_owned(), "b".to_owned()];
        assert_eq!(ui.choose("Which?", &options, 1), 1);
        assert_eq!(ui.input("Folder", "/x").as_deref(), Some("/x"));
        assert_eq!(ui.input("Folder", "/x").as_deref(), Some("/x"));
        let item = SelectItem {
            label: "one".into(),
            status: String::new(),
            description: String::new(),
        };
        assert_eq!(
            ui.select("Pick", &[item.clone(), item], vec![true, false]),
            [true, false]
        );
    }

    #[test]
    fn the_windows_own_questions_name_their_buttons_and_can_be_cancelled() {
        let (ui, events) = bridge(vec![
            Answer::Bool(true),
            Answer::Bool(false),
            Answer::Index(1),
            Answer::Cancelled,
            Answer::Text(String::new()),
            Answer::Cancelled,
        ]);
        assert!(ui.decide("Remove x?", "It is deleted.", "Remove"));
        assert!(!ui.decide("Remove x?", "", "Remove"));
        let options = ["a".to_owned(), "b".to_owned()];
        assert_eq!(ui.pick("Which?", &options), Some(1));
        assert_eq!(ui.pick("Which?", &options), None);
        assert_eq!(ui.text("Arguments", "", "x").as_deref(), Some(""));
        assert_eq!(ui.text("Arguments", "", "x"), None);

        let events = lock(&events);
        assert_eq!(
            events[0],
            Event::Prompt(Prompt::Confirm {
                question: "Remove x?".into(),
                detail: "It is deleted.".into(),
                yes: "Remove".into(),
                no: "Cancel".into(),
                default: false,
            })
        );
        assert!(matches!(
            events[2],
            Event::Prompt(Prompt::Choose { cancel: true, .. })
        ));
        assert!(matches!(
            events[4],
            Event::Prompt(Prompt::Input { cancel: true, .. })
        ));
    }

    #[test]
    fn the_cores_questions_cannot_be_cancelled() {
        let (ui, events) = bridge(vec![
            Answer::Bool(false),
            Answer::Index(0),
            Answer::Text("t".into()),
        ]);
        ui.confirm("Sure?", true);
        ui.choose("Which?", &["a".to_owned()], 0);
        ui.input("Name", "x");
        let events = lock(&events);
        assert!(matches!(
            &events[0],
            Event::Prompt(Prompt::Confirm { yes, no, default: true, .. }) if yes == "Yes" && no == "No"
        ));
        assert!(matches!(
            events[1],
            Event::Prompt(Prompt::Choose { cancel: false, .. })
        ));
        assert!(matches!(
            events[2],
            Event::Prompt(Prompt::Input { cancel: false, .. })
        ));
    }

    #[test]
    fn a_window_that_is_gone_answers_with_the_default() {
        struct Gone(Replies);
        impl Sink for Gone {
            fn send(&self, _event: Event) {
                self.0.abandon();
            }
        }
        let replies = Replies::default();
        let ui = Bridge::new(Gone(replies.clone()), replies.clone());
        assert!(!ui.confirm("Sure?", false));
        assert!(!ui.decide("Remove x?", "", "Remove"));
        assert_eq!(ui.pick("Which?", &["a".to_owned()]), None);
        assert!(!replies.answer(Answer::Bool(true)));
    }
}
