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
