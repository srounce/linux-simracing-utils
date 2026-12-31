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

/// A key and what it does, as the footer and the list of keys show them.
pub type Hint = (String, &'static str);

/// The names of the keys that are not letters. A translation may rename
/// them, while a letter that is a command stays the same in every language.
pub mod key {
    use lsu_core::tr;

    pub fn enter() -> String {
        // The Enter key, as named in the list of keys at the bottom of the screen.
        tr!("key" => "enter").to_owned()
    }

    pub fn esc() -> String {
        // The Escape key.
        tr!("key" => "esc").to_owned()
    }

    pub fn space() -> String {
        // The space bar.
        tr!("key" => "space").to_owned()
    }

    pub fn end() -> String {
        // The End key.
        tr!("key" => "end").to_owned()
    }

    pub fn page() -> String {
        // The Page Up and Page Down keys, shortened.
        tr!("key" => "pgup/pgdn").to_owned()
    }

    /// Ctrl held down with the command letter `letter`.
    pub fn ctrl(letter: char) -> String {
        // The Ctrl key held down with a letter, as in ctrl+c.
        tr!("key" => "ctrl+{letter}", letter)
    }

    pub fn up_down() -> String {
        "↑/↓".to_owned()
    }

    pub fn left_right() -> String {
        "←/→".to_owned()
    }
}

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

/// What a colour is for. Screens name roles, never colours. The palette has
/// four families: cyan, magenta, light grey and dark grey.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Cyan, the calm accent: the spinner, section markers, titles.
    Accent,
    /// Magenta, the accent that asks for attention: the cursor, a question.
    Hot,
    /// Cyan. Told from the accent by its mark.
    Success,
    /// Magenta. Told from an error by its mark and weight.
    Warn,
    /// Magenta and always bold.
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
}

/// What a status mark in a list says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Good,
    /// Something for the user to act on, such as an update.
    Attention,
    Failed,
    /// Not there: nothing installed.
    Off,
    /// A library, which has no state of its own.
    Library,
}

type Rgb = (u8, u8, u8);

const CYAN: Rgb = (0x1F, 0xE0, 0xF5);
const MAGENTA: Rgb = (0xF5, 0x3D, 0xD0);
const LIGHT: Rgb = (0xD9, 0xDC, 0xE1);
const LIGHT_SOFT: Rgb = (0xB3, 0xB8, 0xC0);
const DARK: Rgb = (0x7B, 0x81, 0x8A);
const DARK_FAINT: Rgb = (0x5B, 0x60, 0x68);
const DARK_RULE: Rgb = (0x3B, 0x3F, 0x46);
/// Text on a filled accent, darker than any of the greys above.
const ON_ACCENT: Rgb = (0x12, 0x14, 0x18);

/// The accent ramp in the 256 colour palette, cyan to magenta.
const RAMP_INDEXED: [u8; 6] = [45, 75, 105, 135, 171, 200];

pub const BAR: &str = "▌";
pub const DOT: &str = "●";
pub const RING: &str = "○";
pub const SQUARE: &str = "▪";
pub const CROSS: &str = "✗";
pub const TICK: &str = "✓";
pub const CRUMB: &str = " › ";
/// The space left free at the left and right edge of every screen.
pub const MARGIN: &str = "  ";
const RULE: &str = "─";
const SEPARATOR: &str = " • ";
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
/// The part of the progress bar still to go.
const REMAINING: &str = "┄";
/// The header's strip: a chequered run that thins out into speed lines.
pub const CHEQUER: &str = "▚";
const STREAK: [&str; 3] = ["━", "╍", "┄"];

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
        Role::Accent | Role::Success => (CYAN, 45, Color::Cyan),
        Role::Hot | Role::Warn | Role::Error => (MAGENTA, 200, Color::Magenta),
        Role::Text => (LIGHT, 253, Color::Reset),
        Role::Soft => (LIGHT_SOFT, 250, Color::Gray),
        Role::Muted => (DARK, 244, Color::DarkGray),
        Role::Faint => (DARK_FAINT, 241, Color::DarkGray),
        Role::Border => (DARK_RULE, 238, Color::DarkGray),
    }
}

fn rgb(colour: Rgb) -> Color {
    Color::Rgb(colour.0, colour.1, colour.2)
}

fn colour(role: Role) -> Option<Color> {
    let (true_colour, indexed, basic) = palette(role);
    match mode() {
        Mode::True => Some(rgb(true_colour)),
        Mode::Indexed => Some(Color::Indexed(indexed)),
        Mode::Basic => Some(basic),
        Mode::Plain => None,
    }
}

/// Text in the colour of `role`. Without colour, secondary roles are dim.
/// An error is bold in every mode, which is what tells it from a warning.
pub fn fg(role: Role) -> Style {
    let style = match colour(role) {
        Some(colour) => Style::new().fg(colour),
        None if matches!(role, Role::Muted | Role::Faint | Role::Border) => {
            Style::new().add_modifier(Modifier::DIM)
        }
        None => Style::new(),
    };
    if role == Role::Error {
        style.add_modifier(Modifier::BOLD)
    } else {
        style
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
        Span::styled(format!("{BAR} "), fg(Role::Hot))
    } else {
        Span::raw("  ")
    }
}

fn mix(from: Rgb, to: Rgb, at: f64) -> Rgb {
    let at = at.clamp(0.0, 1.0);
    let part = |a: u8, b: u8| (f64::from(a) + (f64::from(b) - f64::from(a)) * at).round() as u8;
    (part(from.0, to.0), part(from.1, to.1), part(from.2, to.2))
}

/// The accent at `at` of the way from cyan to magenta. A terminal without
/// 24-bit colour gets the run in a few even steps, or as its two halves.
fn ramp(at: f64) -> Option<Color> {
    let at = at.clamp(0.0, 1.0);
    match mode() {
        Mode::True => Some(rgb(mix(CYAN, MAGENTA, at))),
        Mode::Indexed => {
            let last = (RAMP_INDEXED.len() - 1) as f64;
            Some(Color::Indexed(RAMP_INDEXED[(at * last).round() as usize]))
        }
        Mode::Basic if at < 0.5 => Some(Color::Cyan),
        Mode::Basic => Some(Color::Magenta),
        Mode::Plain => None,
    }
}

/// How far along cell `i` of `count` is.
fn along(i: usize, count: usize) -> f64 {
    i as f64 / count.saturating_sub(1).max(1) as f64
}

/// Adds `c` to `spans`, joining the last span when the style is the same.
fn push_cell(spans: &mut Vec<Span<'static>>, c: &str, style: Style) {
    match spans.last_mut() {
        Some(last) if last.style == style => last.content.to_mut().push_str(c),
        _ => spans.push(Span::styled(c.to_owned(), style)),
    }
}

/// `text` running from cyan to magenta.
pub fn gradient(text: &str, modifier: Modifier) -> Vec<Span<'static>> {
    let count = text.chars().count();
    let mut spans = Vec::new();
    for (i, c) in text.chars().enumerate() {
        let style = ramp(along(i, count)).map_or(Style::new(), |colour| Style::new().fg(colour));
        push_cell(&mut spans, &c.to_string(), style.add_modifier(modifier));
    }
    spans
}

/// A button. The focused one is filled with the accent ramp, and without
/// colour it is the one in brackets.
pub fn pill(label: &str, focused: bool) -> Vec<Span<'static>> {
    let text = format!("  {label}  ");
    if mode() == Mode::Plain {
        return vec![if focused {
            Span::styled(
                format!("[ {label} ]"),
                Style::new().add_modifier(Modifier::BOLD),
            )
        } else {
            Span::raw(text)
        }];
    }
    if !focused {
        let style = match (mode(), colour(Role::Border)) {
            (Mode::Basic, _) | (_, None) => Style::new().fg(Color::Gray),
            (_, Some(fill)) => fg(Role::Soft).bg(fill),
        };
        return vec![Span::styled(text, style)];
    }
    let on = match mode() {
        Mode::True => rgb(ON_ACCENT),
        _ => Color::Black,
    };
    let count = text.chars().count();
    let mut spans = Vec::new();
    for (i, c) in text.chars().enumerate() {
        let fill = ramp(along(i, count)).unwrap_or(Color::Reset);
        let style = Style::new().fg(on).bg(fill).add_modifier(Modifier::BOLD);
        push_cell(&mut spans, &c.to_string(), style);
    }
    spans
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

/// A rule `width` columns long that fades from the secondary grey into the
/// rule grey, so it trails off instead of ending.
fn fading_rule(width: usize) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    for i in 0..width {
        let style = match mode() {
            Mode::True => Style::new().fg(rgb(mix(DARK_FAINT, DARK_RULE, along(i, width.min(24))))),
            _ => fg(Role::Border),
        };
        push_cell(&mut spans, RULE, style);
    }
    spans
}

/// A section title followed by a thin rule to the edge.
pub fn section(title: &str, width: usize) -> Line<'static> {
    let title = ellipsis(title, width);
    let rule = width.saturating_sub(self::width(&title) + 1);
    let mut spans = vec![Span::styled(title, fg(Role::Muted)), Span::raw(" ")];
    spans.extend(fading_rule(rule));
    Line::from(spans)
}

/// A heading inside the log: a marker, the title, and a rule to the edge.
pub fn heading(title: &str, width: usize) -> Vec<Span<'static>> {
    let title = ellipsis(title, width);
    let rule = width.saturating_sub(self::width(&title) + 1);
    let mut spans = vec![Span::styled(title, bold(Role::Text)), Span::raw(" ")];
    spans.extend(fading_rule(rule));
    spans
}

/// The frame of the spinner to show now.
pub fn spinner() -> &'static str {
    static START: OnceLock<Instant> = OnceLock::new();
    let elapsed = START.get_or_init(Instant::now).elapsed().as_millis();
    SPINNER[(elapsed / 80) as usize % SPINNER.len()]
}

/// A chequered strip `width` columns wide, laid out to `ratio`. Each cell keeps
/// its place on the ramp, so the strip turns magenta as it fills.
pub fn progress_bar(width: usize, ratio: f64) -> Vec<Span<'static>> {
    let lit = ((width as f64) * ratio.clamp(0.0, 1.0)).round() as usize;
    let mut spans = Vec::new();
    for i in 0..width {
        if i < lit {
            let style = ramp(along(i, width)).map_or(Style::new(), |c| Style::new().fg(c));
            push_cell(&mut spans, CHEQUER, style);
        } else {
            push_cell(&mut spans, REMAINING, fg(Role::Border));
        }
    }
    spans
}

/// The mark in front of a list row.
pub fn status(status: Status) -> Span<'static> {
    match status {
        Status::Good => Span::styled(DOT, fg(Role::Success)),
        Status::Attention => Span::styled(DOT, fg(Role::Warn)),
        Status::Failed => Span::styled(CROSS, fg(Role::Error)),
        Status::Off => Span::styled(RING, fg(Role::Faint)),
        Status::Library => Span::styled(SQUARE, fg(Role::Muted)),
    }
}

/// The strip between the program's name and the place: a chequered flag's
/// edge in the accent ramp that thins out into speed lines and grey.
fn strip(width: usize) -> Vec<Span<'static>> {
    let flag = (width / 3).clamp(width.min(4), 14);
    let rest = width - flag;
    let mut spans = Vec::new();
    for i in 0..flag {
        let style = ramp(along(i, flag)).map_or(fg(Role::Border), |c| Style::new().fg(c));
        push_cell(&mut spans, CHEQUER, style);
    }
    for i in 0..rest {
        let at = along(i, rest);
        // Three weights of line, each a third of the way.
        let line = STREAK[((at * 3.0) as usize).min(2)];
        let style = match mode() {
            Mode::True => Style::new().fg(rgb(mix(MAGENTA, DARK_RULE, (at * 2.5).min(1.0)))),
            Mode::Indexed if at < 0.15 => Style::new().fg(Color::Indexed(133)),
            _ => fg(Role::Border),
        };
        push_cell(&mut spans, line, style);
    }
    spans
}

/// The top line: the program's name, the strip, and where the user is, the
/// last crumb being the current place.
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
    // The margins at both edges, and a space each side of the strip.
    spans.extend(strip(
        width.saturating_sub(self::width(name) + right_width + 6),
    ));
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
    keys: &[Hint],
    keep: usize,
) {
    let entry = |(key, what): &Hint| self::width(key) + self::width(what) + 1;
    let separator = self::width(SEPARATOR);
    let room = (area.width as usize).saturating_sub(2 * self::width(MARGIN));
    let (optional, kept) = keys.split_at(keys.len().saturating_sub(keep));
    let lead_width = lead.as_ref().map_or(0, |span| self::width(&span.content));

    let mut used = lead_width + kept.iter().map(|k| entry(k) + separator).sum::<usize>();
    let mut shown: Vec<&Hint> = Vec::new();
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
        spans.push(Span::styled(key.clone(), fg(Role::Soft)));
        spans.push(Span::styled(format!(" {what}"), fg(Role::Faint)));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// The frame of a dialog. Draw it, then `tint_border` over the same area.
pub fn dialog(title: &str) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(fg(Role::Accent))
        .title(Span::styled(format!(" {title} "), bold(Role::Text)))
        .padding(Padding::horizontal(1))
}

/// Runs the accent ramp over the border drawn around `area`, cyan at the
/// top left corner to magenta at the bottom right.
pub fn tint_border(frame: &mut Frame, area: Rect) {
    if area.width < 2 || area.height < 2 {
        return;
    }
    let area = area.intersection(frame.area());
    // A terminal cell is about twice as tall as wide.
    let span = f64::from(area.width - 1) + 2.0 * f64::from(area.height - 1);
    let buffer = frame.buffer_mut();
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let edge = x == area.left()
                || x + 1 == area.right()
                || y == area.top()
                || y + 1 == area.bottom();
            let Some(cell) = buffer.cell_mut((x, y)) else {
                continue;
            };
            if !edge || !matches!(cell.symbol(), "─" | "│" | "╭" | "╮" | "╰" | "╯") {
                continue;
            }
            let at = (f64::from(x - area.left()) + 2.0 * f64::from(y - area.top())) / span.max(1.0);
            if let Some(colour) = ramp(at) {
                cell.set_fg(colour);
            }
        }
    }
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

    fn text(spans: &[Span]) -> String {
        spans.iter().map(|span| span.content.as_ref()).collect()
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
        assert_eq!(fg(Role::Accent).fg, Some(Color::Rgb(0x1F, 0xE0, 0xF5)));
        assert_eq!(fg(Role::Hot).fg, Some(Color::Rgb(0xF5, 0x3D, 0xD0)));

        set_test_mode(Mode::Indexed);
        assert_eq!(fg(Role::Accent).fg, Some(Color::Indexed(45)));

        set_test_mode(Mode::Basic);
        assert_eq!(fg(Role::Success).fg, Some(Color::Cyan));
        assert_eq!(fg(Role::Warn).fg, Some(Color::Magenta));

        set_test_mode(Mode::Plain);
        for role in [Role::Accent, Role::Hot, Role::Muted, Role::Error] {
            assert_eq!(fg(role).fg, None);
            assert_eq!(fg(role).bg, None);
        }
        assert!(fg(Role::Muted).add_modifier.contains(Modifier::DIM));
        assert_eq!(text(&pill("Yes", true)), "[ Yes ]");
        assert_eq!(text(&pill("No", false)), "  No  ");
        assert!(pill("Yes", true).iter().all(|span| span.style.bg.is_none()));
    }

    #[test]
    fn the_palette_holds_only_cyan_magenta_and_greys() {
        set_test_mode(Mode::True);
        let grey = |c: Color| match c {
            // The greys lean a little blue, never more than this.
            Color::Rgb(r, g, b) => r.abs_diff(g) <= 8 && g.abs_diff(b) <= 10,
            _ => false,
        };
        for role in [Role::Accent, Role::Success] {
            assert_eq!(fg(role).fg, Some(rgb(CYAN)));
        }
        for role in [Role::Hot, Role::Warn, Role::Error] {
            assert_eq!(fg(role).fg, Some(rgb(MAGENTA)));
        }
        for role in [
            Role::Text,
            Role::Soft,
            Role::Muted,
            Role::Faint,
            Role::Border,
        ] {
            assert!(grey(fg(role).fg.unwrap()), "{role:?}");
        }
    }

    #[test]
    fn an_error_differs_from_a_warning_by_more_than_colour() {
        for mode in [Mode::True, Mode::Indexed, Mode::Basic, Mode::Plain] {
            set_test_mode(mode);
            assert!(fg(Role::Error).add_modifier.contains(Modifier::BOLD));
            assert!(!fg(Role::Warn).add_modifier.contains(Modifier::BOLD));
            // No two marks of a list look the same once colour is gone.
            let marks: Vec<String> = [Status::Good, Status::Failed, Status::Off, Status::Library]
                .iter()
                .map(|s| status(*s).content.into_owned())
                .collect();
            for (i, mark) in marks.iter().enumerate() {
                assert!(!marks[..i].contains(mark), "{mark}");
            }
        }
    }

    #[test]
    fn the_accent_ramp_runs_from_cyan_to_magenta_in_every_mode() {
        set_test_mode(Mode::True);
        let run = gradient("abcdefg", Modifier::BOLD);
        assert_eq!(run.len(), 7);
        assert_eq!(run[0].style.fg, Some(rgb(CYAN)));
        assert_eq!(run[6].style.fg, Some(rgb(MAGENTA)));

        set_test_mode(Mode::Indexed);
        let run = gradient("abcdefghijkl", Modifier::empty());
        assert_eq!(run.len(), RAMP_INDEXED.len());
        assert_eq!(run[0].style.fg, Some(Color::Indexed(45)));
        assert_eq!(run.last().unwrap().style.fg, Some(Color::Indexed(200)));

        set_test_mode(Mode::Basic);
        let run = gradient("abcdef", Modifier::empty());
        assert_eq!(run.len(), 2);
        assert_eq!(run[0].style.fg, Some(Color::Cyan));
        assert_eq!(run[1].style.fg, Some(Color::Magenta));

        set_test_mode(Mode::Plain);
        let run = gradient("abcdef", Modifier::BOLD);
        assert_eq!(run.len(), 1);
        assert_eq!(run[0].style.fg, None);
    }

    #[test]
    fn the_progress_strip_keeps_its_place_on_the_ramp() {
        set_test_mode(Mode::True);
        let half = progress_bar(10, 0.5);
        assert_eq!(text(&half), "▚▚▚▚▚┄┄┄┄┄");
        assert_eq!(half[0].style.fg, Some(rgb(CYAN)));
        // Half lit stops short of magenta, which only a full row reaches.
        assert_ne!(half[4].style.fg, Some(rgb(MAGENTA)));
        let full = progress_bar(10, 1.0);
        assert_eq!(full.last().unwrap().style.fg, Some(rgb(MAGENTA)));
        assert_eq!(text(&progress_bar(4, 0.0)), "┄┄┄┄");
    }

    #[test]
    fn the_strip_fills_its_width() {
        for mode in [Mode::True, Mode::Indexed, Mode::Basic, Mode::Plain] {
            set_test_mode(mode);
            for cells in [0, 1, 3, 10, 57, 90] {
                assert_eq!(width(&text(&strip(cells))), cells, "{mode:?} {cells}");
            }
        }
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
            BAR, DOT, RING, SQUARE, CROSS, TICK, RULE, REMAINING, CHEQUER, "›", "•", "…",
        ] {
            assert_eq!(width(symbol), 1, "{symbol}");
        }
        for symbol in SPINNER.iter().chain(&STREAK) {
            assert_eq!(width(symbol), 1, "{symbol}");
        }
    }
}
