//! The view of a running action: its log, progress, summary and prompts,
//! and how keys change it. Nothing here touches a
//! real terminal, so it is tested against ratatui's in-memory backend.

use std::collections::VecDeque;

use lsu_core::frontend::{Level, SelectItem, SummaryRow};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Clear, Gauge, Paragraph, Row, Table};
use ratatui::Frame;
use unicode_width::UnicodeWidthChar;

/// Older lines are dropped past this, so a long run cannot grow without end.
const LOG_LIMIT: usize = 10_000;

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
        default: bool,
        yes: bool,
    },
    Choose {
        title: String,
        options: Vec<String>,
        default: usize,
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
        initial: Vec<bool>,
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
    Closed,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Answer(Answer),
    /// Ctrl-C.
    Interrupt,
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

fn level_style(level: Option<Level>) -> Style {
    match level {
        Some(Level::Info) => Style::new().fg(Color::Cyan),
        Some(Level::Success) => Style::new().fg(Color::Green),
        Some(Level::Warn) => Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
        Some(Level::Error) => Style::new().fg(Color::Red),
        Some(Level::Heading) => Style::new().fg(Color::Magenta).add_modifier(Modifier::BOLD),
        Some(Level::Plain) | None => Style::new(),
    }
}

pub(crate) fn highlight() -> Style {
    Style::new().add_modifier(Modifier::REVERSED)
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
            // Plugins draw their headings as `== Name ==`.
            self.heading = clean(text.trim().trim_matches('=').trim());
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
            if up {
                self.scroll_by(1);
            } else if down {
                self.scroll_by(-1);
            }
            return None;
        }
        let prompt = self.prompt.as_mut()?;
        let answer = match prompt {
            Prompt::Confirm {
                default,
                yes: choice,
                ..
            } => match key.code {
                KeyCode::Char('y' | 'Y') => Some(Answer::Bool(true)),
                KeyCode::Char('n' | 'N') => Some(Answer::Bool(false)),
                KeyCode::Enter => Some(Answer::Bool(*choice)),
                KeyCode::Esc => Some(Answer::Bool(*default)),
                KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::Char('h' | 'l') => {
                    *choice = !*choice;
                    None
                }
                _ => None,
            },
            Prompt::Choose {
                options,
                default,
                cursor,
                ..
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
                KeyCode::Esc => Some(Answer::Index(*default)),
                _ => None,
            },
            Prompt::Input { default, value, .. } => match key.code {
                KeyCode::Enter if value.is_empty() => Some(Answer::Text(default.clone())),
                KeyCode::Enter => Some(Answer::Text(value.trim().to_owned())),
                KeyCode::Esc => Some(Answer::Text(default.clone())),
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
                initial,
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
                KeyCode::Esc => Some(Answer::Flags(initial.clone())),
                _ => None,
            },
            Prompt::Finished => None,
        };

        if answer.is_some() {
            self.prompt = None;
        }
        answer.map(Outcome::Answer)
    }

    fn hints(&self) -> &'static str {
        match &self.prompt {
            None => "PgUp/PgDn scroll  End follow  Ctrl-C stop and quit",
            Some(Prompt::Confirm { .. }) => {
                "y yes  n no  Enter accept  Esc default  PgUp/PgDn scroll"
            }
            Some(Prompt::Choose { .. }) => {
                "Up/Down move  Enter accept  Esc default  PgUp/PgDn scroll"
            }
            Some(Prompt::Input { .. }) => {
                "Enter accept  Esc default  Ctrl-U clear  PgUp/PgDn scroll"
            }
            Some(Prompt::Select { .. }) => {
                "Up/Down move  Space toggle  a all  n none  Enter accept  Esc keep"
            }
            Some(Prompt::Finished) => "Finished.  Enter or q back  PgUp/PgDn scroll",
        }
    }

    fn draw_log(&mut self, frame: &mut Frame, area: Rect) {
        let (width, height) = (area.width as usize, area.height as usize);
        self.log_width = width;
        self.log_height = height;

        // Only the rows in view are wrapped, working back from the newest.
        let wanted = |scroll: usize| scroll.saturating_add(height);
        let mut rows: Vec<(Option<Level>, String)> = Vec::new();
        for line in self.log.iter().rev() {
            if rows.len() >= wanted(self.scroll) {
                break;
            }
            for row in wrap(&line.text, width).into_iter().rev() {
                rows.push((line.level, row));
            }
        }
        // Scrolling stops at the oldest line.
        self.scroll = self.scroll.min(rows.len().saturating_sub(height));

        let lines: Vec<Line> = rows
            .iter()
            .skip(self.scroll)
            .take(height)
            .rev()
            .map(|(level, row)| Line::styled(row.as_str(), level_style(*level)))
            .collect();
        frame.render_widget(Paragraph::new(lines), area);
    }

    fn summary_name_width(&self) -> u16 {
        let widest = self.summary.iter().map(|row| row.name.chars().count());
        widest.max().unwrap_or(0) as u16
    }

    /// Rows the summary panel needs at `width`, borders included.
    fn summary_height(&self, width: u16) -> u16 {
        let text_width = (width.saturating_sub(self.summary_name_width() + 4) as usize).max(1);
        let rows: usize = self
            .summary
            .iter()
            .map(|row| wrap(&clean(&row.text), text_width).len())
            .sum();
        rows as u16 + 2
    }

    fn draw_summary(&self, frame: &mut Frame, area: Rect) {
        let name_width = self.summary_name_width();
        let text_width = (area.width.saturating_sub(name_width + 4) as usize).max(1);
        let rows = self.summary.iter().map(|row| {
            let text = wrap(&clean(&row.text), text_width);
            let height = text.len() as u16;
            Row::new([
                Cell::from(row.name.as_str()),
                Cell::from(text.join("\n")).style(level_style(Some(row.level))),
            ])
            .height(height)
        });
        let table = Table::new(rows, [Constraint::Length(name_width), Constraint::Fill(1)])
            .column_spacing(2)
            .block(Block::bordered().title("Summary"));
        frame.render_widget(table, area);
    }

    fn draw_progress(&self, frame: &mut Frame, area: Rect, progress: &Progress) {
        match (progress.current, progress.total) {
            (Some(current), Some(total)) if total > 0 => {
                let gauge = Gauge::default()
                    .ratio((current as f64 / total as f64).clamp(0.0, 1.0))
                    .label(format!("[{current}/{total}] {}", progress.text))
                    .gauge_style(Style::new().fg(Color::Cyan));
                frame.render_widget(gauge, area);
            }
            (current, _) => {
                let step = current.map(|c| format!("[{c}] ")).unwrap_or_default();
                let line = Line::styled(
                    format!("{step}{}", progress.text),
                    Style::new().fg(Color::Cyan),
                );
                frame.render_widget(Paragraph::new(line), area);
            }
        }
    }

    fn draw_prompt(&self, frame: &mut Frame, area: Rect, prompt: &Prompt) {
        let width = area.width.saturating_sub(4).clamp(1, 78);
        let inner = width.saturating_sub(2) as usize;
        let max_body = area.height.saturating_sub(2) as usize;
        let mut lines: Vec<Line> = Vec::new();
        let mut cursor_at = None;
        let text = |lines: &mut Vec<Line>, s: &str, style: Style| {
            for row in wrap(&clean(s), inner) {
                lines.push(Line::styled(row, style));
            }
        };

        let title = match prompt {
            Prompt::Confirm { question, yes, .. } => {
                text(&mut lines, question, Style::new());
                lines.push(Line::default());
                let pick = |on: bool| if on { highlight() } else { Style::new() };
                lines.push(Line::from(vec![
                    Span::styled(" Yes ", pick(*yes)),
                    Span::raw("  "),
                    Span::styled(" No ", pick(!*yes)),
                ]));
                "Question"
            }
            Prompt::Choose {
                title,
                options,
                cursor,
                ..
            } => {
                text(&mut lines, title, Style::new());
                lines.push(Line::default());
                let height = max_body.saturating_sub(lines.len()).max(1);
                let start = window_start(*cursor, options.len(), height);
                for (i, option) in options.iter().enumerate().skip(start).take(height) {
                    let style = if i == *cursor {
                        highlight()
                    } else {
                        Style::new()
                    };
                    let row = wrap(&clean(&format!("{}) {option}", i + 1)), inner);
                    lines.push(Line::styled(row[0].clone(), style));
                }
                "Choose"
            }
            Prompt::Input {
                prompt,
                default,
                value,
            } => {
                text(&mut lines, prompt, Style::new());
                if !default.is_empty() {
                    text(
                        &mut lines,
                        &format!("Default: {default}"),
                        Style::new().add_modifier(Modifier::DIM),
                    );
                }
                lines.push(Line::default());
                // The end of a long value stays in view.
                let room = inner.saturating_sub(3);
                let shown: String = {
                    let chars: Vec<char> = value.chars().collect();
                    chars[chars.len().saturating_sub(room)..].iter().collect()
                };
                cursor_at = Some((2 + shown.chars().count() as u16, lines.len() as u16));
                lines.push(Line::raw(format!("> {shown}")));
                "Input"
            }
            Prompt::Select {
                title,
                items,
                selected,
                cursor,
                ..
            } => {
                text(&mut lines, title, Style::new());
                lines.push(Line::default());
                let label_width = items.iter().map(|i| i.label.chars().count()).max();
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
                    let mark = if selected.get(i) == Some(&true) {
                        "x"
                    } else {
                        " "
                    };
                    let row = format!("[{mark}] {:<label_width$}  {}", item.label, item.status);
                    let style = if i == *cursor {
                        highlight()
                    } else {
                        Style::new()
                    };
                    lines.push(Line::styled(wrap(&clean(&row), inner)[0].clone(), style));
                }
                lines.push(Line::default());
                for row in description {
                    lines.push(Line::styled(row, Style::new().add_modifier(Modifier::DIM)));
                }
                "Select"
            }
            Prompt::Finished => return,
        };

        let height = (lines.len() as u16 + 2).min(area.height);
        let popup = centred(area, width, height);
        frame.render_widget(Clear, popup);
        frame.render_widget(
            Paragraph::new(lines).block(Block::bordered().title(title)),
            popup,
        );
        if let Some((x, y)) = cursor_at {
            if y + 1 < popup.height {
                frame.set_cursor_position((popup.x + 1 + x, popup.y + 1 + y));
            }
        }
    }

    pub fn draw(&mut self, frame: &mut Frame) {
        let area = frame.area();
        let summary_height = if self.summary.is_empty() {
            0
        } else {
            self.summary_height(area.width).min(area.height / 2)
        };
        let [title, log, summary, progress, hints] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(summary_height),
            Constraint::Length(u16::from(self.progress.is_some())),
            Constraint::Length(1),
        ])
        .areas(area);

        let bar = Style::new().add_modifier(Modifier::REVERSED);
        let heading = [self.title.as_str(), self.heading.as_str()]
            .iter()
            .filter(|part| !part.is_empty())
            .fold(" lsu-tui".to_owned(), |bar, part| format!("{bar}  {part}"));
        frame.render_widget(Paragraph::new(heading).style(bar), title);

        self.draw_log(frame, log);
        if summary_height > 0 {
            self.draw_summary(frame, summary);
        }
        if let Some(p) = &self.progress {
            self.draw_progress(frame, progress, p);
        }

        let scrolled = if self.scroll > 0 { "[scrolled]  " } else { "" };
        frame.render_widget(
            Paragraph::new(format!(" {scrolled}{}", self.hints())).style(bar),
            hints,
        );

        if let Some(prompt) = &self.prompt {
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
        let rows = screen(&mut state, 12, 6);
        // Title, four log rows, hints.
        assert_eq!(
            rows[1..5],
            ["line 8", "line 9", "a long line", "that wraps"]
        );
    }

    #[test]
    fn a_scrolled_view_stays_put_and_stops_at_the_top() {
        let mut state = State::default();
        for i in 0..10 {
            state.push(Some(Level::Info), &format!("line {i}"));
        }
        screen(&mut state, 20, 6);

        state.key(press(KeyCode::PageUp));
        assert_eq!(
            screen(&mut state, 20, 6)[1..5],
            ["line 3", "line 4", "line 5", "line 6"]
        );

        state.push(None, "new");
        let rows = screen(&mut state, 20, 6);
        assert_eq!(rows[1..5], ["line 3", "line 4", "line 5", "line 6"]);
        assert!(rows[5].contains("[scrolled]"));

        state.key(press(KeyCode::Home));
        assert_eq!(screen(&mut state, 20, 6)[1], "line 0");
        state.key(press(KeyCode::PageUp));
        assert_eq!(screen(&mut state, 20, 6)[1], "line 0");

        state.key(press(KeyCode::End));
        assert_eq!(screen(&mut state, 20, 6)[4], "new");
    }

    #[test]
    fn a_heading_names_the_section_and_clears_progress() {
        let mut state = State::default();
        state.set_progress("downloading", Some(1), Some(4));
        let rows = screen(&mut state, 40, 6);
        assert!(rows[4].contains("[1/4] downloading"), "{rows:?}");

        state.push(Some(Level::Heading), "SimHub");
        let rows = screen(&mut state, 40, 6);
        assert_eq!(rows[0], " lsu-tui  SimHub");
        assert!(!rows.iter().any(|row| row.contains("downloading")));

        state.set_progress("step", Some(2), None);
        assert!(screen(&mut state, 40, 6)[4].contains("[2] step"));
    }

    #[test]
    fn confirm_takes_letters_enter_and_esc() {
        let confirm = |default| Prompt::Confirm {
            question: "Restart wineserver?".to_owned(),
            default,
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
        assert_eq!(answer(&mut state, KeyCode::Esc), Some(Answer::Bool(true)));
    }

    #[test]
    fn choose_moves_within_the_options() {
        let choose = || Prompt::Choose {
            title: "Wine channel".to_owned(),
            options: vec!["release".to_owned(), "prerelease".to_owned()],
            default: 1,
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
        assert_eq!(answer(&mut state, KeyCode::Esc), Some(Answer::Index(1)));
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
        assert_eq!(
            answer(&mut state, KeyCode::Esc),
            Some(Answer::Text("/home/u/lsu".to_owned()))
        );
    }

    #[test]
    fn select_toggles_and_esc_keeps_what_was_given() {
        let select = || Prompt::Select {
            title: "Programs".to_owned(),
            items: items(&["SimHub", "CrewChief", "Pit House"]),
            initial: vec![true, false, false],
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
        assert_eq!(
            answer(&mut state, KeyCode::Esc),
            Some(Answer::Flags(vec![true, false, false]))
        );
    }

    #[test]
    fn a_long_list_keeps_the_cursor_in_view() {
        let labels: Vec<String> = (0..30).map(|i| format!("plugin{i}")).collect();
        let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
        let mut state = State::default();
        state.set_prompt(Prompt::Select {
            title: "Programs".to_owned(),
            items: items(&labels),
            initial: vec![false; 30],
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
            default: true,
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
        assert!(rows.iter().any(|row| row.contains("Summary")));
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
        let rows = screen(&mut state, 30, 12);
        assert!(rows
            .iter()
            .any(|row| row.contains("│Example  skipped: nothing to")));
        assert!(rows
            .iter()
            .any(|row| row.contains("│         install here")));
    }

    #[test]
    fn ctrl_c_interrupts_and_the_end_waits_for_a_key() {
        let mut state = State::default();
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(state.key(ctrl_c), Some(Outcome::Interrupt));

        state.set_prompt(Prompt::Finished);
        assert!(screen(&mut state, 60, 6)[5].contains("Finished."));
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
}
