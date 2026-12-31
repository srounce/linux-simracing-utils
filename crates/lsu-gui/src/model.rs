//! Turning what the core reports into what the window shows, as plain data
//! so it can be tested without a window.

use lsu_core::frontend::Level;
use lsu_core::plugins::{Row, Status};
use lsu_core::tr;

/// How a plugin's state is coloured. The numbers are the ones app.slint uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Muted = 0,
    Good = 1,
    Attention = 2,
    Problem = 3,
}

pub fn tone(status: &Status) -> Tone {
    match status {
        Status::NotInstalled
        | Status::NothingInstalled
        | Status::LibraryInUse { .. }
        | Status::LibraryUnused { .. } => Tone::Muted,
        Status::FilesMissing => Tone::Problem,
        Status::UpdateAvailable { .. } => Tone::Attention,
        Status::Installed { .. } | Status::UpToDate { .. } => Tone::Good,
    }
}

/// One line of the plugin list as shown: a plugin, or a heading over a group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    /// Index into the rows the core gave, or `None` for a heading.
    pub row: Option<usize>,
    pub label: String,
    pub state: String,
    pub tone: Tone,
}

/// Programs first, then the libraries under their own heading.
pub fn shown(rows: &[Row]) -> Vec<Shown> {
    let heading = |label: &str| Shown {
        row: None,
        label: label.to_owned(),
        state: String::new(),
        tone: Tone::Muted,
    };
    let line = |(index, row): (usize, &Row)| Shown {
        row: Some(index),
        label: if row.library() {
            format!("{} {}", row.id, row.label)
        } else {
            row.label.clone()
        },
        state: row.state(),
        tone: tone(&row.status),
    };

    let mut list = vec![heading(tr!("heading" => "Programs"))];
    list.extend(
        rows.iter()
            .enumerate()
            .filter(|(_, r)| !r.library())
            .map(line),
    );
    if rows.iter().any(|r| r.library()) {
        // The plugins that other plugins use and that start no program.
        list.push(heading(tr!("heading" => "Libraries")));
        list.extend(
            rows.iter()
                .enumerate()
                .filter(|(_, r)| r.library())
                .map(line),
        );
    }
    list
}

/// Where the plugin that was selected is in a list that was read again.
pub fn reselect(list: &[Shown], rows: &[Row], name: Option<&str>) -> i32 {
    let Some(name) = name else {
        return -1;
    };
    list.iter()
        .position(|s| s.row.is_some_and(|i| rows[i].name == name))
        .map_or(-1, |at| at as i32)
}

/// The colour of a log line, as the number app.slint uses. A line with no
/// level is one a plugin printed.
pub fn line_kind(level: Option<Level>) -> i32 {
    match level {
        Some(Level::Plain) => 0,
        Some(Level::Info) => 1,
        Some(Level::Success) => 2,
        Some(Level::Warn) => 3,
        Some(Level::Error) => 4,
        Some(Level::Heading) => 5,
        None => 6,
    }
}

/// One log line as a line of the markdown that Slint's styled text reads,
/// in the colour of its kind and with nothing in it read as markup.
pub fn markup(kind: i32, line: &str) -> String {
    let text = line.trim_start_matches([' ', '\t']);
    let mut out = String::with_capacity(line.len() + 40);
    // Markdown drops spaces that start a line, and an empty line.
    for space in line[..line.len() - text.len()].chars() {
        out.push_str(if space == '\t' { "&#9;" } else { "&#32;" });
    }
    if text.is_empty() {
        return if out.is_empty() { "&#32;".into() } else { out };
    }
    let (open, close) = match kind {
        1 => ("<font color=\"#7cc4ff\">", "</font>"),
        2 => ("<font color=\"#6ccb5f\">", "</font>"),
        3 => ("<font color=\"#f2c94c\">", "</font>"),
        4 => ("<font color=\"#ff8a8a\">", "</font>"),
        5 => ("**", "**"),
        6 => ("<font color=\"#9a9a9a\">", "</font>"),
        _ => ("", ""),
    };
    out.push_str(open);
    for c in text.trim_end().chars() {
        match c {
            // Slint's own mark for a value to fill in.
            '\u{e541}' => {}
            c if c.is_ascii_punctuation() => out.extend(['\\', c]),
            c => out.push(c),
        }
    }
    out.push_str(close);
    out
}

/// Progress as a fraction, when the step says how far along it is.
pub fn fraction(current: Option<u64>, total: Option<u64>) -> Option<f32> {
    match (current, total) {
        (Some(current), Some(total)) if total > 0 => {
            Some((current as f32 / total as f32).clamp(0.0, 1.0))
        }
        _ => None,
    }
}

/// Text made safe to show: escape sequences and control characters go, and
/// after a carriage return only what follows it is kept.
pub fn clean(text: &str) -> String {
    let text = text.rsplit('\r').next().unwrap_or(text);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => {
                // A CSI sequence ends at its first letter.
                if chars.peek() == Some(&'[') {
                    chars.next();
                    for c in chars.by_ref() {
                        if c.is_ascii_alphabetic() {
                            break;
                        }
                    }
                }
            }
            '\t' => out.push_str("    "),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library(plugins: &[&str]) -> Status {
        Status::LibraryInUse {
            plugins: plugins.iter().map(|p| (*p).to_owned()).collect(),
            by_user: false,
            origin: "example.org/lib".to_owned(),
        }
    }

    fn row(id: &str, status: Status) -> Row {
        let library = matches!(status, Status::LibraryInUse { .. });
        Row {
            id: id.to_owned(),
            label: if library { "v1" } else { "Name" }.to_owned(),
            status,
            tags: Vec::new(),
            name: id.to_owned(),
            base: id.to_owned(),
            actions: Vec::new(),
        }
    }

    #[test]
    fn the_status_decides_the_colour() {
        let cases = [
            (Status::of(None, None), "not installed", Tone::Muted),
            (Status::of(Some("1.2"), None), "1.2 installed", Tone::Good),
            (
                Status::of(Some("1.2"), Some("1.2")),
                "1.2, up to date",
                Tone::Good,
            ),
            (
                Status::of(Some("1.2"), Some("1.3")),
                "1.2 installed, 1.3 available",
                Tone::Attention,
            ),
            (Status::FilesMissing, "plugin files missing", Tone::Problem),
            (
                Status::NothingInstalled,
                "added, nothing installed",
                Tone::Muted,
            ),
            (library(&["x"]), "for x (from example.org/lib)", Tone::Muted),
            (
                Status::LibraryUnused {
                    origin: "example.org/lib".to_owned(),
                },
                "unused (from example.org/lib)",
                Tone::Muted,
            ),
        ];
        for (status, text, expected) in cases {
            assert_eq!(status.text(), text);
            assert_eq!(tone(&status), expected, "{text}");
        }
    }

    #[test]
    fn libraries_get_their_own_heading() {
        let rows = [
            row("simhub", Status::NotInstalled),
            row("lsu-bash", library(&["pithouse"])),
            row("pithouse", Status::of(Some("1.4"), Some("1.4"))),
        ];
        let list = shown(&rows);
        let labels: Vec<_> = list.iter().map(|s| (s.label.as_str(), s.row)).collect();
        assert_eq!(
            labels,
            [
                ("Programs", None),
                ("Name", Some(0)),
                ("Name", Some(2)),
                ("Libraries", None),
                ("lsu-bash v1", Some(1)),
            ]
        );
        assert_eq!(shown(&rows[..1]).len(), 2);

        assert_eq!(reselect(&list, &rows, Some("pithouse")), 2);
        assert_eq!(reselect(&list, &rows, Some("gone")), -1);
        assert_eq!(reselect(&list, &rows, None), -1);
    }

    #[test]
    fn progress_needs_a_total() {
        assert_eq!(fraction(Some(1), Some(4)), Some(0.25));
        assert_eq!(fraction(Some(9), Some(4)), Some(1.0));
        assert_eq!(fraction(Some(1), None), None);
        assert_eq!(fraction(None, Some(4)), None);
        assert_eq!(fraction(Some(0), Some(0)), None);
    }

    #[test]
    fn log_text_loses_what_a_terminal_would_act_on() {
        assert_eq!(clean("\u{1b}[0;32mdone\u{1b}[0m"), "done");
        assert_eq!(clean("10%\r50%\r100%"), "100%");
        assert_eq!(clean("a\tb\u{7}"), "a    b");
        assert_eq!(line_kind(None), 6);
        assert_eq!(line_kind(Some(Level::Error)), 4);
    }

    #[test]
    fn markup_keeps_a_line_as_it_is() {
        assert_eq!(markup(0, ""), "&#32;");
        assert_eq!(markup(0, "  a  b"), "&#32;&#32;a  b");
        assert_eq!(markup(5, "Head"), "**Head**");
        assert_eq!(
            markup(4, "1. *x* <y>"),
            "<font color=\"#ff8a8a\">1\\. \\*x\\* \\<y\\></font>"
        );
        let lines = [
            "- [a](b) `c` # d & e_f",
            "",
            "\tg {0}",
            "> h ~~i~~ \\ 2) ===",
        ];
        let md: Vec<String> = lines.iter().map(|line| markup(1, line)).collect();
        let styled = slint::StyledText::from_markdown(&md.join("\n")).unwrap();
        let shown = format!("{styled:?}");
        for line in lines.iter().filter(|line| !line.is_empty()) {
            assert!(
                shown.contains(&format!("text: {line:?}")),
                "{line} in {shown}"
            );
        }
    }
}
