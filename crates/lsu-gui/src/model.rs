//! Turning what the core reports into what the window shows, as plain data
//! so it can be tested without a window.

use lsu_core::frontend::Level;
use lsu_core::plugins::Row;

/// How a plugin's state is coloured. The numbers are the ones app.slint uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Muted = 0,
    Good = 1,
    Attention = 2,
    Problem = 3,
}

/// The core gives a plugin's state as text only, so the colour is read off
/// the wording `Plugins::rows` uses.
pub fn tone(row: &Row) -> Tone {
    if !row.installed {
        Tone::Muted
    } else if row.state.contains("missing") {
        Tone::Problem
    } else if row.state.contains("available") {
        Tone::Attention
    } else if row.library || row.state.contains("nothing installed") {
        Tone::Muted
    } else {
        Tone::Good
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
        label: if row.library {
            format!("{} {}", row.id, row.label)
        } else {
            row.label.clone()
        },
        state: row.state.clone(),
        tone: tone(row),
    };

    let mut list = vec![heading("Programs")];
    list.extend(
        rows.iter()
            .enumerate()
            .filter(|(_, r)| !r.library)
            .map(line),
    );
    if rows.iter().any(|r| r.library) {
        list.push(heading("Libraries used by plugins"));
        list.extend(rows.iter().enumerate().filter(|(_, r)| r.library).map(line));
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

/// The log as runs of lines of one kind, each run one piece of text. Joined
/// by newlines the runs give the log back, so an empty line goes with the
/// run after it and no run ends in one.
pub fn blocks<'a>(lines: impl Iterator<Item = (i32, &'a str)>) -> Vec<(i32, String)> {
    let mut blocks: Vec<(i32, String)> = Vec::new();
    let mut empty = 0;
    for (kind, line) in lines {
        if line.is_empty() {
            empty += 1;
            continue;
        }
        match blocks.last_mut() {
            Some((last, text)) if *last == kind => {
                text.push_str(&"\n".repeat(empty + 1));
                text.push_str(line);
            }
            _ => blocks.push((kind, "\n".repeat(empty) + line)),
        }
        empty = 0;
    }
    if let Some((_, text)) = blocks.last_mut() {
        text.push_str(&"\n".repeat(empty));
    }
    blocks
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

    fn row(id: &str, state: &str, installed: bool, library: bool) -> Row {
        Row {
            id: id.to_owned(),
            label: if library { "v1" } else { "Name" }.to_owned(),
            state: state.to_owned(),
            name: id.to_owned(),
            base: id.to_owned(),
            installed,
            library,
            actions: Vec::new(),
        }
    }

    #[test]
    fn state_text_decides_the_colour() {
        let tone_of = |state, installed| tone(&row("x", state, installed, false));
        assert_eq!(tone_of("not installed", false), Tone::Muted);
        assert_eq!(tone_of("1.2, up to date (at v2)", true), Tone::Good);
        assert_eq!(tone_of("1.2 installed", true), Tone::Good);
        assert_eq!(
            tone_of("1.2 installed, 1.3 available", true),
            Tone::Attention
        );
        assert_eq!(tone_of("its fetched copy is missing", true), Tone::Problem);
        assert_eq!(tone_of("added, nothing installed", true), Tone::Muted);
        assert_eq!(tone(&row("lib", "for x", true, true)), Tone::Muted);
    }

    #[test]
    fn libraries_get_their_own_heading() {
        let rows = [
            row("simhub", "not installed", false, false),
            row("lsu-bash", "for pithouse", true, true),
            row("pithouse", "1.4, up to date", true, false),
        ];
        let list = shown(&rows);
        let labels: Vec<_> = list.iter().map(|s| (s.label.as_str(), s.row)).collect();
        assert_eq!(
            labels,
            [
                ("Programs", None),
                ("Name", Some(0)),
                ("Name", Some(2)),
                ("Libraries used by plugins", None),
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
    fn blocks_join_back_into_the_log() {
        let lines = [
            (1, "a"),
            (1, "b"),
            (5, ""),
            (5, "Head"),
            (6, "x"),
            (6, ""),
            (6, "y"),
        ];
        let blocks = blocks(lines.into_iter());
        assert_eq!(
            blocks,
            [
                (1, "a\nb".to_owned()),
                (5, "\nHead".to_owned()),
                (6, "x\n\ny".to_owned())
            ]
        );
        let joined: Vec<&str> = blocks.iter().map(|(_, text)| text.as_str()).collect();
        let log: Vec<&str> = lines.iter().map(|(_, line)| *line).collect();
        assert_eq!(joined.join("\n"), log.join("\n"));
    }
}
