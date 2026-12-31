//! The `Frontend` a job talks to. A job runs on a worker thread while the
//! toolkit's event loop owns the main thread, so every call is turned into an
//! event for that loop, and a question blocks the worker until the window
//! sends back the answer.

use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard};

use lsu_core::frontend::{Cancelled, Frontend, Level, Question, SelectItem, SummaryRow};
use lsu_core::stop::Stop;

use crate::texts;

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// A question as its dialog shows it. Every dialog also has Cancel.
#[derive(Debug, Clone, PartialEq)]
pub struct Prompt {
    pub text: String,
    /// What explains the question, empty when it needs nothing.
    pub detail: String,
    /// `detail` is a warning.
    pub warn: bool,
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Confirm {
        /// The label of the button that agrees.
        yes: String,
        /// The label of the button that declines, empty when Cancel does that.
        no: String,
        default: bool,
    },
    Choose {
        options: Vec<String>,
        default: usize,
    },
    Input {
        default: String,
    },
    Select {
        items: Vec<(String, String, String)>,
        selected: Vec<bool>,
    },
}

impl Prompt {
    pub fn new(question: Question, kind: Kind) -> Self {
        Self {
            text: question.text.to_owned(),
            detail: question.detail.to_owned(),
            warn: question.level == Level::Warn,
            kind,
        }
    }

    /// Asks before doing something. `yes` labels the button that goes ahead,
    /// and Cancel is the default.
    pub fn decide(question: Question, yes: &str) -> Self {
        let kind = Kind::Confirm {
            yes: yes.to_owned(),
            no: String::new(),
            default: false,
        };
        Self::new(question, kind)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Bool(bool),
    Index(usize),
    Text(String),
    Flags(Vec<bool>),
    Cancelled,
}

/// Questions a job words itself while it runs, which name their buttons.
pub trait Ask: Frontend {
    /// See `Prompt::decide`. False when cancelled.
    fn decide(&self, question: Question, yes: &str) -> bool;

    /// The index of the option picked, or `None` when cancelled.
    fn pick(&self, title: &str, options: &[String]) -> Option<usize>;

    /// From here on a yes or no question from the core that carries a
    /// warning asks whether to go ahead, so its buttons are Cancel and `yes`.
    fn agree_as(&self, yes: &str);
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
    /// Ends the job once the window raises its clone.
    stop: Stop,
    /// See `Ask::agree_as`.
    agree: Mutex<Option<String>>,
}

impl<S: Sink> Bridge<S> {
    pub fn new(sink: S, replies: Replies, stop: Stop) -> Self {
        Self {
            sink,
            replies,
            stop,
            agree: Mutex::new(None),
        }
    }

    /// `None` when the window is gone, so nobody can answer. A stopped job
    /// asks nothing and gets `Cancelled`.
    fn ask(&self, prompt: Prompt) -> Option<Answer> {
        let (tx, rx) = mpsc::channel();
        *lock(&self.replies.0) = Some(tx);
        // Checked with the way back in place, so a stop from here on finds it.
        if self.stop.raised() {
            self.replies.abandon();
            return Some(Answer::Cancelled);
        }
        self.sink.send(Event::Prompt(prompt));
        rx.recv().ok()
    }

    /// Asks a question of the core's. What explains it joins the log too.
    fn ask_core(&self, question: Question, kind: Kind) -> Result<Option<Answer>, Cancelled> {
        self.stop.check()?;
        if !question.detail.is_empty() {
            let line = Event::Line(Some(question.level), question.detail.to_owned());
            self.sink.send(line);
        }
        match self.ask(Prompt::new(question, kind)) {
            Some(Answer::Cancelled) => Err(Cancelled),
            answer => Ok(answer),
        }
    }
}

impl<S: Sink> Ask for Bridge<S> {
    fn decide(&self, question: Question, yes: &str) -> bool {
        self.ask(Prompt::decide(question, yes)) == Some(Answer::Bool(true))
    }

    fn pick(&self, title: &str, options: &[String]) -> Option<usize> {
        let kind = Kind::Choose {
            options: options.to_vec(),
            default: 0,
        };
        match self.ask(Prompt::new(title.into(), kind)) {
            Some(Answer::Index(index)) if index < options.len() => Some(index),
            _ => None,
        }
    }

    fn agree_as(&self, yes: &str) {
        *lock(&self.agree) = Some(yes.to_owned());
    }
}

impl<S: Sink> Frontend for Bridge<S> {
    fn message(&self, level: Level, text: &str) {
        self.sink.send(Event::Line(Some(level), text.to_owned()));
    }

    fn confirm(&self, question: Question, default: bool) -> Result<bool, Cancelled> {
        let agree = lock(&self.agree).clone();
        let kind = match agree.filter(|_| question.level == Level::Warn) {
            Some(yes) => Kind::Confirm {
                yes,
                no: String::new(),
                default: false,
            },
            None => Kind::Confirm {
                yes: texts::yes().to_owned(),
                no: texts::no().to_owned(),
                default,
            },
        };
        Ok(match self.ask_core(question, kind)? {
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
        let kind = Kind::Choose {
            options: options.to_vec(),
            default,
        };
        Ok(match self.ask_core(question, kind)? {
            Some(Answer::Index(index)) if index < options.len() => index,
            _ => default,
        })
    }

    fn input(&self, question: Question, default: &str) -> Result<Option<String>, Cancelled> {
        let kind = Kind::Input {
            default: default.to_owned(),
        };
        Ok(match self.ask_core(question, kind)? {
            Some(Answer::Text(text)) if !text.is_empty() => Some(text),
            Some(_) => Some(default.to_owned()),
            None => None,
        })
    }

    fn select(
        &self,
        question: Question,
        items: &[SelectItem],
        selected: Vec<bool>,
    ) -> Result<Vec<bool>, Cancelled> {
        let kind = Kind::Select {
            items: items
                .iter()
                .map(|i| (i.label.clone(), i.status.clone(), i.description.clone()))
                .collect(),
            selected: selected.clone(),
        };
        Ok(match self.ask_core(question, kind)? {
            Some(Answer::Flags(flags)) if flags.len() == selected.len() => flags,
            _ => selected,
        })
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

    fn stop(&self) -> Stop {
        self.stop.clone()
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

impl Ask for Quiet {
    fn decide(&self, _question: Question, _yes: &str) -> bool {
        false
    }

    fn pick(&self, _title: &str, _options: &[String]) -> Option<usize> {
        None
    }

    fn agree_as(&self, _yes: &str) {}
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
        (Bridge::new(script, replies, Stop::new()), events)
    }

    fn items() -> [SelectItem; 2] {
        let item = SelectItem {
            label: "one".into(),
            status: String::new(),
            description: String::new(),
        };
        [item.clone(), item]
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
            Answer::Bool(false),
            Answer::Index(2),
            Answer::Text("typed".into()),
            Answer::Text(String::new()),
            Answer::Flags(vec![false, true]),
        ]);
        assert_eq!(ui.confirm("Sure?".into(), false), Ok(true));
        assert_eq!(ui.confirm("Sure?".into(), true), Ok(false));
        let options = ["a".to_owned(), "b".to_owned(), "c".to_owned()];
        assert_eq!(ui.choose("Which?".into(), &options, 0), Ok(2));
        assert_eq!(ui.input("Name".into(), "x"), Ok(Some("typed".into())));
        assert_eq!(ui.input("Name".into(), "x"), Ok(Some("x".into())));
        assert_eq!(
            ui.select("Pick".into(), &items(), vec![true, false]),
            Ok(vec![false, true])
        );
        assert_eq!(lock(&events).len(), 6);
    }

    #[test]
    fn cancel_at_any_question_of_the_cores_is_an_error() {
        let (ui, _) = bridge(vec![Answer::Cancelled; 4]);
        assert_eq!(ui.confirm("Sure?".into(), true), Err(Cancelled));
        assert_eq!(
            ui.choose("Which?".into(), &["a".to_owned()], 0),
            Err(Cancelled)
        );
        assert_eq!(ui.input("Folder".into(), "/x"), Err(Cancelled));
        assert_eq!(
            ui.select("Pick".into(), &items(), vec![true, false]),
            Err(Cancelled)
        );
    }

    #[test]
    fn the_cores_question_brings_its_detail_which_joins_the_log() {
        let (ui, events) = bridge(vec![Answer::Bool(true), Answer::Bool(true)]);
        let warned = Question::new("Add this plugin?").warning("It runs its own code.");
        ui.confirm(warned, false).unwrap();
        ui.confirm(Question::new("Keep it?"), true).unwrap();
        let yes_no = |default| Kind::Confirm {
            yes: "Yes".into(),
            no: "No".into(),
            default,
        };
        assert_eq!(
            *lock(&events),
            [
                Event::Line(Some(Level::Warn), "It runs its own code.".into()),
                Event::Prompt(Prompt {
                    text: "Add this plugin?".into(),
                    detail: "It runs its own code.".into(),
                    warn: true,
                    kind: yes_no(false),
                }),
                Event::Prompt(Prompt {
                    text: "Keep it?".into(),
                    detail: String::new(),
                    warn: false,
                    kind: yes_no(true),
                }),
            ]
        );
    }

    #[test]
    fn a_warning_the_job_named_a_button_for_asks_whether_to_go_ahead() {
        let (ui, events) = bridge(vec![
            Answer::Bool(true),
            Answer::Cancelled,
            Answer::Bool(false),
        ]);
        ui.agree_as("Remove all");
        let warned = Question::new("Remove all listed plugins?").warning("b needs a.");
        assert_eq!(ui.confirm(warned, false), Ok(true));
        assert_eq!(ui.confirm(warned, false), Err(Cancelled));
        // A plugin's question in the same job keeps Yes and No.
        assert_eq!(ui.confirm("Keep settings?".into(), true), Ok(false));
        let events = lock(&events);
        assert!(matches!(
            &events[1],
            Event::Prompt(Prompt { kind: Kind::Confirm { yes, no, default: false }, .. })
                if yes == "Remove all" && no.is_empty()
        ));
        assert!(matches!(
            &events[4],
            Event::Prompt(Prompt { kind: Kind::Confirm { yes, no, default: true }, .. })
                if yes == "Yes" && no == "No"
        ));
    }

    #[test]
    fn a_jobs_own_questions_name_their_button_and_can_be_cancelled() {
        let (ui, events) = bridge(vec![
            Answer::Bool(true),
            Answer::Cancelled,
            Answer::Index(1),
            Answer::Cancelled,
        ]);
        let question = Question::new("Delete x anyway?").warning("Its remove step failed.");
        assert!(ui.decide(question, "Delete anyway"));
        assert!(!ui.decide(question, "Delete anyway"));
        let options = ["a".to_owned(), "b".to_owned()];
        assert_eq!(ui.pick("Which?", &options), Some(1));
        assert_eq!(ui.pick("Which?", &options), None);
        // Their detail is the job's to log.
        assert_eq!(lock(&events).len(), 4);
        assert_eq!(
            lock(&events)[0],
            Event::Prompt(Prompt::decide(question, "Delete anyway"))
        );
    }

    #[test]
    fn a_window_that_is_gone_answers_with_the_default() {
        struct Gone(Replies);
        impl Sink for Gone {
            fn send(&self, event: Event) {
                if matches!(event, Event::Prompt(_)) {
                    self.0.abandon();
                }
            }
        }
        let replies = Replies::default();
        let ui = Bridge::new(Gone(replies.clone()), replies.clone(), Stop::new());
        assert_eq!(ui.confirm("Sure?".into(), true), Ok(true));
        assert_eq!(ui.choose("Which?".into(), &["a".to_owned()], 0), Ok(0));
        assert_eq!(ui.input("Name".into(), "x"), Ok(None));
        assert_eq!(
            ui.select("Pick".into(), &items(), vec![true, false]),
            Ok(vec![true, false])
        );
        assert!(!ui.decide("Remove x?".into(), "Remove"));
        assert_eq!(ui.pick("Which?", &["a".to_owned()]), None);
        assert!(!replies.answer(Answer::Bool(true)));
    }

    #[test]
    fn a_stopped_job_is_cancelled_at_every_question_and_asks_none() {
        let (ui, events) = bridge(Vec::new());
        // The core raises nothing, but must be handed the same signal.
        ui.stop().raise();
        assert!(ui.stop.raised());
        let warned = Question::new("Sure?").warning("It cannot be undone.");
        assert_eq!(ui.confirm(warned, true), Err(Cancelled));
        assert_eq!(
            ui.choose("Which?".into(), &["a".to_owned()], 0),
            Err(Cancelled)
        );
        assert_eq!(ui.input("Folder".into(), "/x"), Err(Cancelled));
        assert_eq!(
            ui.select("Pick".into(), &items(), vec![true, false]),
            Err(Cancelled)
        );
        assert!(!ui.decide("Remove x?".into(), "Remove"));
        assert_eq!(ui.pick("Which?", &["a".to_owned()]), None);
        assert!(lock(&events).is_empty());
        assert!(!ui.replies.answer(Answer::Bool(true)));
    }
}
