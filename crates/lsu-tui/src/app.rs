//! The menus: which screen is up, where the cursor is, and what a key asks
//! for. Nothing here does the work or touches a real terminal.

use lsu_core::plugins::Row;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};
use ratatui::Frame;

use crate::view::{centred, clean, highlight, window_start, wrap};

/// Something the user asked for that takes real work, run on a worker
/// thread with the log view up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Install,
    PluginAdd {
        name: String,
    },
    PluginAddSource,
    /// Every installed plugin when none is named.
    PluginUpdate {
        name: Option<String>,
    },
    /// To another branch or tag, which is asked for.
    PluginMove {
        base: String,
    },
    PluginRemove {
        name: String,
        label: String,
    },
    PluginDo {
        name: String,
        action: String,
        ask_args: bool,
    },
    WineProgram(Vec<String>),
    /// A command line that is asked for.
    WineCommand,
    StopWineserver,
    HidrawList,
    HidrawAdd,
    HidrawRemove,
    FixLaunchers,
    Migrate,
    SelfUpdate {
        check: bool,
    },
}

impl Action {
    pub fn title(&self) -> String {
        // A full identity is too long for a title bar, its id says enough.
        let id = |name: &str| name.split('@').next().unwrap_or(name).to_owned();
        match self {
            Action::Install => "Install or update".to_owned(),
            Action::PluginAdd { name } => format!("Add {name}"),
            Action::PluginAddSource => "Add a plugin from a source".to_owned(),
            Action::PluginUpdate { name: Some(name) } => format!("Update {}", id(name)),
            Action::PluginUpdate { name: None } => "Update all plugins".to_owned(),
            Action::PluginMove { base } => format!("Move {} to another branch or tag", id(base)),
            Action::PluginRemove { label, .. } => format!("Remove {label}"),
            Action::PluginDo { name, action, .. } => format!("{}: {action}", id(name)),
            Action::WineProgram(args) => format!("Start {}", args.join(" ")),
            Action::WineCommand => "Run a Wine program".to_owned(),
            Action::StopWineserver => "Stop the wineserver".to_owned(),
            Action::HidrawList => "Hidraw devices".to_owned(),
            Action::HidrawAdd => "Add a hidraw device".to_owned(),
            Action::HidrawRemove => "Remove a hidraw device".to_owned(),
            Action::FixLaunchers => "Repair desktop launchers".to_owned(),
            Action::Migrate => "Move the install into the XDG directories".to_owned(),
            Action::SelfUpdate { check: true } => "Check for a newer lsu".to_owned(),
            Action::SelfUpdate { check: false } => "Update lsu".to_owned(),
        }
    }

    fn needs_install(&self) -> bool {
        !matches!(
            self,
            Action::Install | Action::Migrate | Action::SelfUpdate { .. }
        )
    }

    /// Whether it writes launchers or runs plugins, both of which call lsu.
    fn needs_lsu(&self) -> bool {
        matches!(
            self,
            Action::Install
                | Action::PluginAdd { .. }
                | Action::PluginAddSource
                | Action::PluginUpdate { .. }
                | Action::PluginMove { .. }
                | Action::PluginRemove { .. }
                | Action::PluginDo { .. }
                | Action::FixLaunchers
                | Action::Migrate
        )
    }

    /// Whether the plugin list has to be read again afterwards.
    pub fn changes_plugins(&self) -> bool {
        matches!(
            self,
            Action::Install
                | Action::PluginAdd { .. }
                | Action::PluginAddSource
                | Action::PluginUpdate { .. }
                | Action::PluginMove { .. }
                | Action::PluginRemove { .. }
                | Action::Migrate
        )
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Request {
    Quit,
    Run(Action),
    /// Show the log of the last action again.
    OpenLog,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Screen {
    Home,
    Plugins,
    /// What can be done with one plugin of the list.
    Plugin(Row),
    Tools,
    Details,
    /// The log, progress and prompts of an action, drawn by `view`.
    Log,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Plugins {
    /// Not read yet, or out of date.
    #[default]
    Unloaded,
    Loading,
    Loaded(Vec<Row>),
    Failed(String),
}

/// What is known about the install, read again after every action.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    pub installed: bool,
    /// The lsu program was found, so launchers and plugins can call it.
    pub lsu: bool,
    /// The install's folder, for the title bar.
    pub location: String,
    pub details: Vec<(String, String)>,
}

/// One line of a menu.
struct Entry {
    label: String,
    detail: String,
    /// Why it cannot be chosen now.
    off: Option<String>,
}

impl Entry {
    fn new(label: &str, detail: &str) -> Self {
        Self {
            label: label.to_owned(),
            detail: detail.to_owned(),
            off: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HomeItem {
    Install,
    Plugins,
    Tools,
    Details,
    Log,
    Quit,
}

const HOME: [HomeItem; 6] = [
    HomeItem::Install,
    HomeItem::Plugins,
    HomeItem::Tools,
    HomeItem::Details,
    HomeItem::Log,
    HomeItem::Quit,
];

#[derive(Debug, Clone, PartialEq, Eq)]
enum PluginItem {
    Do(String),
    Add,
    Update,
    Move,
    Remove,
}

const NO_INSTALL: &str = "Nothing is installed yet. Choose Install on the home screen first.";
const NO_LSU: &str = "The lsu program was not found next to lsu-tui or on PATH. \
    Launchers and plugins call it, so this cannot run without it.";

fn tools() -> Vec<(Entry, Action)> {
    let tool = |label: &str, detail: &str, action: Action| (Entry::new(label, detail), action);
    vec![
        tool(
            "Wine configuration",
            "Starts winecfg in the prefix.",
            Action::WineProgram(vec!["winecfg".to_owned()]),
        ),
        tool(
            "Registry editor",
            "Starts regedit in the prefix.",
            Action::WineProgram(vec!["regedit".to_owned()]),
        ),
        tool(
            "Run a Wine program...",
            "Starts a command line you type with the bundled Wine, without winehub.",
            Action::WineCommand,
        ),
        tool(
            "Stop the wineserver",
            "Ends every program running in the prefix.",
            Action::StopWineserver,
        ),
        tool(
            "List hidraw devices",
            "The USB devices Wine reads through hidraw instead of SDL.",
            Action::HidrawList,
        ),
        tool(
            "Add a hidraw device...",
            "Asks for a vendor and product ID, as lsusb shows them.",
            Action::HidrawAdd,
        ),
        tool(
            "Remove a hidraw device...",
            "Picks one from the current list.",
            Action::HidrawRemove,
        ),
        tool(
            "Repair desktop launchers",
            "Writes launchers for new shortcuts and points every launcher at this install.",
            Action::FixLaunchers,
        ),
        tool(
            "Move the install into the XDG directories",
            "For a portable install, when lsu is on PATH.",
            Action::Migrate,
        ),
        tool(
            "Check for a newer lsu",
            "Compares this version with the newest release.",
            Action::SelfUpdate { check: true },
        ),
        tool(
            "Update lsu",
            "Replaces lsu and lsu-tui with the newest release.",
            Action::SelfUpdate { check: false },
        ),
    ]
}

fn plugin_items(row: &Row) -> Vec<(Entry, PluginItem)> {
    let mut items = Vec::new();
    if !row.installed {
        items.push((
            Entry::new("Add", "Fetches the plugin and runs its install step."),
            PluginItem::Add,
        ));
        return items;
    }
    for (name, what) in &row.actions {
        items.push((Entry::new(name, what), PluginItem::Do(name.clone())));
    }
    items.push((
        Entry::new(
            "Update",
            "Fetches the plugin again and reruns its install step.",
        ),
        PluginItem::Update,
    ));
    if !row.library {
        items.push((
            Entry::new(
                "Move to another branch or tag...",
                "For a plugin from a git repository.",
            ),
            PluginItem::Move,
        ));
    }
    items.push((
        Entry::new(
            "Remove...",
            "Runs the plugin's remove step, then deletes the plugin.",
        ),
        PluginItem::Remove,
    ));
    items
}

fn step(cursor: &mut usize, len: usize, key: KeyCode) -> bool {
    let last = len.saturating_sub(1);
    match key {
        KeyCode::Up | KeyCode::Char('k') => *cursor = cursor.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => *cursor = (*cursor + 1).min(last),
        KeyCode::PageUp => *cursor = cursor.saturating_sub(10),
        KeyCode::PageDown => *cursor = (*cursor + 10).min(last),
        KeyCode::Home => *cursor = 0,
        KeyCode::End => *cursor = last,
        _ => return false,
    }
    true
}

/// `text` cut to fit `width` columns.
fn fit(text: &str, width: usize) -> String {
    wrap(&clean(text), width).swap_remove(0)
}

pub struct App {
    /// The screens that are open, the last one on top. Never empty.
    stack: Vec<Screen>,
    home: usize,
    list: usize,
    item: usize,
    tool: usize,
    pub plugins: Plugins,
    pub facts: Facts,
    /// A line for the user about the last key, gone on the next one.
    notice: Option<String>,
    help: bool,
    /// An action has run, so there is a log to show again.
    pub has_log: bool,
}

impl App {
    pub fn new(facts: Facts) -> Self {
        Self {
            stack: vec![Screen::Home],
            home: 0,
            list: 0,
            item: 0,
            tool: 0,
            plugins: Plugins::Unloaded,
            facts,
            notice: None,
            help: false,
            has_log: false,
        }
    }

    pub fn screen(&self) -> &Screen {
        self.stack.last().unwrap_or(&Screen::Home)
    }

    pub fn open_log(&mut self) {
        if self.screen() != &Screen::Log {
            self.stack.push(Screen::Log);
        }
    }

    pub fn close_log(&mut self) {
        if self.screen() == &Screen::Log {
            self.stack.pop();
        }
    }

    pub fn set_notice(&mut self, text: &str) {
        self.notice = Some(text.to_owned());
    }

    /// The plugin list is stale: it is read again, and the menu of one of
    /// its plugins closes.
    pub fn plugins_changed(&mut self) {
        self.plugins = Plugins::Unloaded;
        self.stack.retain(|s| !matches!(s, Screen::Plugin(_)));
    }

    /// Shows a plugin list that has just been read.
    pub fn set_plugins(&mut self, rows: Vec<Row>) {
        self.list = self.list.min(rows.len().saturating_sub(1));
        self.plugins = Plugins::Loaded(rows);
    }

    /// Whether the plugin list should be read now.
    pub fn wants_plugins(&self) -> bool {
        self.plugins == Plugins::Unloaded && self.screen() == &Screen::Plugins
    }

    fn back(&mut self) -> Option<Request> {
        if self.stack.len() > 1 {
            self.stack.pop();
            None
        } else {
            Some(Request::Quit)
        }
    }

    /// The request for `action`, or a notice saying what it is missing.
    fn gate(&mut self, action: Action) -> Option<Request> {
        if action.needs_install() && !self.facts.installed {
            self.set_notice(NO_INSTALL);
            None
        } else if action.needs_lsu() && !self.facts.lsu {
            self.set_notice(NO_LSU);
            None
        } else {
            Some(Request::Run(action))
        }
    }

    fn home_entry(&self, item: HomeItem) -> Entry {
        let needs_install = |mut entry: Entry| {
            if !self.facts.installed {
                entry.off = Some(NO_INSTALL.to_owned());
            }
            entry
        };
        match item {
            HomeItem::Install if self.facts.installed => Entry::new(
                "Install or update",
                "Updates Wine, the Wine prefix and Winecarte, then every installed plugin.",
            ),
            HomeItem::Install => Entry::new(
                "Install",
                "Sets up Wine, the Wine prefix and Winecarte. Start here.",
            ),
            HomeItem::Plugins => needs_install(Entry::new(
                "Plugins",
                "Add, update and remove programs such as SimHub, and run their actions.",
            )),
            HomeItem::Tools => Entry::new(
                "Tools",
                "Wine programs, the wineserver, hidraw devices, launchers, migration, updating lsu.",
            ),
            HomeItem::Details => Entry::new(
                "Install details",
                "Where the install lives and which lsu its launchers call.",
            ),
            HomeItem::Log => {
                let mut entry = Entry::new("Last log", "What the last action printed.");
                if !self.has_log {
                    entry.off = Some("No action has run yet.".to_owned());
                }
                entry
            }
            HomeItem::Quit => Entry::new("Quit", "Leaves lsu-tui."),
        }
    }

    fn rows(&self) -> &[Row] {
        match &self.plugins {
            Plugins::Loaded(rows) => rows,
            _ => &[],
        }
    }

    fn plugin_request(&mut self, row: &Row, item: &PluginItem, ask_args: bool) -> Option<Request> {
        let action = match item {
            PluginItem::Do(action) => Action::PluginDo {
                name: row.name.clone(),
                action: action.clone(),
                ask_args,
            },
            PluginItem::Add => Action::PluginAdd {
                name: row.name.clone(),
            },
            PluginItem::Update => Action::PluginUpdate {
                name: Some(row.name.clone()),
            },
            PluginItem::Move => Action::PluginMove {
                base: row.base.clone(),
            },
            PluginItem::Remove => Action::PluginRemove {
                name: row.name.clone(),
                label: row.id.clone(),
            },
        };
        self.gate(action)
    }

    fn plugins_key(&mut self, key: KeyEvent) -> Option<Request> {
        if !matches!(self.plugins, Plugins::Loading) {
            match key.code {
                KeyCode::Char('g') => {
                    self.plugins = Plugins::Unloaded;
                    return None;
                }
                KeyCode::Char('s') => return self.gate(Action::PluginAddSource),
                KeyCode::Char('U') => return self.gate(Action::PluginUpdate { name: None }),
                _ => {}
            }
        }
        let len = self.rows().len();
        if step(&mut self.list, len, key.code) {
            return None;
        }
        let row = self.rows().get(self.list)?.clone();
        let item = match key.code {
            KeyCode::Enter if row.installed => {
                self.item = 0;
                self.stack.push(Screen::Plugin(row));
                return None;
            }
            KeyCode::Enter | KeyCode::Char('a') if !row.installed => PluginItem::Add,
            KeyCode::Char('a') => {
                self.set_notice(&format!("{} is already installed.", row.id));
                return None;
            }
            KeyCode::Char('u' | 'r') if !row.installed => {
                self.set_notice(&format!("{} is not installed. Press a to add it.", row.id));
                return None;
            }
            KeyCode::Char('u') => PluginItem::Update,
            KeyCode::Char('r') => PluginItem::Remove,
            _ => return None,
        };
        self.plugin_request(&row, &item, false)
    }

    /// Applies one key press on a menu screen. The log screen's keys go to
    /// its view instead.
    pub fn key(&mut self, key: KeyEvent) -> Option<Request> {
        self.notice = None;
        if self.help {
            self.help = false;
            return None;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return Some(Request::Quit);
        }
        match key.code {
            KeyCode::Char('?') => {
                self.help = true;
                return None;
            }
            KeyCode::Esc | KeyCode::Char('q') => return self.back(),
            KeyCode::Char('l') if self.has_log => return Some(Request::OpenLog),
            KeyCode::Char('l') => {
                self.set_notice("No action has run yet.");
                return None;
            }
            _ => {}
        }

        match self.screen().clone() {
            Screen::Home => {
                if step(&mut self.home, HOME.len(), key.code) || key.code != KeyCode::Enter {
                    return None;
                }
                let item = HOME[self.home];
                if let Some(why) = self.home_entry(item).off {
                    self.set_notice(&why);
                    return None;
                }
                match item {
                    HomeItem::Install => return self.gate(Action::Install),
                    HomeItem::Plugins => self.stack.push(Screen::Plugins),
                    HomeItem::Tools => self.stack.push(Screen::Tools),
                    HomeItem::Details => self.stack.push(Screen::Details),
                    HomeItem::Log => return Some(Request::OpenLog),
                    HomeItem::Quit => return Some(Request::Quit),
                }
                None
            }
            Screen::Plugins => self.plugins_key(key),
            Screen::Plugin(row) => {
                let items = plugin_items(&row);
                if step(&mut self.item, items.len(), key.code) {
                    return None;
                }
                let (_, item) = items.get(self.item)?;
                match key.code {
                    KeyCode::Enter => self.plugin_request(&row, item, false),
                    KeyCode::Char('e') if matches!(item, PluginItem::Do(_)) => {
                        self.plugin_request(&row, item, true)
                    }
                    _ => None,
                }
            }
            Screen::Tools => {
                let mut tools = tools();
                if step(&mut self.tool, tools.len(), key.code) || key.code != KeyCode::Enter {
                    return None;
                }
                let (_, action) = tools.swap_remove(self.tool);
                self.gate(action)
            }
            Screen::Details | Screen::Log => None,
        }
    }

    fn title(&self) -> String {
        match self.screen() {
            Screen::Home => "Home".to_owned(),
            Screen::Plugins => "Plugins".to_owned(),
            Screen::Plugin(row) if row.library => format!("Plugins > {} {}", row.id, row.label),
            Screen::Plugin(row) => format!("Plugins > {}", row.label),
            Screen::Tools => "Tools".to_owned(),
            Screen::Details => "Install details".to_owned(),
            Screen::Log => "Log".to_owned(),
        }
    }

    /// The keys of the screen that is up, each with what it does. The hint
    /// line shows as many as fit and `?` shows them all.
    fn keys(&self) -> Vec<(&'static str, &'static str)> {
        let mut keys = match self.screen() {
            Screen::Home | Screen::Tools => vec![("Up/Down", "move"), ("Enter", "choose")],
            Screen::Plugins => vec![
                ("Up/Down", "move"),
                ("Enter", "open"),
                ("a", "add"),
                ("s", "add from a source"),
                ("u", "update"),
                ("U", "update all"),
                ("r", "remove"),
                ("g", "reload"),
            ],
            Screen::Plugin(_) => vec![
                ("Up/Down", "move"),
                ("Enter", "run"),
                ("e", "run with arguments"),
            ],
            Screen::Details | Screen::Log => Vec::new(),
        };
        let back = if self.stack.len() > 1 { "back" } else { "quit" };
        keys.extend([("q/Esc", back), ("l", "last log"), ("?", "keys")]);
        keys
    }

    fn hints(&self, width: usize) -> String {
        let mut line = String::new();
        let keys = self.keys();
        // The last three always show, so the way out is never cut off.
        let (screen, global) = keys.split_at(keys.len() - 3);
        let global: String = global
            .iter()
            .map(|(k, what)| format!("  {k} {what}"))
            .collect();
        for (key, what) in screen {
            let part = format!("  {key} {what}");
            if line.len() + part.len() + global.len() > width {
                break;
            }
            line.push_str(&part);
        }
        format!("{line}{global}").trim_start().to_owned()
    }

    fn draw_menu(frame: &mut Frame, area: Rect, entries: &[Entry], cursor: usize) {
        let height = area.height as usize;
        let start = window_start(cursor, entries.len(), height);
        let lines: Vec<Line> = entries
            .iter()
            .enumerate()
            .skip(start)
            .take(height)
            .map(|(i, entry)| {
                let style = match (i == cursor, entry.off.is_some()) {
                    (true, _) => highlight(),
                    (false, true) => Style::new().add_modifier(Modifier::DIM),
                    (false, false) => Style::new(),
                };
                let text = format!(
                    " {} ",
                    fit(&entry.label, area.width.saturating_sub(2) as usize)
                );
                Line::from(Span::styled(text, style))
            })
            .collect();
        frame.render_widget(Paragraph::new(lines), area);
    }

    fn draw_plugins(&self, frame: &mut Frame, area: Rect) {
        let dim = Style::new().add_modifier(Modifier::DIM);
        let message = match &self.plugins {
            Plugins::Unloaded | Plugins::Loading => Some((
                "Loading the plugin list and asking each plugin for its status...".to_owned(),
                Style::new().fg(Color::Cyan),
            )),
            Plugins::Failed(why) => Some((why.clone(), Style::new().fg(Color::Red))),
            Plugins::Loaded(rows) if rows.is_empty() => Some((
                "No plugins are known. Press s to add one from a source.".to_owned(),
                dim,
            )),
            Plugins::Loaded(_) => None,
        };
        if let Some((text, style)) = message {
            let lines: Vec<Line> = wrap(&clean(&text), area.width.saturating_sub(2) as usize)
                .into_iter()
                .map(|row| Line::styled(format!(" {row}"), style))
                .collect();
            frame.render_widget(Paragraph::new(lines), area);
            return;
        }

        let rows = self.rows();
        let width = area.width as usize;
        let text = |row: &Row| {
            fit(
                &format!(" {:<13} {:<26} {}", row.id, row.label, row.state),
                width,
            )
        };
        // Screen lines, each with the row it shows, if any.
        let mut lines: Vec<(Option<usize>, Line)> = vec![(
            None,
            Line::styled(
                fit(&format!(" {:<13} {:<26} STATE", "ID", "NAME"), width),
                dim,
            ),
        )];
        for (i, row) in rows.iter().enumerate() {
            if row.library && !rows[..i].iter().any(|r| r.library) {
                lines.push((None, Line::default()));
                lines.push((
                    None,
                    Line::styled(
                        fit(
                            &format!(" {:<13} {:<26} NEEDED BY", "LIBRARY", "BRANCH OR TAG"),
                            width,
                        ),
                        dim,
                    ),
                ));
            }
            let style = if i == self.list {
                highlight()
            } else if !row.installed {
                dim
            } else {
                Style::new()
            };
            lines.push((Some(i), Line::styled(text(row), style)));
        }

        let height = area.height as usize;
        let at = lines
            .iter()
            .position(|(row, _)| *row == Some(self.list))
            .unwrap_or(0);
        let start = window_start(at, lines.len(), height);
        let shown: Vec<Line> = lines
            .into_iter()
            .skip(start)
            .take(height)
            .map(|(_, line)| line)
            .collect();
        frame.render_widget(Paragraph::new(shown), area);
    }

    fn draw_details(&self, frame: &mut Frame, area: Rect) {
        let name_width = self.facts.details.iter().map(|(name, _)| name.len()).max();
        let name_width = name_width.unwrap_or(0);
        let value_width = (area.width as usize).saturating_sub(name_width + 4).max(1);
        let mut lines = Vec::new();
        for (name, value) in &self.facts.details {
            for (i, row) in wrap(&clean(value), value_width).into_iter().enumerate() {
                let name = if i == 0 { name.as_str() } else { "" };
                lines.push(Line::from(vec![
                    Span::styled(
                        format!(" {name:<name_width$}  "),
                        Style::new().add_modifier(Modifier::DIM),
                    ),
                    Span::raw(row),
                ]));
            }
        }
        frame.render_widget(Paragraph::new(lines), area);
    }

    fn draw_help(&self, frame: &mut Frame, area: Rect) {
        let keys = self.keys();
        let key_width = keys.iter().map(|(key, _)| key.len()).max().unwrap_or(0);
        let mut lines: Vec<Line> = keys
            .iter()
            .map(|(key, what)| Line::raw(format!(" {key:<key_width$}  {what}")))
            .collect();
        lines.push(Line::raw(format!(" {:<key_width$}  quit", "Ctrl-C")));
        lines.push(Line::default());
        lines.push(Line::styled(
            " Any key closes this.",
            Style::new().add_modifier(Modifier::DIM),
        ));
        let popup = centred(area, 44, lines.len() as u16 + 2);
        frame.render_widget(Clear, popup);
        frame.render_widget(
            Paragraph::new(lines).block(Block::bordered().title("Keys")),
            popup,
        );
    }

    /// What the line under the menu says about the entry the cursor is on.
    fn detail(&self) -> String {
        let of = |entry: Entry| entry.off.unwrap_or(entry.detail);
        match self.screen() {
            Screen::Home => of(self.home_entry(HOME[self.home])),
            Screen::Tools => tools()
                .into_iter()
                .nth(self.tool)
                .map(|(entry, _)| of(entry))
                .unwrap_or_default(),
            Screen::Plugins => self
                .rows()
                .get(self.list)
                .map(|row| format!("{}: {}", row.name, row.state))
                .unwrap_or_default(),
            Screen::Plugin(row) => plugin_items(row)
                .into_iter()
                .nth(self.item)
                .map(|(entry, _)| of(entry))
                .unwrap_or_default(),
            Screen::Details | Screen::Log => String::new(),
        }
    }

    pub fn draw(&self, frame: &mut Frame) {
        let [title, _, body, info, hints] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(3),
            Constraint::Length(1),
        ])
        .areas(frame.area());
        let width = title.width as usize;
        let bar = Style::new().add_modifier(Modifier::REVERSED);

        let left = format!(" lsu-tui  {}", self.title());
        let room = width.saturating_sub(left.chars().count() + 3);
        let right = fit(&self.facts.location, room);
        let gap = width.saturating_sub(left.chars().count() + right.chars().count() + 1);
        frame.render_widget(
            Paragraph::new(format!("{left}{}{right} ", " ".repeat(gap))).style(bar),
            title,
        );

        match self.screen() {
            Screen::Home => {
                let entries: Vec<Entry> = HOME.iter().map(|item| self.home_entry(*item)).collect();
                Self::draw_menu(frame, body, &entries, self.home);
            }
            Screen::Plugins => self.draw_plugins(frame, body),
            Screen::Plugin(row) => {
                let entries: Vec<Entry> = plugin_items(row).into_iter().map(|(e, _)| e).collect();
                Self::draw_menu(frame, body, &entries, self.item);
            }
            Screen::Tools => {
                let entries: Vec<Entry> = tools().into_iter().map(|(e, _)| e).collect();
                Self::draw_menu(frame, body, &entries, self.tool);
            }
            Screen::Details => self.draw_details(frame, body),
            Screen::Log => {}
        }

        let (text, style) = match &self.notice {
            Some(notice) => (
                notice.clone(),
                Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
            ),
            None if !self.facts.lsu && self.screen() == &Screen::Home => {
                (NO_LSU.to_owned(), Style::new().fg(Color::Yellow))
            }
            None => (self.detail(), Style::new().fg(Color::Cyan)),
        };
        let lines: Vec<Line> = wrap(&clean(&text), width.saturating_sub(2))
            .into_iter()
            .take(2)
            .map(|row| Line::styled(format!(" {row}"), style))
            .collect();
        let [_, text_area] =
            Layout::vertical([Constraint::Length(1), Constraint::Length(2)]).areas(info);
        frame.render_widget(Paragraph::new(lines), text_area);

        frame.render_widget(
            Paragraph::new(format!(" {}", self.hints(width.saturating_sub(1)))).style(bar),
            hints,
        );

        if self.help {
            self.draw_help(frame, body.union(info));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn press(app: &mut App, code: KeyCode) -> Option<Request> {
        app.key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn typed(app: &mut App, keys: &str) -> Option<Request> {
        keys.chars()
            .map(|c| press(app, KeyCode::Char(c)))
            .last()
            .flatten()
    }

    fn screen(app: &App, width: u16, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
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

    fn installed() -> App {
        App::new(Facts {
            installed: true,
            lsu: true,
            location: "/home/u/.local/share/linux-simracing-utils".to_owned(),
            details: vec![("Install".to_owned(), "/home/u/x".to_owned())],
        })
    }

    fn row(id: &str, installed: bool, library: bool) -> Row {
        Row {
            id: id.to_owned(),
            label: if library { "v1" } else { "Name" }.to_owned(),
            state: if installed {
                "1.0, up to date"
            } else {
                "not installed"
            }
            .to_owned(),
            name: id.to_owned(),
            base: id.to_owned(),
            installed,
            library,
            actions: if installed && !library {
                vec![
                    ("status".to_owned(), "Show versions".to_owned()),
                    ("hello".to_owned(), "Greets".to_owned()),
                ]
            } else {
                Vec::new()
            },
        }
    }

    fn with_plugins() -> App {
        let mut app = installed();
        app.plugins = Plugins::Loaded(vec![
            row("simhub", true, false),
            row("crewchief", false, false),
            row("lsu-bash", true, true),
        ]);
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.screen(), &Screen::Plugins);
        app
    }

    #[test]
    fn home_steers_to_install_when_nothing_is_installed() {
        let mut app = App::new(Facts {
            lsu: true,
            location: "no install yet".to_owned(),
            ..Facts::default()
        });
        let rows = screen(&app, 80, 24);
        assert!(rows[0].starts_with(" lsu-tui  Home") && rows[0].ends_with("no install yet"));
        assert_eq!(rows[2], " Install");
        assert!(rows.iter().any(|r| r.contains("Start here")));
        assert!(rows[23].contains("q/Esc quit") && rows[23].contains("? keys"));

        assert_eq!(
            press(&mut app, KeyCode::Enter),
            Some(Request::Run(Action::Install))
        );

        press(&mut app, KeyCode::Down);
        assert_eq!(press(&mut app, KeyCode::Enter), None);
        assert_eq!(app.screen(), &Screen::Home);
        assert!(screen(&app, 80, 24)
            .iter()
            .any(|r| r.contains("Nothing is installed yet")));
    }

    #[test]
    fn work_that_calls_lsu_is_refused_without_it() {
        let mut app = App::new(Facts {
            installed: true,
            ..Facts::default()
        });
        assert!(screen(&app, 80, 24)
            .iter()
            .any(|r| r.contains("lsu program was not found")));
        assert_eq!(press(&mut app, KeyCode::Enter), None);

        // Tools that neither write launchers nor run plugins still work.
        typed(&mut app, "jj");
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.screen(), &Screen::Tools);
        assert_eq!(
            press(&mut app, KeyCode::Enter),
            Some(Request::Run(Action::WineProgram(
                vec!["winecfg".to_owned()]
            )))
        );
        press(&mut app, KeyCode::End);
        typed(&mut app, "kkk");
        assert_eq!(press(&mut app, KeyCode::Enter), None);
    }

    #[test]
    fn every_tool_is_reachable() {
        let mut app = installed();
        typed(&mut app, "jj");
        press(&mut app, KeyCode::Enter);
        let mut seen = Vec::new();
        for _ in 0..tools().len() {
            match press(&mut app, KeyCode::Enter) {
                Some(Request::Run(action)) => seen.push(action),
                other => panic!("{other:?}"),
            }
            press(&mut app, KeyCode::Down);
        }
        let all: Vec<Action> = tools().into_iter().map(|(_, action)| action).collect();
        assert_eq!(seen, all);
        assert!(all.contains(&Action::Migrate) && all.contains(&Action::HidrawRemove));
    }

    #[test]
    fn plugin_list_shows_programs_then_libraries() {
        let mut app = installed();
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Enter);
        assert!(app.wants_plugins());
        app.plugins = Plugins::Loading;
        assert!(!app.wants_plugins());
        assert!(screen(&app, 80, 24)[2].contains("Loading the plugin list"));
        assert_eq!(typed(&mut app, "s"), None);

        let app = with_plugins();
        let rows = screen(&app, 80, 24);
        assert_eq!(rows[2], " ID            NAME                       STATE");
        assert_eq!(
            rows[3],
            " simhub        Name                       1.0, up to date"
        );
        assert_eq!(
            rows[4],
            " crewchief     Name                       not installed"
        );
        assert_eq!(
            rows[6],
            " LIBRARY       BRANCH OR TAG              NEEDED BY"
        );
        assert!(rows[7].starts_with(" lsu-bash      v1"));
        assert!(rows[21].contains("simhub: 1.0, up to date"));
    }

    #[test]
    fn plugin_list_keys_ask_for_the_matching_command() {
        let mut app = with_plugins();
        let run = |request| match request {
            Some(Request::Run(action)) => action,
            other => panic!("{other:?}"),
        };

        assert_eq!(typed(&mut app, "a"), None);
        assert_eq!(
            run(typed(&mut app, "u")),
            Action::PluginUpdate {
                name: Some("simhub".to_owned())
            }
        );
        assert_eq!(
            run(typed(&mut app, "r")),
            Action::PluginRemove {
                name: "simhub".to_owned(),
                label: "simhub".to_owned()
            }
        );
        assert_eq!(
            run(typed(&mut app, "U")),
            Action::PluginUpdate { name: None }
        );
        assert_eq!(run(typed(&mut app, "s")), Action::PluginAddSource);

        press(&mut app, KeyCode::Down);
        assert_eq!(typed(&mut app, "u"), None);
        assert_eq!(
            run(press(&mut app, KeyCode::Enter)),
            Action::PluginAdd {
                name: "crewchief".to_owned()
            }
        );

        typed(&mut app, "g");
        assert!(app.wants_plugins());
    }

    #[test]
    fn a_plugin_opens_its_actions() {
        let mut app = with_plugins();
        press(&mut app, KeyCode::Enter);
        let rows = screen(&app, 80, 24);
        assert!(rows[0].contains("Plugins > Name"));
        assert_eq!(
            &rows[2..7],
            [
                " status",
                " hello",
                " Update",
                " Move to another branch or tag...",
                " Remove..."
            ]
        );

        press(&mut app, KeyCode::Down);
        let request = typed(&mut app, "e");
        assert_eq!(
            request,
            Some(Request::Run(Action::PluginDo {
                name: "simhub".to_owned(),
                action: "hello".to_owned(),
                ask_args: true,
            }))
        );
        // Only a plugin's own actions take arguments.
        press(&mut app, KeyCode::Down);
        assert_eq!(typed(&mut app, "e"), None);

        app.plugins_changed();
        assert_eq!(app.screen(), &Screen::Plugins);
        assert!(app.wants_plugins());
    }

    #[test]
    fn a_library_can_only_be_updated_or_removed() {
        let mut app = with_plugins();
        press(&mut app, KeyCode::End);
        press(&mut app, KeyCode::Enter);
        let rows = screen(&app, 80, 24);
        assert_eq!(&rows[2..5], [" Update", " Remove...", ""]);
    }

    #[test]
    fn back_and_quit_work_from_every_screen() {
        for open in ["j\n", "jj\n", "jjj\n"] {
            let mut app = with_plugins();
            typed(&mut app, "q");
            assert_eq!(app.screen(), &Screen::Home);
            app.home = 0;
            for c in open.chars() {
                match c {
                    '\n' => press(&mut app, KeyCode::Enter),
                    c => press(&mut app, KeyCode::Char(c)),
                };
            }
            assert_ne!(app.screen(), &Screen::Home, "{open:?}");
            assert_eq!(press(&mut app, KeyCode::Esc), None);
            assert_eq!(app.screen(), &Screen::Home);
            assert_eq!(press(&mut app, KeyCode::Esc), Some(Request::Quit));
        }
        let mut app = installed();
        press(&mut app, KeyCode::End);
        assert_eq!(press(&mut app, KeyCode::Enter), Some(Request::Quit));
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(app.key(ctrl_c), Some(Request::Quit));
    }

    #[test]
    fn the_last_log_opens_once_there_is_one() {
        let mut app = installed();
        assert_eq!(typed(&mut app, "l"), None);
        app.has_log = true;
        assert_eq!(typed(&mut app, "l"), Some(Request::OpenLog));
        app.open_log();
        app.open_log();
        app.close_log();
        assert_eq!(app.screen(), &Screen::Home);
    }

    #[test]
    fn help_lists_the_keys_and_any_key_closes_it() {
        let mut app = with_plugins();
        typed(&mut app, "?");
        let rows = screen(&app, 80, 24);
        assert!(rows
            .iter()
            .any(|r| r.contains("s        add from a source")));
        assert!(rows.iter().any(|r| r.contains("Ctrl-C   quit")));
        assert_eq!(typed(&mut app, "q"), None);
        assert_eq!(app.screen(), &Screen::Plugins);
        assert!(!screen(&app, 80, 24)
            .iter()
            .any(|r| r.contains("Any key closes")));
    }

    #[test]
    fn everything_fits_in_80_by_24() {
        let mut app = with_plugins();
        let hints = screen(&app, 80, 24)[23].clone();
        assert!(
            hints.contains("q/Esc back") && hints.contains("? keys"),
            "{hints}"
        );
        assert!(hints.chars().count() <= 80);

        typed(&mut app, "q");
        typed(&mut app, "j");
        press(&mut app, KeyCode::Enter);
        let rows = screen(&app, 80, 24);
        assert!(rows.iter().any(|r| r.contains("Update lsu")));
        assert!(rows.iter().all(|r| r.chars().count() <= 80));

        // A small terminal still draws, with the cursor's entry in view.
        press(&mut app, KeyCode::End);
        let rows = screen(&app, 30, 8);
        assert!(rows.iter().any(|r| r.contains("Update lsu")));
    }
}
