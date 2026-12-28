//! The boundary between the core and whatever shows it to the user. Every
//! type here is plain data so the trait can later be served over a protocol.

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

pub trait Frontend {
    fn message(&self, level: Level, text: &str);

    /// `default` is the answer when the user gives none.
    fn confirm(&self, question: &str, default: bool) -> bool;

    /// Returns the index of the option picked.
    fn choose(&self, title: &str, options: &[String], default: usize) -> usize;

    /// `None` when there is nobody to answer, as on a closed stdin.
    fn input(&self, prompt: &str, default: &str) -> Option<String>;

    /// `selected` holds one flag per item and is returned as the user left it.
    fn select(&self, title: &str, items: &[SelectItem], selected: Vec<bool>) -> Vec<bool>;

    fn summary(&self, rows: &[SummaryRow]);

    /// A line a plugin wrote to its stdout or stderr.
    fn output(&self, line: &str);

    /// What a plugin is doing now, optionally as step `current` of `total`.
    fn progress(&self, text: &str, current: Option<u64>, total: Option<u64>);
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
