//! The view of a running action: its log, progress, summary and prompts,
//! and how keys change it. Nothing here touches a
//! real terminal, so it is tested against ratatui's in-memory backend.

use std::collections::VecDeque;

use lsu_core::frontend::{Level, SelectItem, SummaryRow};
use lsu_core::{text, tr};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Clear, Paragraph, Row, Table};
use ratatui::Frame;
use unicode_width::UnicodeWidthChar;

use crate::theme::{self, key, Hint, Role, Status};

/// Older lines are dropped past this, so a long run cannot grow without end.
const LOG_LIMIT: usize = 10_000;

fn confirm_hints() -> Vec<Hint> {
    vec![
        (key::page(), tr!("key hint" => "scroll")),
        // A key hint says what a key does, in a word or two, beside the key.
        (key::left_right(), tr!("key hint" => "switch")),
        (text::yes_letter().to_owned(), tr!("key hint" => "yes")),
        (text::no_letter().to_owned(), tr!("key hint" => "no")),
        (key::enter(), tr!("key hint" => "accept")),
        (key::esc(), tr!("key hint" => "cancel")),
    ]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    /// `None` for what a plugin or a program printed.
    pub level: Option<Level>,
    pub text: String,
}

#[derive(Debug, Clone)]
pub enum Prompt {
    Confirm {
        question: String,
        /// Shown under the question, empty when it needs none.
        detail: String,
        yes: bool,
    },
    Choose {
        title: String,
        options: Vec<String>,
        cursor: usize,
    },
    Input {
        prompt: String,
        default: String,
        value: String,
    },
    Select {
        title: String,
        items: Vec<SelectItem>,
        selected: Vec<bool>,
        cursor: usize,
    },
    /// The run is over and the screen stays until a key closes it.
    Finished,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Bool(bool),
    Index(usize),
    Text(String),
    Flags(Vec<bool>),
    /// Esc at a question: the action it belongs to stops.
    Cancelled,
    Closed,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Answer(Answer),
    /// Ctrl-C.
    Interrupt,
    /// Yes to stopping the running action.
    Stop,
}

#[derive(Debug, Clone)]
struct Progress {
    text: String,
    current: Option<u64>,
    total: Option<u64>,
}

#[derive(Default)]
pub struct State {
    /// What is running, shown in the title bar.
    title: String,
    log: VecDeque<LogLine>,
    /// Screen lines between the bottom of the log and the bottom of the
    /// view. Zero follows new output.
    scroll: usize,
    heading: String,
    progress: Option<Progress>,
    summary: Vec<SummaryRow>,
    prompt: Option<Prompt>,
    /// The choice in the question `s` opens over a running action.
    stopping: Option<bool>,
    /// How the action ended, once it has: whether all of it worked.
    result: Option<bool>,
    /// The action ended because the user stopped it.
    stopped: bool,
    /// Size of the log area at the last draw, for paging and for keeping a
    /// scrolled view still.
    log_width: usize,
    log_height: usize,
}

/// Text made safe to draw: escape sequences and control characters would
/// otherwise reach the terminal. A carriage return keeps what follows it,
/// as a terminal would show.
pub(crate) fn clean(text: &str) -> String {
    let text = text.rsplit('\r').next().unwrap_or_default();
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => {
                // CSI sequences end at a letter. Other escapes are two characters.
                if chars.next_if_eq(&'[').is_some() {
                    while chars.next().is_some_and(|c| !c.is_ascii_alphabetic()) {}
                } else {
                    chars.next();
                }
            }
            '\t' => out.push_str("    "),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Breaks `text` into rows at most `width` columns wide, at a space where
/// the row has one.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut rows = Vec::new();
    let mut row = String::new();
    let mut row_width = 0;
    let mut last_space = None;

    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if row_width + w > width {
            match last_space {
                Some(at) if c != ' ' => {
                    let rest = row.split_off(at + 1);
                    rows.push(std::mem::replace(&mut row, rest).trim_end().to_owned());
                }
                _ => rows.push(std::mem::take(&mut row).trim_end().to_owned()),
            }
            row_width = row.chars().map(|c| c.width().unwrap_or(0)).sum();
            last_space = None;
            if c == ' ' && row.is_empty() {
                continue;
            }
        }
        if c == ' ' {
            last_space = Some(row.len());
        }
        row.push(c);
        row_width += w;
    }
    rows.push(row);
    rows
}

/// The mark in front of a line of the log and the role its text is drawn
/// in. What a plugin or a program printed is quieter than lsu's own lines.
fn level_look(level: Option<Level>) -> (&'static str, Role) {
    match level {
        Some(Level::Info | Level::Plain) => (" ", Role::Text),
        Some(Level::Success) => ("✓", Role::Success),
        Some(Level::Warn) => ("!", Role::Warn),
        Some(Level::Error) => ("✗", Role::Error),
        Some(Level::Heading) => (theme::CHEQUER, Role::Accent),
        None => (" ", Role::Muted),
    }
}

/// A heading without the `== ==` plugins draw around theirs.
fn heading_text(text: &str) -> String {
    text.trim().trim_matches('=').trim().to_owned()
}

pub(crate) fn centred(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}

/// The first row to show so that `cursor` is inside a window of `height`.
pub(crate) fn window_start(cursor: usize, len: usize, height: usize) -> usize {
    if len <= height {
        0
    } else {
        cursor
            .saturating_sub(height / 2)
            .min(len.saturating_sub(height))
    }
}

/// What a letter answers at a yes or no question. Case is ignored, and y and
/// n always count beside the letters of the language.
fn letter_answer(c: char) -> Option<bool> {
    let is = |letter: &str| {
        let first = letter.chars().next();
        first.is_some_and(|first| first.to_lowercase().eq(c.to_lowercase()))
    };
    if is("y") {
        Some(true)
    } else if is("n") {
        Some(false)
    } else if is(text::yes_letter()) {
        Some(true)
    } else if is(text::no_letter()) {
        Some(false)
    } else {
        None
    }
}

/// A key at a yes or no question: the answer, once it gives one.
fn confirm_key(choice: &mut bool, code: KeyCode) -> Option<bool> {
    if let KeyCode::Char(c) = code {
        if let Some(answer) = letter_answer(c) {
            return Some(answer);
        }
    }
    match code {
        KeyCode::Enter => Some(*choice),
        KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::Char('h' | 'l') => {
            *choice = !*choice;
            None
        }
        _ => None,
    }
}

impl State {
    /// An empty view for the action called `title`.
    pub fn titled(title: &str) -> Self {
        Self {
            title: title.to_owned(),
            ..Self::default()
        }
    }

    pub fn push(&mut self, level: Option<Level>, text: &str) {
        if level == Some(Level::Heading) {
            self.heading = clean(&heading_text(text));
            self.progress = None;
            self.push_line(None, String::new());
        }
        for line in text.split('\n') {
            self.push_line(level, clean(line));
        }
    }

    fn push_line(&mut self, level: Option<Level>, text: String) {
        // A view the user scrolled up stays on the lines it shows.
        if self.scroll > 0 {
            self.scroll += wrap(&text, self.log_width).len();
        }
        self.log.push_back(LogLine { level, text });
        if self.log.len() > LOG_LIMIT {
            self.log.pop_front();
        }
    }

    pub fn set_progress(&mut self, text: &str, current: Option<u64>, total: Option<u64>) {
        self.progress = Some(Progress {
            text: clean(text),
            current,
            total,
        });
    }

    pub fn set_summary(&mut self, rows: &[SummaryRow]) {
        self.summary = rows.to_vec();
        self.progress = None;
    }

    pub fn set_prompt(&mut self, prompt: Prompt) {
        self.prompt = Some(prompt);
    }

    /// Takes down a question nobody will answer any more.
    pub fn close_prompt(&mut self) {
        if self.asking() {
            self.prompt = None;
        }
    }

    /// Whether a question is open.
    pub fn asking(&self) -> bool {
        !matches!(self.prompt, None | Some(Prompt::Finished))
    }

    /// Ends the action: the status line says how it went, and the screen
    /// stays until a key closes it.
    pub fn finish(&mut self, worked: Option<bool>) {
        self.result = worked;
        self.stopping = None;
        self.prompt = Some(Prompt::Finished);
    }

    /// Ends an action the user stopped.
    pub fn finish_stopped(&mut self) {
        self.stopped = true;
        self.finish(None);
    }

    fn scroll_by(&mut self, lines: isize) {
        self.scroll = self.scroll.saturating_add_signed(lines);
    }

    fn page(&self) -> isize {
        self.log_height.saturating_sub(1).max(1) as isize
    }

    /// Keys that move the log, which work with or without a prompt open.
    fn scroll_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::PageUp => self.scroll_by(self.page()),
            KeyCode::PageDown => self.scroll_by(-self.page()),
            KeyCode::Home => self.scroll = usize::MAX,
            KeyCode::End => self.scroll = 0,
            _ => return false,
        }
        true
    }

    /// Applies one key press. Returns the answer when it settles the open
    /// prompt, which is then closed.
    pub fn key(&mut self, key: KeyEvent) -> Option<Outcome> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return Some(Outcome::Interrupt);
        }
        if self.scroll_key(key) {
            return None;
        }
        if let Some(yes) = &mut self.stopping {
            let answer = match key.code {
                KeyCode::Esc => Some(false),
                code => confirm_key(yes, code),
            };
            if answer.is_some() {
                self.stopping = None;
            }
            return (answer == Some(true)).then_some(Outcome::Stop);
        }

        let up = matches!(key.code, KeyCode::Up | KeyCode::Char('k'));
        let down = matches!(key.code, KeyCode::Down | KeyCode::Char('j'));
        let finished = matches!(self.prompt, Some(Prompt::Finished));
        let closes = matches!(
            key.code,
            KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q' | 'Q')
        );
        if finished && closes {
            self.prompt = None;
            return Some(Outcome::Answer(Answer::Closed));
        }
        // With nothing to answer, the arrows move the log.
        if self.prompt.is_none() || finished {
            // No prompt and not finished: an action is running.
            let plain = !key.modifiers.contains(KeyModifiers::CONTROL);
            if self.prompt.is_none() && plain && key.code == KeyCode::Char('s') {
                self.stopping = Some(false);
            } else if up {
                self.scroll_by(1);
            } else if down {
                self.scroll_by(-1);
            }
            return None;
        }
        if key.code == KeyCode::Esc {
            self.prompt = None;
            return Some(Outcome::Answer(Answer::Cancelled));
        }
        let prompt = self.prompt.as_mut()?;
        let answer = match prompt {
            Prompt::Confirm { yes: choice, .. } => confirm_key(choice, key.code).map(Answer::Bool),
            Prompt::Choose {
                options, cursor, ..
            } => match key.code {
                _ if up => {
                    *cursor = cursor.saturating_sub(1);
                    None
                }
                _ if down => {
                    *cursor = (*cursor + 1).min(options.len().saturating_sub(1));
                    None
                }
                KeyCode::Char(c @ '1'..='9') => {
                    let n = c as usize - '1' as usize;
                    if n < options.len() {
                        *cursor = n;
                    }
                    None
                }
                KeyCode::Enter => Some(Answer::Index(*cursor)),
                _ => None,
            },
            Prompt::Input { default, value, .. } => match key.code {
                KeyCode::Enter if value.is_empty() => Some(Answer::Text(default.clone())),
                KeyCode::Enter => Some(Answer::Text(value.trim().to_owned())),
                KeyCode::Backspace => {
                    value.pop();
                    None
                }
                KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    value.clear();
                    None
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    value.push(c);
                    None
                }
                _ => None,
            },
            Prompt::Select {
                items,
                selected,
                cursor,
                ..
            } => match key.code {
                _ if up => {
                    *cursor = cursor.saturating_sub(1);
                    None
                }
                _ if down => {
                    *cursor = (*cursor + 1).min(items.len().saturating_sub(1));
                    None
                }
                KeyCode::Char(' ') => {
                    if let Some(flag) = selected.get_mut(*cursor) {
                        *flag = !*flag;
                    }
                    None
                }
                KeyCode::Char('a' | 'A') => {
                    selected.fill(true);
                    None
                }
                KeyCode::Char('n' | 'N') => {
                    selected.fill(false);
                    None
                }
                KeyCode::Enter => Some(Answer::Flags(selected.clone())),
                _ => None,
            },
            Prompt::Finished => None,
        };

        if answer.is_some() {
            self.prompt = None;
        }
        answer.map(Outcome::Answer)
    }

    fn hints(&self) -> Vec<Hint> {
        if self.stopping.is_some() {
            return confirm_hints();
        }
        let letter = str::to_owned;
        match &self.prompt {
            None => vec![
                (key::page(), tr!("key hint" => "scroll")),
                // Go back to showing new lines of the log as they arrive.
                (key::end(), tr!("key hint" => "follow")),
                (letter("s"), tr!("key hint" => "stop")),
                (key::ctrl('c'), tr!("key hint" => "stop and quit")),
            ],
            Some(Prompt::Confirm { .. }) => confirm_hints(),
            Some(Prompt::Choose { .. }) => vec![
                (key::page(), tr!("key hint" => "scroll")),
                (key::up_down(), tr!("key hint" => "move")),
                (key::enter(), tr!("key hint" => "accept")),
                (key::esc(), tr!("key hint" => "cancel")),
            ],
            Some(Prompt::Input { .. }) => vec![
                (key::page(), tr!("key hint" => "scroll")),
                // Empty the text typed so far.
                (key::ctrl('u'), tr!("key hint" => "clear")),
                (key::enter(), tr!("key hint" => "accept")),
                (key::esc(), tr!("key hint" => "cancel")),
            ],
            Some(Prompt::Select { .. }) => vec![
                // Select every item of the list.
                (letter("a"), tr!("key hint" => "all")),
                // Select no item of the list.
                (letter("n"), tr!("key hint" => "none")),
                (key::up_down(), tr!("key hint" => "move")),
                (key::space(), tr!("key hint" => "toggle")),
                (key::enter(), tr!("key hint" => "accept")),
                (key::esc(), tr!("key hint" => "cancel")),
            ],
            Some(Prompt::Finished) => vec![
                (key::page(), tr!("key hint" => "scroll")),
                (key::up_down(), tr!("key hint" => "scroll")),
                (format!("{}/q", key::enter()), tr!("key hint" => "back")),
            ],
        }
    }

    /// Draws the log. Behind a dialog it is `dimmed`, so the dialog stands
    /// clear of the lines that show at its sides.
    fn draw_log(&mut self, frame: &mut Frame, area: Rect, dimmed: bool) {
        // Two columns at the left hold the mark of a line's level.
        let width = (area.width as usize).saturating_sub(2).max(1);
        let height = area.height as usize;
        self.log_width = width;
        self.log_height = height;

        // Only the rows in view are wrapped, working back from the newest.
        // Each row knows whether it starts its line, which carries the mark.
        let wanted = |scroll: usize| scroll.saturating_add(height);
        let mut rows: Vec<(Option<Level>, bool, String)> = Vec::new();
        for line in self.log.iter().rev() {
            if rows.len() >= wanted(self.scroll) {
                break;
            }
            if line.level == Some(Level::Heading) {
                rows.push((line.level, true, heading_text(&line.text)));
                continue;
            }
            for (i, row) in wrap(&line.text, width).into_iter().enumerate().rev() {
                rows.push((line.level, i == 0, row));
            }
        }
        // Scrolling stops at the oldest line.
        self.scroll = self.scroll.min(rows.len().saturating_sub(height));

        let lines: Vec<Line> = rows
            .iter()
            .skip(self.scroll)
            .take(height)
            .rev()
            .map(|(level, first, row)| {
                let (mark, role) = level_look(*level);
                let mark = if *first { mark } else { " " };
                if dimmed {
                    return Line::styled(format!("{mark} {row}"), theme::fg(Role::Border));
                }
                let mut spans = vec![Span::styled(format!("{mark} "), theme::bold(role))];
                if *level == Some(Level::Heading) {
                    spans.extend(theme::heading(row, width));
                } else {
                    spans.push(Span::styled(row.as_str(), theme::fg(role)));
                }
                Line::from(spans)
            })
            .collect();
        frame.render_widget(Paragraph::new(lines), area);
    }

    fn summary_name_width(&self) -> u16 {
        let widest = self.summary.iter().map(|row| theme::width(&row.name));
        widest.max().unwrap_or(0) as u16
    }

    /// Columns the text of a summary row gets in a panel `width` wide.
    fn summary_text_width(&self, width: u16) -> usize {
        // Borders, padding and the gap between the two columns.
        (width.saturating_sub(self.summary_name_width() + 6) as usize).max(1)
    }

    /// Rows the summary panel needs at `width`, borders included.
    fn summary_height(&self, width: u16) -> u16 {
        let text_width = self.summary_text_width(width);
        let rows: usize = self
            .summary
            .iter()
            .map(|row| wrap(&clean(&row.text), text_width).len())
            .sum();
        rows as u16 + 2
    }

    fn draw_summary(&self, frame: &mut Frame, area: Rect) {
        let name_width = self.summary_name_width();
        let text_width = self.summary_text_width(area.width);
        let rows = self.summary.iter().map(|row| {
            let text = wrap(&clean(&row.text), text_width);
            let height = text.len() as u16;
            let (_, role) = level_look(Some(row.level));
            Row::new([
                Cell::from(row.name.as_str()).style(theme::fg(Role::Muted)),
                Cell::from(text.join("\n")).style(theme::fg(role)),
            ])
            .height(height)
        });
        let table = Table::new(rows, [Constraint::Length(name_width), Constraint::Fill(1)])
            .column_spacing(2)
            .block(theme::panel(tr!("heading" => "Summary")));
        frame.render_widget(table, area);
    }

    /// The line above the footer: what is happening now.
    fn draw_status(&self, frame: &mut Frame, area: Rect) {
        let width = area.width as usize;
        let quiet = |mark: Span<'static>, text: &str| {
            Line::from(vec![
                mark,
                Span::styled(format!(" {text}"), theme::fg(Role::Muted)),
            ])
        };
        let line = match (&self.prompt, &self.progress) {
            (Some(Prompt::Finished), _) => match self.result {
                Some(true) => Line::from(vec![
                    Span::styled(theme::TICK, theme::bold(Role::Success)),
                    Span::styled(format!(" {}", tr!("Done.")), theme::fg(Role::Success)),
                ]),
                Some(false) => Line::from(vec![
                    Span::styled(theme::CROSS, theme::fg(Role::Error)),
                    Span::styled(
                        format!(" {}", tr!("Finished with errors.")),
                        theme::fg(Role::Error),
                    ),
                ]),
                None if self.stopped => quiet(theme::status(Status::Off), tr!("Stopped.")),
                None => quiet(theme::status(Status::Off), tr!("Finished.")),
            },
            (Some(_), _) => quiet(
                Span::styled("?", theme::bold(Role::Hot)),
                tr!("Waiting for input."),
            ),
            (None, None) => quiet(
                Span::styled(theme::spinner(), theme::fg(Role::Accent)),
                tr!("Working..."),
            ),
            (None, Some(progress)) => {
                let (count, ratio) = match (progress.current, progress.total) {
                    (Some(current), Some(total)) if total > 0 => (
                        format!("{current}/{total}"),
                        Some(current as f64 / total as f64),
                    ),
                    // How far a job is when the number of steps is not known.
                    (Some(current), _) => (tr!("status" => "step {current}", current), None),
                    _ => (String::new(), None),
                };
                let bar = if ratio.is_some() {
                    (width / 3).min(28)
                } else {
                    0
                };
                let taken = 2 + bar + theme::width(&count) + 4;
                let text = theme::ellipsis(&progress.text, width.saturating_sub(taken).max(1));
                let mut spans = vec![
                    Span::styled(theme::spinner(), theme::fg(Role::Accent)),
                    Span::styled(format!(" {text}"), theme::fg(Role::Text)),
                ];
                if let Some(ratio) = ratio {
                    spans.push(Span::raw("  "));
                    spans.extend(theme::progress_bar(bar, ratio));
                }
                if !count.is_empty() {
                    spans.push(Span::styled(format!("  {count}"), theme::fg(Role::Muted)));
                }
                Line::from(spans)
            }
        };
        frame.render_widget(Paragraph::new(line), area);
    }

    fn draw_prompt(&self, frame: &mut Frame, area: Rect, prompt: &Prompt) {
        // A dialog nearly as wide as the log covers it, so no ends of lines
        // show at its sides.
        let width = if area.width <= 80 { area.width } else { 72 };
        // Borders and one column of padding on each side.
        let inner = (width.saturating_sub(4) as usize).max(1);
        // A blank row above and below the body, while there are rows for it.
        let roomy = area.height >= 14;
        let max_body = area.height.saturating_sub(if roomy { 4 } else { 2 }) as usize;
        let mut lines: Vec<Line> = Vec::new();
        if roomy {
            lines.push(Line::default());
        }
        let mut cursor_at = None;
        let text = |lines: &mut Vec<Line>, s: &str, role: Role| {
            for row in wrap(&clean(s), inner) {
                lines.push(Line::styled(row, theme::fg(role)));
            }
        };
        let picked = |on: bool| {
            if on {
                theme::selected()
            } else {
                theme::fg(Role::Text)
            }
        };

        let title = match prompt {
            Prompt::Confirm {
                question,
                detail,
                yes,
            } => {
                text(&mut lines, question, Role::Text);
                if !detail.is_empty() {
                    text(&mut lines, detail, Role::Muted);
                }
                lines.push(Line::default());
                let mut buttons = theme::pill(tr!("button" => "Yes"), *yes);
                buttons.push(Span::raw("   "));
                buttons.extend(theme::pill(tr!("button" => "No"), !*yes));
                lines.push(Line::from(buttons));
                // The title of the dialog that asks a yes or no question.
                tr!("dialog title" => "Question")
            }
            Prompt::Choose {
                title,
                options,
                cursor,
                ..
            } => {
                text(&mut lines, title, Role::Text);
                lines.push(Line::default());
                let height = max_body.saturating_sub(lines.len()).max(1);
                let start = window_start(*cursor, options.len(), height);
                for (i, option) in options.iter().enumerate().skip(start).take(height) {
                    let number = format!("{}) ", i + 1);
                    let room = inner.saturating_sub(2 + number.len());
                    lines.push(Line::from(vec![
                        theme::cursor(i == *cursor),
                        Span::styled(number, theme::fg(Role::Muted)),
                        Span::styled(theme::ellipsis(&clean(option), room), picked(i == *cursor)),
                    ]));
                }
                // The title of the dialog that asks for one of several options.
                tr!("dialog title" => "Choose")
            }
            Prompt::Input {
                prompt,
                default,
                value,
            } => {
                text(&mut lines, prompt, Role::Text);
                if !default.is_empty() {
                    // The value used when the user types nothing.
                    let default = tr!("Default: {default}", default);
                    text(&mut lines, &default, Role::Muted);
                }
                lines.push(Line::default());
                // The end of a long value stays in view.
                let room = inner.saturating_sub(3);
                let shown: String = {
                    let chars: Vec<char> = value.chars().collect();
                    chars[chars.len().saturating_sub(room)..].iter().collect()
                };
                cursor_at = Some((2 + shown.chars().count() as u16, lines.len() as u16));
                lines.push(Line::from(vec![
                    Span::styled("> ", theme::bold(Role::Hot)),
                    Span::styled(shown, theme::fg(Role::Text)),
                ]));
                // The title of the dialog that asks for text to be typed.
                tr!("dialog title" => "Input")
            }
            Prompt::Select {
                title,
                items,
                selected,
                cursor,
                ..
            } => {
                text(&mut lines, title, Role::Text);
                lines.push(Line::default());
                let labels: Vec<String> = items.iter().map(|i| clean(&i.label)).collect();
                let label_width = labels.iter().map(|label| theme::width(label)).max();
                let label_width = label_width.unwrap_or(0);
                let description = items
                    .get(*cursor)
                    .map(|item| wrap(&clean(&item.description), inner))
                    .unwrap_or_default();
                let height = max_body
                    .saturating_sub(lines.len() + description.len() + 1)
                    .max(1);
                let start = window_start(*cursor, items.len(), height);
                for (i, item) in items.iter().enumerate().skip(start).take(height) {
                    let checked = selected.get(i) == Some(&true);
                    let label = text::pad(&labels[i], label_width);
                    let room = inner.saturating_sub(6 + label_width + 2);
                    lines.push(Line::from(vec![
                        theme::cursor(i == *cursor),
                        if checked {
                            Span::styled("[x] ", theme::bold(Role::Hot))
                        } else {
                            Span::styled("[ ] ", theme::fg(Role::Muted))
                        },
                        Span::styled(
                            theme::ellipsis(&label, inner.saturating_sub(6)),
                            picked(i == *cursor),
                        ),
                        Span::styled(
                            format!("  {}", theme::ellipsis(&clean(&item.status), room)),
                            theme::fg(Role::Muted),
                        ),
                    ]));
                }
                lines.push(Line::default());
                for row in description {
                    lines.push(Line::styled(row, theme::fg(Role::Muted)));
                }
                // The title of the dialog that asks for any number of items of a list.
                tr!("dialog title" => "Select")
            }
            Prompt::Finished => return,
        };
        if roomy {
            lines.push(Line::default());
        }

        let height = (lines.len() as u16 + 2).min(area.height);
        let popup = centred(area, width, height);
        frame.render_widget(Clear, popup);
        frame.render_widget(Paragraph::new(lines).block(theme::dialog(title)), popup);
        theme::tint_border(frame, popup);
        if let Some((x, y)) = cursor_at {
            if y + 1 < popup.height {
                frame.set_cursor_position((popup.x + 2 + x, popup.y + 1 + y));
            }
        }
    }

    pub fn draw(&mut self, frame: &mut Frame) {
        let area = frame.area();
        let summary_height = if self.summary.is_empty() {
            0
        } else {
            self.summary_height(area.width.saturating_sub(2))
                .min(area.height / 2)
        };
        // The gap under the header is the first thing a short screen loses.
        let gap = u16::from(area.height >= 12);
        let [header, _, log, summary, status, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(gap),
            Constraint::Min(1),
            Constraint::Length(summary_height),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(area);

        let crumbs: Vec<String> = [self.title.as_str(), self.heading.as_str()]
            .iter()
            .filter(|part| !part.is_empty())
            .map(|part| (*part).to_owned())
            .collect();
        let crumbs = if crumbs.is_empty() {
            vec![tr!("heading" => "Log").to_owned()]
        } else {
            crumbs
        };
        theme::header(frame, header, &crumbs, "");

        let margin = Margin::new(2.min(area.width / 8), 0);
        let log = log.inner(margin);
        let asking = self.asking() || self.stopping.is_some();
        self.draw_log(frame, log, asking);
        if summary_height > 0 {
            self.draw_summary(frame, summary.inner(margin));
        }
        self.draw_status(frame, status.inner(margin));

        let lead = (self.scroll > 0).then(|| {
            // Shown while the log is scrolled back and no longer follows new lines.
            let scrolled = tr!("status" => "scrolled");
            Span::styled(format!("{scrolled}  "), theme::bold(Role::Warn))
        });
        theme::footer(frame, footer, lead, &self.hints(), 2);

        if let Some(yes) = self.stopping {
            let prompt = Prompt::Confirm {
                question: tr!("Stop the running job?").to_owned(),
                detail: tr!("Changes already made will not be undone.").to_owned(),
                yes,
            };
            self.draw_prompt(frame, log, &prompt);
        } else if let Some(prompt) = &self.prompt {
            self.draw_prompt(frame, log, prompt);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn typed(state: &mut State, keys: &str) -> Option<Outcome> {
        keys.chars()
            .filter_map(|c| state.key(press(KeyCode::Char(c))))
            .last()
    }

    fn answer(state: &mut State, code: KeyCode) -> Option<Answer> {
        match state.key(press(code)) {
            Some(Outcome::Answer(answer)) => Some(answer),
            _ => None,
        }
    }

    /// The screen as rows of text, trailing spaces removed.
    fn screen(state: &mut State, width: u16, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| state.draw(frame)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect()
    }

    /// Rows without the margin at their left.
    fn text(rows: &[String]) -> Vec<&str> {
        rows.iter().map(|row| row.trim()).collect()
    }

    fn items(labels: &[&str]) -> Vec<SelectItem> {
        labels
            .iter()
            .map(|label| SelectItem {
                label: (*label).to_owned(),
                status: "installed".to_owned(),
                description: format!("About {label}"),
            })
            .collect()
    }

    #[test]
    fn wraps_at_spaces_and_inside_long_words() {
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(wrap("", 4), [""]);
        assert_eq!(wrap("ab  cd", 3), ["ab", "cd"]);
        // Wide characters take two columns each.
        assert_eq!(wrap("日本語", 4), ["日本", "語"]);
    }

    #[test]
    fn strips_what_would_reach_the_terminal() {
        assert_eq!(clean("\x1b[0;31mred\x1b[0m"), "red");
        assert_eq!(clean("10%\r50%\r100%"), "100%");
        assert_eq!(clean("a\tb\x07"), "a    b");
    }

    #[test]
    fn the_log_follows_new_lines_and_wraps_them() {
        let mut state = State::default();
        for i in 0..10 {
            state.push(Some(Level::Info), &format!("line {i}"));
        }
        state.push(None, "a long line that wraps");
        let rows = screen(&mut state, 20, 7);
        // Header, four log rows, status, footer.
        assert_eq!(
            text(&rows[1..5]),
            ["line 8", "line 9", "a long line", "that wraps"]
        );
    }

    #[test]
    fn each_level_has_its_mark_and_a_heading_its_rule() {
        let mut state = State::default();
        state.push(Some(Level::Success), "installed");
        state.push(Some(Level::Warn), "careful");
        state.push(Some(Level::Error), "broken");
        state.push(Some(Level::Heading), "== SimHub ==");
        state.push(None, "plugin output");
        let rows = screen(&mut state, 40, 12);
        for line in ["✓ installed", "! careful", "✗ broken", "  plugin output"] {
            assert!(rows.iter().any(|row| row.contains(line)), "{line}");
        }
        assert!(rows.iter().any(|row| row.contains("▚ SimHub ───")));
        assert!(!rows.iter().any(|row| row.contains("==")));

        // The mark is on the first row of a wrapped line only.
        let mut state = State::default();
        state.push(Some(Level::Warn), "a long line that wraps");
        let rows = screen(&mut state, 20, 7);
        assert_eq!(text(&rows[1..3]), ["! a long line", "that wraps"]);
    }

    #[test]
    fn a_scrolled_view_stays_put_and_stops_at_the_top() {
        let mut state = State::default();
        for i in 0..10 {
            state.push(Some(Level::Info), &format!("line {i}"));
        }
        screen(&mut state, 24, 7);

        state.key(press(KeyCode::PageUp));
        assert_eq!(
            text(&screen(&mut state, 24, 7)[1..5]),
            ["line 3", "line 4", "line 5", "line 6"]
        );

        state.push(None, "new");
        let rows = screen(&mut state, 24, 7);
        assert_eq!(text(&rows[1..5]), ["line 3", "line 4", "line 5", "line 6"]);
        assert!(rows[6].contains("scrolled"));

        state.key(press(KeyCode::Home));
        assert_eq!(screen(&mut state, 24, 7)[1].trim(), "line 0");
        state.key(press(KeyCode::PageUp));
        assert_eq!(screen(&mut state, 24, 7)[1].trim(), "line 0");

        state.key(press(KeyCode::End));
        let rows = screen(&mut state, 24, 7);
        assert_eq!(rows[4].trim(), "new");
        assert!(!rows[6].contains("scrolled"));
    }

    #[test]
    fn a_heading_names_the_section_and_clears_progress() {
        let mut state = State::default();
        state.set_progress("downloading", Some(1), Some(4));
        let rows = screen(&mut state, 60, 6);
        // A quarter of the 18 column bar is filled.
        let bar = format!(" {}{} ", "▚".repeat(5), "┄".repeat(13));
        assert!(rows[4].contains("downloading") && rows[4].contains(&bar));
        assert!(rows[4].ends_with("1/4"), "{rows:?}");

        state.push(Some(Level::Heading), "SimHub");
        let rows = screen(&mut state, 60, 6);
        assert!(rows[0].contains("lsu-tui ▚") && rows[0].ends_with("┄ SimHub"));
        assert!(!rows.iter().any(|row| row.contains("downloading")));
        assert!(rows[4].contains(tr!("Working...")));

        state.set_progress("unpacking", Some(2), None);
        let rows = screen(&mut state, 60, 6);
        assert!(rows[4].contains("unpacking") && rows[4].ends_with("step 2"));

        // A title and a heading make a trail in the header.
        let mut state = State::titled("Add simhub");
        state.push(Some(Level::Heading), "== SimHub ==");
        assert!(screen(&mut state, 60, 6)[0].ends_with("┄ Add simhub › SimHub"));
    }

    #[test]
    fn confirm_takes_letters_enter_and_esc() {
        let confirm = |default| Prompt::Confirm {
            question: "Restart wineserver?".to_owned(),
            detail: String::new(),
            yes: default,
        };
        let mut state = State::default();

        state.set_prompt(confirm(false));
        assert!(screen(&mut state, 60, 12)
            .iter()
            .any(|row| row.contains("Restart wineserver?")));
        assert_eq!(
            typed(&mut state, "y"),
            Some(Outcome::Answer(Answer::Bool(true)))
        );
        assert!(state.prompt.is_none());

        state.set_prompt(confirm(true));
        assert_eq!(
            typed(&mut state, "N"),
            Some(Outcome::Answer(Answer::Bool(false)))
        );

        state.set_prompt(confirm(false));
        assert_eq!(
            answer(&mut state, KeyCode::Enter),
            Some(Answer::Bool(false))
        );

        state.set_prompt(confirm(false));
        assert_eq!(answer(&mut state, KeyCode::Tab), None);
        assert_eq!(answer(&mut state, KeyCode::Enter), Some(Answer::Bool(true)));

        state.set_prompt(confirm(true));
        state.key(press(KeyCode::Left));
        assert_eq!(answer(&mut state, KeyCode::Esc), Some(Answer::Cancelled));
        assert!(state.prompt.is_none());
    }

    #[test]
    fn without_colour_the_focused_button_is_in_brackets() {
        theme::set_test_mode(theme::Mode::Plain);
        let mut state = State::default();
        state.push(Some(Level::Error), "broken");
        state.set_prompt(Prompt::Confirm {
            question: "Continue?".to_owned(),
            detail: String::new(),
            yes: false,
        });
        let mut terminal = Terminal::new(TestBackend::new(60, 16)).unwrap();
        terminal.draw(|frame| state.draw(frame)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        assert!(buffer.content().iter().all(|cell| {
            cell.fg == ratatui::style::Color::Reset && cell.bg == ratatui::style::Color::Reset
        }));
        let rows = screen(&mut state, 60, 16);
        assert!(rows.iter().any(|row| row.contains("  Yes     [ No ]")));
        assert!(rows.iter().any(|row| row.contains("╭ Question ─")));

        state.key(press(KeyCode::Tab));
        let rows = screen(&mut state, 60, 16);
        assert!(rows.iter().any(|row| row.contains("[ Yes ]     No  ")));
    }

    #[test]
    fn choose_moves_within_the_options() {
        let choose = || Prompt::Choose {
            title: "Wine channel".to_owned(),
            options: vec!["release".to_owned(), "prerelease".to_owned()],
            cursor: 1,
        };
        let mut state = State::default();

        state.set_prompt(choose());
        let rows = screen(&mut state, 60, 12);
        assert!(rows.iter().any(|row| row.contains("1) release")));
        assert!(rows.iter().any(|row| row.contains("2) prerelease")));
        assert_eq!(answer(&mut state, KeyCode::Enter), Some(Answer::Index(1)));

        state.set_prompt(choose());
        state.key(press(KeyCode::Up));
        state.key(press(KeyCode::Up));
        assert_eq!(answer(&mut state, KeyCode::Enter), Some(Answer::Index(0)));

        state.set_prompt(choose());
        typed(&mut state, "kj j9");
        assert_eq!(answer(&mut state, KeyCode::Enter), Some(Answer::Index(1)));

        state.set_prompt(choose());
        typed(&mut state, "1");
        assert_eq!(answer(&mut state, KeyCode::Esc), Some(Answer::Cancelled));
    }

    #[test]
    fn input_edits_a_value_and_falls_back_to_the_default() {
        let input = || Prompt::Input {
            prompt: "Install directory".to_owned(),
            default: "/home/u/lsu".to_owned(),
            value: String::new(),
        };
        let mut state = State::default();

        state.set_prompt(input());
        let rows = screen(&mut state, 60, 12);
        assert!(rows.iter().any(|row| row.contains("Default: /home/u/lsu")));
        assert_eq!(
            answer(&mut state, KeyCode::Enter),
            Some(Answer::Text("/home/u/lsu".to_owned()))
        );

        state.set_prompt(input());
        // j, k and y are text here, not movement or answers.
        typed(&mut state, "/opt/jkyx");
        state.key(press(KeyCode::Backspace));
        assert!(screen(&mut state, 60, 12)
            .iter()
            .any(|row| row.contains("> /opt/jky")));
        assert_eq!(
            answer(&mut state, KeyCode::Enter),
            Some(Answer::Text("/opt/jky".to_owned()))
        );

        state.set_prompt(input());
        typed(&mut state, "abc");
        state.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        typed(&mut state, "z");
        assert_eq!(answer(&mut state, KeyCode::Esc), Some(Answer::Cancelled));
    }

    #[test]
    fn select_toggles_and_esc_cancels() {
        let select = || Prompt::Select {
            title: "Programs".to_owned(),
            items: items(&["SimHub", "CrewChief", "Pit House"]),
            selected: vec![true, false, false],
            cursor: 0,
        };
        let mut state = State::default();

        state.set_prompt(select());
        let rows = screen(&mut state, 60, 14);
        assert!(rows
            .iter()
            .any(|row| row.contains("[x] SimHub     installed")));
        assert!(rows
            .iter()
            .any(|row| row.contains("[ ] CrewChief  installed")));
        assert!(rows.iter().any(|row| row.contains("About SimHub")));

        typed(&mut state, " j ");
        state.key(press(KeyCode::Down));
        state.key(press(KeyCode::Down));
        typed(&mut state, " ");
        assert_eq!(
            answer(&mut state, KeyCode::Enter),
            Some(Answer::Flags(vec![false, true, true]))
        );

        state.set_prompt(select());
        typed(&mut state, "a");
        assert_eq!(
            answer(&mut state, KeyCode::Enter),
            Some(Answer::Flags(vec![true, true, true]))
        );

        state.set_prompt(select());
        typed(&mut state, "n");
        assert_eq!(answer(&mut state, KeyCode::Esc), Some(Answer::Cancelled));
    }

    #[test]
    fn a_long_list_keeps_the_cursor_in_view() {
        let labels: Vec<String> = (0..30).map(|i| format!("plugin{i}")).collect();
        let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
        let mut state = State::default();
        state.set_prompt(Prompt::Select {
            title: "Programs".to_owned(),
            items: items(&labels),
            selected: vec![false; 30],
            cursor: 0,
        });
        for _ in 0..25 {
            state.key(press(KeyCode::Down));
        }
        let rows = screen(&mut state, 60, 14);
        assert!(rows.iter().any(|row| row.contains("plugin25")), "{rows:?}");
        assert!(rows.iter().any(|row| row.contains("About plugin25")));
    }

    #[test]
    fn the_log_scrolls_while_a_prompt_is_open() {
        let mut state = State::default();
        for i in 0..40 {
            state.push(None, &format!("line {i}"));
        }
        state.set_prompt(Prompt::Confirm {
            question: "Continue?".to_owned(),
            detail: String::new(),
            yes: true,
        });
        screen(&mut state, 60, 12);
        assert_eq!(state.key(press(KeyCode::PageUp)), None);
        assert!(state.scroll > 0 && state.prompt.is_some());
    }

    #[test]
    fn the_summary_is_a_table_under_the_log() {
        let mut state = State::default();
        state.set_summary(&[
            SummaryRow {
                name: "Wine (sangria)".to_owned(),
                text: "sangria-11.19".to_owned(),
                level: Level::Plain,
            },
            SummaryRow {
                name: "SimHub".to_owned(),
                text: "installed 9.13.15".to_owned(),
                level: Level::Success,
            },
        ]);
        let rows = screen(&mut state, 50, 12);
        assert!(rows.iter().any(|row| row.contains("╭ Summary ─")));
        assert!(rows
            .iter()
            .any(|row| row.contains("Wine (sangria)  sangria-11.19")));
        assert!(rows
            .iter()
            .any(|row| row.contains("SimHub          installed 9.13.15")));

        // Text too long for its column wraps inside it.
        state.set_summary(&[SummaryRow {
            name: "Example".to_owned(),
            text: "skipped: nothing to install here".to_owned(),
            level: Level::Warn,
        }]);
        let rows = screen(&mut state, 40, 12);
        assert!(rows
            .iter()
            .any(|row| row.contains("│ Example  skipped: nothing to")));
        assert!(rows
            .iter()
            .any(|row| row.contains("│          install here")));
    }

    #[test]
    fn esc_cancels_every_question_and_the_footer_says_so() {
        let prompts = [
            Prompt::Confirm {
                question: "Add it?".to_owned(),
                detail: String::new(),
                yes: true,
            },
            Prompt::Choose {
                title: "Wine channel".to_owned(),
                options: vec!["release".to_owned(), "prerelease".to_owned()],
                cursor: 1,
            },
            Prompt::Input {
                prompt: "Install directory".to_owned(),
                default: "/home/u/lsu".to_owned(),
                value: "typed".to_owned(),
            },
            Prompt::Select {
                title: "Programs".to_owned(),
                items: items(&["SimHub"]),
                selected: vec![true],
                cursor: 0,
            },
        ];
        let mut state = State::default();
        for prompt in prompts {
            state.set_prompt(prompt);
            let rows = screen(&mut state, 100, 14);
            assert!(rows[13].contains("esc cancel"), "{}", rows[13]);
            assert!(rows[13].contains("enter accept"), "{}", rows[13]);
            assert_eq!(
                state.key(press(KeyCode::Esc)),
                Some(Outcome::Answer(Answer::Cancelled))
            );
            assert!(state.prompt.is_none());
        }

        // With no question open there is nothing to cancel.
        assert_eq!(state.key(press(KeyCode::Esc)), None);
        state.set_prompt(Prompt::Finished);
        assert_eq!(answer(&mut state, KeyCode::Esc), Some(Answer::Closed));
    }

    #[test]
    fn s_asks_before_stopping_a_running_action() {
        let mut state = State::default();
        state.push(Some(Level::Info), "working");
        let rows = screen(&mut state, 80, 16);
        assert!(rows[15].contains("s stop"), "{}", rows[15]);
        assert!(rows[15].contains("ctrl+c stop and quit"), "{}", rows[15]);

        assert_eq!(typed(&mut state, "s"), None);
        let rows = screen(&mut state, 80, 16);
        let shown = text(&rows).join("\n");
        assert!(shown.contains("Stop the running job?"), "{shown}");
        assert!(
            shown.contains("Changes already made will not be undone."),
            "{shown}"
        );
        assert_eq!(state.stopping, Some(false));
        assert!(rows[15].contains("y yes") && rows[15].contains("esc cancel"));
        assert!(!rows[15].contains("s stop"));

        // Every way of saying no leaves the action running and its log as it was.
        for no in [KeyCode::Char('n'), KeyCode::Esc, KeyCode::Enter] {
            state.stopping = Some(false);
            assert_eq!(state.key(press(no)), None);
            assert_eq!(state.stopping, None);
        }
        assert!(state.prompt.is_none());
        assert_eq!(state.log.len(), 1);
        let shown = text(&screen(&mut state, 80, 16)).join("\n");
        assert!(!shown.contains("Stop the running job?"), "{shown}");

        assert_eq!(typed(&mut state, "sy"), Some(Outcome::Stop));
        assert_eq!(state.stopping, None);
        state.key(press(KeyCode::Char('s')));
        state.key(press(KeyCode::Left));
        assert_eq!(state.key(press(KeyCode::Enter)), Some(Outcome::Stop));
    }

    #[test]
    fn s_does_nothing_at_a_question_or_once_the_action_is_over() {
        let mut state = State::default();
        state.set_prompt(Prompt::Input {
            prompt: "Name".to_owned(),
            default: String::new(),
            value: String::new(),
        });
        assert!(!screen(&mut state, 80, 16)[15].contains("s stop"));
        assert_eq!(typed(&mut state, "s"), None);
        assert_eq!(state.stopping, None);
        assert_eq!(
            answer(&mut state, KeyCode::Enter),
            Some(Answer::Text("s".to_owned()))
        );

        state.set_prompt(Prompt::Confirm {
            question: "Go on?".to_owned(),
            detail: String::new(),
            yes: true,
        });
        assert_eq!(typed(&mut state, "s"), None);
        assert_eq!(state.stopping, None);
        assert!(state.asking());

        state.finish(Some(true));
        assert!(!screen(&mut state, 80, 16)[15].contains("s stop"));
        assert_eq!(typed(&mut state, "s"), None);
        assert_eq!(state.stopping, None);
    }

    #[test]
    fn an_action_that_ends_takes_the_stop_question_with_it() {
        let mut state = State::default();
        typed(&mut state, "s");
        state.finish(Some(true));
        let rows = screen(&mut state, 80, 16);
        assert!(!text(&rows).join("\n").contains("Stop the running job?"));
        assert!(rows[14].contains("✓ Done."));
        assert_eq!(answer(&mut state, KeyCode::Char('y')), None);
    }

    #[test]
    fn ctrl_c_interrupts_and_the_end_waits_for_a_key() {
        let mut state = State::default();
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(state.key(ctrl_c), Some(Outcome::Interrupt));

        state.set_prompt(Prompt::Finished);
        let rows = screen(&mut state, 60, 6);
        assert!(rows[4].contains("○ Finished."));
        assert!(rows[5].contains("enter/q back"));
        assert_eq!(answer(&mut state, KeyCode::Up), None);
        assert_eq!(answer(&mut state, KeyCode::Char('q')), Some(Answer::Closed));
    }

    #[test]
    fn a_tiny_screen_does_not_panic() {
        let mut state = State::default();
        state.push(Some(Level::Info), "text");
        state.set_progress("p", Some(1), Some(2));
        state.set_summary(&[SummaryRow {
            name: "a".to_owned(),
            text: "b".to_owned(),
            level: Level::Plain,
        }]);
        state.set_prompt(Prompt::Input {
            prompt: "p".to_owned(),
            default: "d".to_owned(),
            value: "v".to_owned(),
        });
        for (w, h) in [(1, 1), (2, 3), (5, 4), (80, 2)] {
            screen(&mut state, w, h);
        }
    }

    #[test]
    fn the_end_says_how_the_action_went() {
        let mut state = State::default();
        state.finish(Some(true));
        assert!(screen(&mut state, 60, 6)[4].contains("✓ Done."));
        state.finish(Some(false));
        assert!(screen(&mut state, 60, 6)[4].contains("✗ Finished with errors."));
        state.finish(None);
        assert!(screen(&mut state, 60, 6)[4].contains("○ Finished."));
        state.finish_stopped();
        assert!(screen(&mut state, 60, 6)[4].contains("○ Stopped."));
    }

    #[test]
    fn the_log_is_dimmed_behind_a_dialog_and_its_border_runs_the_ramp() {
        use ratatui::style::Color;

        theme::set_test_mode(theme::Mode::True);
        let mut state = State::default();
        state.push(Some(Level::Success), "installed");
        state.set_prompt(Prompt::Confirm {
            question: "Go on?".to_owned(),
            detail: String::new(),
            yes: true,
        });
        let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
        terminal.draw(|frame| state.draw(frame)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let at = |symbol: &str| {
            buffer
                .content()
                .iter()
                .find(|cell| cell.symbol() == symbol)
                .map(|cell| cell.fg)
                .unwrap()
        };
        // The success line has lost its cyan while the question is open.
        assert_eq!(at("✓"), theme::fg(Role::Border).fg.unwrap());
        assert_eq!(at("╭"), theme::fg(Role::Accent).fg.unwrap());
        assert_eq!(at("╯"), theme::fg(Role::Hot).fg.unwrap());
        assert!(matches!(at("╮"), Color::Rgb(..)));
        assert_ne!(at("╮"), at("╭"));
    }
}
