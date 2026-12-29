//! The look of every screen: one palette, and the styles and small pieces
//! built from it. Changing a colour or a symbol here changes it everywhere.

use std::sync::OnceLock;
use std::time::Instant;

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Padding, Paragraph};
use ratatui::Frame;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// How much colour the terminal is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// 24-bit colour, the palette as designed.
    True,
    /// The nearest entries of the 256 colour palette.
    Indexed,
    /// The terminal's own 16 colours.
    Basic,
    /// No colour, only bold and dim.
    Plain,
}

/// What a colour is for. Screens name roles, never colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Primary accent: borders of dialogs, focused buttons.
    Accent,
    /// Highlight: the cursor bar, section markers, the spinner.
    Pink,
    Success,
    Warn,
    Error,
    Text,
    /// Keys in the help footer.
    Soft,
    /// Secondary text.
    Muted,
    /// What the keys in the help footer do.
    Faint,
    /// Rules and quiet borders.
    Border,
    /// The slashes of the header.
    Slash,
}

type Rgb = (u8, u8, u8);

const ACCENT: Rgb = (0x6B, 0x50, 0xFF);
const PINK: Rgb = (0xFF, 0x60, 0xFF);
const ON_ACCENT: Rgb = (0xFF, 0xFA, 0xF1);

pub const BAR: &str = "▌";
pub const DOT: &str = "●";
pub const RING: &str = "○";
pub const CRUMB: &str = " › ";
/// The space left free at the left and right edge of every screen.
pub const MARGIN: &str = "  ";
const SLASH: &str = "╱";
const RULE: &str = "─";
const SEPARATOR: &str = " • ";
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

static MODE: OnceLock<Mode> = OnceLock::new();

#[cfg(test)]
thread_local! {
    static TEST_MODE: std::cell::Cell<Option<Mode>> = const { std::cell::Cell::new(None) };
}

/// NO_COLOR wins, then COLORTERM says whether 24-bit colour works, then TERM.
pub fn detect(env: impl Fn(&str) -> Option<String>) -> Mode {
    if env("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return Mode::Plain;
    }
    let colorterm = env("COLORTERM").unwrap_or_default();
    if colorterm.contains("truecolor") || colorterm.contains("24bit") {
        return Mode::True;
    }
    let term = env("TERM").unwrap_or_default();
    if term.contains("256color") {
        Mode::Indexed
    } else if term.is_empty() || term == "dumb" {
        Mode::Plain
    } else {
        Mode::Basic
    }
}

/// Settles the colour mode for this run from the environment.
pub fn init() {
    let _ = MODE.set(detect(|key| std::env::var(key).ok()));
}

pub fn mode() -> Mode {
    #[cfg(test)]
    if let Some(mode) = TEST_MODE.with(std::cell::Cell::get) {
        return mode;
    }
    MODE.get().copied().unwrap_or(Mode::True)
}

/// Draws the rest of a test in `mode`.
#[cfg(test)]
pub fn set_test_mode(mode: Mode) {
    TEST_MODE.with(|cell| cell.set(Some(mode)));
}

fn palette(role: Role) -> (Rgb, u8, Color) {
    match role {
        Role::Accent => (ACCENT, 99, Color::Magenta),
        Role::Pink => (PINK, 207, Color::LightMagenta),
        Role::Success => ((0x00, 0xFF, 0xB2), 49, Color::Green),
        Role::Warn => ((0xE8, 0xFE, 0x96), 228, Color::Yellow),
        Role::Error => ((0xFF, 0x6B, 0x8B), 204, Color::Red),
        Role::Text => ((0xDF, 0xDB, 0xDD), 253, Color::Reset),
        Role::Soft => ((0xBF, 0xBC, 0xC8), 250, Color::Gray),
        Role::Muted => ((0x85, 0x83, 0x92), 245, Color::DarkGray),
        Role::Faint => ((0x60, 0x5F, 0x6B), 241, Color::DarkGray),
        Role::Border => ((0x3A, 0x39, 0x43), 238, Color::DarkGray),
        Role::Slash => ((0x4D, 0x3D, 0xBD), 61, Color::Magenta),
    }
}

fn colour(role: Role) -> Option<Color> {
    let (rgb, indexed, basic) = palette(role);
    match mode() {
        Mode::True => Some(Color::Rgb(rgb.0, rgb.1, rgb.2)),
        Mode::Indexed => Some(Color::Indexed(indexed)),
        Mode::Basic => Some(basic),
        Mode::Plain => None,
    }
}

/// Text in the colour of `role`. Without colour, secondary roles are dim.
pub fn fg(role: Role) -> Style {
    match colour(role) {
        Some(colour) => Style::new().fg(colour),
        None if matches!(role, Role::Muted | Role::Faint | Role::Border | Role::Slash) => {
            Style::new().add_modifier(Modifier::DIM)
        }
        None => Style::new(),
    }
}

pub fn bold(role: Role) -> Style {
    fg(role).add_modifier(Modifier::BOLD)
}

/// The row the cursor is on.
pub fn selected() -> Style {
    bold(Role::Text)
}

/// The two columns at the left of a list row: a bar on the cursor's row.
pub fn cursor(on: bool) -> Span<'static> {
    if on {
        Span::styled(format!("{BAR} "), fg(Role::Pink))
    } else {
        Span::raw("  ")
    }
}

/// A button. The focused one is filled with the accent colour, and without
/// colour it is the one in brackets.
pub fn pill(label: &str, focused: bool) -> Span<'static> {
    let background = |role: Role| colour(role).map(|c| Style::new().bg(c));
    match (focused, background(Role::Accent), background(Role::Border)) {
        (true, Some(style), _) => {
            let on = match mode() {
                Mode::True => Color::Rgb(ON_ACCENT.0, ON_ACCENT.1, ON_ACCENT.2),
                _ => Color::White,
            };
            Span::styled(
                format!("  {label}  "),
                style.fg(on).add_modifier(Modifier::BOLD),
            )
        }
        (false, _, Some(style)) => Span::styled(
            format!("  {label}  "),
            style.patch(match mode() {
                Mode::Basic => Style::new().fg(Color::White),
                _ => fg(Role::Text),
            }),
        ),
        (true, None, _) => Span::styled(
            format!("[ {label} ]"),
            Style::new().add_modifier(Modifier::BOLD),
        ),
        (false, _, None) => Span::raw(format!("  {label}  ")),
    }
}

fn mix(from: Rgb, to: Rgb, at: f64) -> Color {
    let part = |a: u8, b: u8| (f64::from(a) + (f64::from(b) - f64::from(a)) * at).round() as u8;
    Color::Rgb(part(from.0, to.0), part(from.1, to.1), part(from.2, to.2))
}

/// `text` running from the accent to the highlight colour, where the
/// terminal can show the steps between them.
pub fn gradient(text: &str, modifier: Modifier) -> Vec<Span<'static>> {
    if mode() != Mode::True {
        return vec![Span::styled(
            text.to_owned(),
            fg(Role::Accent).add_modifier(modifier),
        )];
    }
    let last = text.chars().count().saturating_sub(1).max(1) as f64;
    text.chars()
        .enumerate()
        .map(|(i, c)| {
            Span::styled(
                c.to_string(),
                Style::new()
                    .fg(mix(ACCENT, PINK, i as f64 / last))
                    .add_modifier(modifier),
            )
        })
        .collect()
}

pub fn width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

/// `text` in at most `width` columns, ending in an ellipsis when it is cut.
pub fn ellipsis(text: &str, width: usize) -> String {
    if self::width(text) <= width {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if used + w + 1 > width {
            break;
        }
        out.push(c);
        used += w;
    }
    if width > 0 {
        out = out.trim_end().to_owned();
        out.push('…');
    }
    out
}

/// `path` with the home directory written as `~`.
pub fn short_path(path: &str) -> String {
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && home != "/" => match path.strip_prefix(&home) {
            Some("") => "~".to_owned(),
            Some(rest) if rest.starts_with('/') => format!("~{rest}"),
            _ => path.to_owned(),
        },
        _ => path.to_owned(),
    }
}

/// `path` on at most two rows of `width` columns, broken after a slash. One
/// too long for that keeps its end, which says more than its start.
pub fn path_rows(path: &str, width: usize) -> Vec<String> {
    if self::width(path) <= width {
        return vec![path.to_owned()];
    }
    let tail = |text: &str| {
        let mut kept: Vec<char> = Vec::new();
        let mut used = 1;
        for c in text.chars().rev() {
            let w = c.width().unwrap_or(0);
            if used + w > width {
                break;
            }
            kept.push(c);
            used += w;
        }
        format!("…{}", kept.into_iter().rev().collect::<String>())
    };
    let split = path
        .char_indices()
        .filter(|(i, c)| *c == '/' && self::width(&path[..=*i]) <= width)
        .map(|(i, _)| i + 1)
        .next_back();
    match split {
        Some(at) if at > 1 => {
            let rest = &path[at..];
            let rest = if self::width(rest) <= width {
                rest.to_owned()
            } else {
                tail(rest)
            };
            vec![path[..at].to_owned(), rest]
        }
        _ => vec![tail(path)],
    }
}

/// A section title followed by a thin rule to the edge.
pub fn section(title: &str, width: usize) -> Line<'static> {
    let title = ellipsis(title, width);
    let rule = width.saturating_sub(self::width(&title) + 1);
    Line::from(vec![
        Span::styled(title, fg(Role::Muted)),
        Span::raw(" "),
        Span::styled(RULE.repeat(rule), fg(Role::Border)),
    ])
}

/// The frame of the spinner to show now.
pub fn spinner() -> &'static str {
    static START: OnceLock<Instant> = OnceLock::new();
    let elapsed = START.get_or_init(Instant::now).elapsed().as_millis();
    SPINNER[(elapsed / 80) as usize % SPINNER.len()]
}

/// A bar `width` columns wide, filled to `ratio`.
pub fn progress_bar(width: usize, ratio: f64) -> Vec<Span<'static>> {
    let filled = ((width as f64) * ratio.clamp(0.0, 1.0)).round() as usize;
    let mut spans = gradient(&"━".repeat(filled), Modifier::empty());
    spans.push(Span::styled(
        RULE.repeat(width - filled.min(width)),
        fg(Role::Border),
    ));
    spans
}

/// A status dot for a list row.
pub fn dot(role: Role, filled: bool) -> Span<'static> {
    Span::styled(if filled { DOT } else { RING }, fg(role))
}

/// The top line: the program's name, a run of slashes, and where the user
/// is, the last crumb being the current place.
pub fn header(frame: &mut Frame, area: Rect, crumbs: &[String], note: &str) {
    let width = area.width as usize;
    let name = "lsu-tui";
    let mut spans = vec![Span::raw(MARGIN)];
    spans.extend(gradient(name, Modifier::BOLD));
    spans.push(Span::raw(" "));

    let mut right: Vec<Span> = Vec::new();
    let room = width.saturating_sub(self::width(name) + 8);
    let trail = crumbs.join(CRUMB);
    let trail = ellipsis(&trail, room);
    if let Some((before, last)) = trail.rsplit_once(CRUMB) {
        right.push(Span::styled(format!("{before}{CRUMB}"), fg(Role::Muted)));
        right.push(Span::styled(last.to_owned(), bold(Role::Text)));
    } else {
        right.push(Span::styled(trail.clone(), bold(Role::Text)));
    }
    let left = room.saturating_sub(self::width(&trail));
    if !note.is_empty() && left > 12 {
        let note = ellipsis(note, left - 6);
        right.push(Span::styled(format!("  {note}"), fg(Role::Muted)));
    }

    let right_width: usize = right.iter().map(|span| self::width(&span.content)).sum();
    // The margins at both edges, and a space each side of the slashes.
    let slashes = width.saturating_sub(self::width(name) + right_width + 6);
    spans.push(Span::styled(SLASH.repeat(slashes), fg(Role::Slash)));
    spans.push(Span::raw(" "));
    spans.extend(right);
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// The help footer: each key with what it does. `lead` goes first, and the
/// last `keep` keys are always shown, so the way out is never cut off.
pub fn footer(
    frame: &mut Frame,
    area: Rect,
    lead: Option<Span<'static>>,
    keys: &[(&str, &str)],
    keep: usize,
) {
    let entry = |(key, what): &(&str, &str)| self::width(key) + self::width(what) + 1;
    let separator = self::width(SEPARATOR);
    let room = (area.width as usize).saturating_sub(2 * self::width(MARGIN));
    let (optional, kept) = keys.split_at(keys.len().saturating_sub(keep));
    let lead_width = lead.as_ref().map_or(0, |span| self::width(&span.content));

    let mut used = lead_width + kept.iter().map(|k| entry(k) + separator).sum::<usize>();
    let mut shown: Vec<&(&str, &str)> = Vec::new();
    for key in optional {
        if used + entry(key) + separator > room + separator {
            break;
        }
        used += entry(key) + separator;
        shown.push(key);
    }
    shown.extend(kept);

    let mut spans = vec![Span::raw(MARGIN)];
    spans.extend(lead);
    for (i, (key, what)) in shown.into_iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(SEPARATOR, fg(Role::Border)));
        }
        spans.push(Span::styled((*key).to_owned(), fg(Role::Soft)));
        spans.push(Span::styled(format!(" {what}"), fg(Role::Faint)));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// The frame of a dialog: a rounded border in the accent colour.
pub fn dialog(title: &str) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(fg(Role::Accent))
        .title(Span::styled(format!(" {title} "), bold(Role::Pink)))
        .padding(Padding::horizontal(1))
}

/// A quiet rounded frame, for a panel that is part of the page.
pub fn panel(title: &str) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(fg(Role::Border))
        .title(Span::styled(format!(" {title} "), fg(Role::Muted)))
        .padding(Padding::horizontal(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            vars.iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_owned())
        }
    }

    #[test]
    fn the_environment_picks_the_colour_mode() {
        assert_eq!(detect(env(&[("COLORTERM", "truecolor")])), Mode::True);
        assert_eq!(detect(env(&[("TERM", "xterm-256color")])), Mode::Indexed);
        assert_eq!(detect(env(&[("TERM", "linux")])), Mode::Basic);
        assert_eq!(detect(env(&[("TERM", "dumb")])), Mode::Plain);
        assert_eq!(
            detect(env(&[("NO_COLOR", "1"), ("COLORTERM", "truecolor")])),
            Mode::Plain
        );
        // An empty NO_COLOR does not count as set.
        assert_eq!(
            detect(env(&[("NO_COLOR", ""), ("COLORTERM", "24bit")])),
            Mode::True
        );
    }

    #[test]
    fn each_mode_maps_a_role_to_its_kind_of_colour() {
        set_test_mode(Mode::True);
        assert_eq!(fg(Role::Accent).fg, Some(Color::Rgb(0x6B, 0x50, 0xFF)));
        assert_eq!(gradient("abc", Modifier::BOLD).len(), 3);

        set_test_mode(Mode::Indexed);
        assert_eq!(fg(Role::Accent).fg, Some(Color::Indexed(99)));
        assert_eq!(gradient("abc", Modifier::BOLD).len(), 1);

        set_test_mode(Mode::Basic);
        assert_eq!(fg(Role::Success).fg, Some(Color::Green));

        set_test_mode(Mode::Plain);
        for role in [Role::Accent, Role::Pink, Role::Muted, Role::Error] {
            assert_eq!(fg(role).fg, None);
            assert_eq!(fg(role).bg, None);
        }
        assert!(fg(Role::Muted).add_modifier.contains(Modifier::DIM));
        assert_eq!(pill("Yes", true).content, "[ Yes ]");
        assert_eq!(pill("No", false).content, "  No  ");
        assert_eq!(pill("Yes", true).style.bg, None);
    }

    #[test]
    fn long_text_ends_in_an_ellipsis() {
        assert_eq!(ellipsis("short", 10), "short");
        assert_eq!(ellipsis("for pithouse (from x)", 14), "for pithouse…");
        assert_eq!(ellipsis("abcdef", 4), "abc…");
        assert_eq!(ellipsis("abc", 0), "");
        assert_eq!(width(&ellipsis("日本語日本語", 5)), 5);
    }

    #[test]
    fn a_long_path_breaks_after_a_slash_and_keeps_its_end() {
        assert_eq!(path_rows("~/lsu", 20), ["~/lsu"]);
        assert_eq!(
            path_rows("~/.local/share/linux-simracing-utils", 30),
            ["~/.local/share/", "linux-simracing-utils"]
        );
        assert_eq!(
            path_rows("/mnt/games/a-very-long-folder-name-for-an-install", 20),
            ["/mnt/games/", "…name-for-an-install"]
        );
        assert_eq!(path_rows("averylongnamewithnoslash", 10), ["…thnoslash"]);
        for row in path_rows("/a/b/c/dddddddddddddddddddddddd/eeeeeeeeeeeeeeeeeeeee", 12) {
            assert!(width(&row) <= 12, "{row}");
        }
    }

    #[test]
    fn every_symbol_is_one_column_wide() {
        for symbol in [
            BAR, DOT, RING, SLASH, RULE, "━", "›", "•", "…", "✓", "✗", "◆",
        ] {
            assert_eq!(width(symbol), 1, "{symbol}");
        }
        for frame in SPINNER {
            assert_eq!(width(frame), 1);
        }
    }
}
