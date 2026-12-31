//! The boundary between the core and whatever shows it to the user. Every
//! type here is plain data so the trait can later be served over a protocol.

use crate::stop::Stop;
use crate::tr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Success,
    Warn,
    Error,
    /// Starts a section, such as one module's install.
    Heading,
    /// Unstyled text.
    Plain,
}

#[derive(Debug, Clone)]
pub struct SelectItem {
    pub label: String,
    pub status: String,
    pub description: String,
}

#[derive(Debug, Clone)]
pub struct SummaryRow {
    pub name: String,
    pub text: String,
    pub level: Level,
}

/// The user backed out of a prompt or stopped the run, which ends it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(tr!("Cancelled."))
    }
}

impl std::error::Error for Cancelled {}

/// Whether `err` is a cancel, however much context it gathered on the way.
pub fn is_cancel(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| cause.is::<Cancelled>())
}

/// What a prompt asks, with the lines that explain it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Question<'a> {
    pub text: &'a str,
    /// Shown with the question, empty when it needs none.
    pub detail: &'a str,
    /// How `detail` reads: `Info`, or `Warn` for a warning.
    pub level: Level,
}

impl<'a> Question<'a> {
    pub fn new(text: &'a str) -> Self {
        Self {
            text,
            detail: "",
            level: Level::Info,
        }
    }

    pub fn detail(self, detail: &'a str) -> Self {
        Self { detail, ..self }
    }

    pub fn warning(self, detail: &'a str) -> Self {
        Self {
            detail,
            level: Level::Warn,
            ..self
        }
    }
}

impl<'a> From<&'a str> for Question<'a> {
    fn from(text: &'a str) -> Self {
        Self::new(text)
    }
}

/// Every prompt returns `Err(Cancelled)` when the user backs out of it.
/// With nobody to ask, as on a closed stdin, it returns its default.
pub trait Frontend {
    fn message(&self, level: Level, text: &str);

    /// `default` is the answer when the user gives none.
    fn confirm(&self, question: Question, default: bool) -> Result<bool, Cancelled>;

    /// Returns the index of the option picked.
    fn choose(
        &self,
        question: Question,
        options: &[String],
        default: usize,
    ) -> Result<usize, Cancelled>;

    /// `Ok(None)` when there is nobody to answer, as on a closed stdin.
    fn input(&self, question: Question, default: &str) -> Result<Option<String>, Cancelled>;

    /// `selected` holds one flag per item and is returned as the user left it.
    fn select(
        &self,
        question: Question,
        items: &[SelectItem],
        selected: Vec<bool>,
    ) -> Result<Vec<bool>, Cancelled>;

    fn summary(&self, rows: &[SummaryRow]);

    /// A line a plugin wrote to its stdout or stderr.
    fn output(&self, line: &str);

    /// What a plugin is doing now, optionally as step `current` of `total`.
    fn progress(&self, text: &str, current: Option<u64>, total: Option<u64>);

    /// The signal that ends the run, asked for as each operation starts. A
    /// front end that can stop one returns clones of a `Stop` it keeps, and
    /// answers every prompt with `Cancelled` once it has raised it.
    fn stop(&self) -> Stop {
        Stop::never()
    }
}

/// Writes what a run says to a log file, for runs nobody is watching.
/// Questions get their default answer.
pub struct LogFrontend {
    file: std::fs::File,
}

impl LogFrontend {
    pub fn append(path: &std::path::Path) -> std::io::Result<Self> {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        Ok(Self { file })
    }

    fn line(&self, text: &str) {
        use std::io::Write;
        let _ = writeln!(&self.file, "{text}");
    }
}

impl Frontend for LogFrontend {
    fn message(&self, _level: Level, text: &str) {
        self.line(text);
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
}

/// A frontend for tests: it records what it is told, answers each yes or no
/// question from a script, and cancels every other prompt.
#[cfg(test)]
pub(crate) mod testing {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    use super::*;

    #[derive(Default)]
    pub struct Scripted {
        answers: RefCell<VecDeque<bool>>,
        /// Each prompt as (text, detail).
        pub asked: RefCell<Vec<(String, String)>>,
        pub said: RefCell<Vec<String>>,
        /// Handed to the core when set.
        stop: Option<Stop>,
    }

    impl Scripted {
        /// Cancels once `answers` runs out.
        pub fn new(answers: impl IntoIterator<Item = bool>) -> Self {
            Self {
                answers: RefCell::new(answers.into_iter().collect()),
                ..Self::default()
            }
        }

        /// Cancels every prompt and hands `stop` to the core.
        pub fn stopped_by(stop: &Stop) -> Self {
            Self {
                stop: Some(stop.clone()),
                ..Self::default()
            }
        }

        fn note(&self, question: Question) {
            self.asked
                .borrow_mut()
                .push((question.text.to_owned(), question.detail.to_owned()));
        }
    }

    impl Frontend for Scripted {
        fn message(&self, _level: Level, text: &str) {
            self.said.borrow_mut().push(text.to_owned());
        }

        fn confirm(&self, question: Question, _default: bool) -> Result<bool, Cancelled> {
            self.note(question);
            self.answers.borrow_mut().pop_front().ok_or(Cancelled)
        }

        fn choose(
            &self,
            question: Question,
            _options: &[String],
            _default: usize,
        ) -> Result<usize, Cancelled> {
            self.note(question);
            Err(Cancelled)
        }

        fn input(&self, question: Question, _default: &str) -> Result<Option<String>, Cancelled> {
            self.note(question);
            Err(Cancelled)
        }

        fn select(
            &self,
            question: Question,
            _items: &[SelectItem],
            _selected: Vec<bool>,
        ) -> Result<Vec<bool>, Cancelled> {
            self.note(question);
            Err(Cancelled)
        }

        fn summary(&self, _rows: &[SummaryRow]) {}

        fn output(&self, line: &str) {
            self.said.borrow_mut().push(line.to_owned());
        }

        fn progress(&self, _text: &str, _current: Option<u64>, _total: Option<u64>) {}

        fn stop(&self) -> Stop {
            self.stop.clone().unwrap_or_else(Stop::never)
        }
    }
}

#[cfg(test)]
mod tests {
    use anyhow::Context as _;

    use super::*;

    #[test]
    fn a_cancel_is_found_under_any_context() {
        let asked: Result<bool, Cancelled> = Err(Cancelled);
        let err = (|| -> anyhow::Result<bool> { Ok(asked?) })()
            .context("a needs b")
            .context("adding a")
            .unwrap_err();
        assert!(is_cancel(&err));
        assert_eq!(Cancelled.to_string(), "Cancelled.");
        assert!(!is_cancel(&anyhow::anyhow!("Cancelled.")));
    }

    #[test]
    fn a_question_carries_its_detail() {
        let plain: Question = "Add it?".into();
        assert_eq!((plain.detail, plain.level), ("", Level::Info));
        let warned = plain.warning("It runs its own code.");
        assert_eq!(warned.text, "Add it?");
        assert_eq!(
            (warned.detail, warned.level),
            ("It runs its own code.", Level::Warn)
        );
        assert_eq!(plain.detail("Why").level, Level::Info);
    }
}
