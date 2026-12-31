//! The menus: which screen is up, where the cursor is, and what a key asks
//! for. Nothing here does the work or touches a real terminal.

use std::cell::Cell;

use lsu_core::plugins::{Row, Status as PluginStatus};
use lsu_core::{text, tr};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};
use ratatui::Frame;

use crate::theme::{self, key, Hint, Role, Status};
use crate::view::{centred, clean, window_start, wrap};

/// The sidebar shows from this many columns up, and is this wide.
const SIDEBAR_FROM: u16 = 100;
const SIDEBAR_WIDTH: u16 = 30;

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
    /// An app of the prefix, by the name it is listed under.
    AppStart {
        name: String,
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
    /// Which language the programs use, which is asked for.
    Language,
}

impl Action {
    pub fn title(&self) -> String {
        // A full identity is too long for a title bar, its id says enough.
        let id = |name: &str| name.split('@').next().unwrap_or(name).to_owned();
        let fixed = |title: &str| title.to_owned();
        match self {
            // A job title names the job that is running, at the top of its log.
            Action::Install => fixed(tr!("job title" => "Install or update")),
            Action::PluginAdd { name } => tr!("job title" => "Add {name}", name),
            Action::PluginAddSource => fixed(tr!("job title" => "Add plugin from URL or path")),
            Action::PluginUpdate { name: Some(name) } => {
                tr!("job title" => "Update {name}", name = id(name))
            }
            Action::PluginUpdate { name: None } => fixed(tr!("job title" => "Update all plugins")),
            Action::PluginMove { base } => {
                tr!("job title" => "Switch {name} to another branch or tag", name = id(base))
            }
            Action::PluginRemove { label, .. } => tr!("job title" => "Remove {name}", name = label),
            Action::PluginDo { name, action, .. } => format!("{}: {action}", id(name)),
            Action::AppStart { name } => tr!("job title" => "Start {name}", name),
            Action::WineProgram(args) => {
                tr!("job title" => "Start {name}", name = args.join(" "))
            }
            Action::WineCommand => fixed(tr!("job title" => "Run Wine command")),
            Action::StopWineserver => fixed(tr!("job title" => "Stop wineserver")),
            Action::HidrawList => fixed(tr!("job title" => "List hidraw devices")),
            Action::HidrawAdd => fixed(tr!("job title" => "Add hidraw device")),
            Action::HidrawRemove => fixed(tr!("job title" => "Remove hidraw device")),
            Action::FixLaunchers => fixed(tr!("job title" => "Repair desktop launchers")),
            Action::Migrate => fixed(tr!("job title" => "Migrate to XDG directories")),
            Action::SelfUpdate { check: true } => fixed(tr!("job title" => "Check for updates")),
            Action::SelfUpdate { check: false } => fixed(tr!("job title" => "Update lsu")),
            Action::Language => fixed(language()),
        }
    }

    fn needs_install(&self) -> bool {
        !matches!(
            self,
            Action::Install | Action::Migrate | Action::SelfUpdate { .. } | Action::Language
        )
    }

    /// Whether it writes launchers, runs plugins or starts winehub, all of
    /// which call lsu.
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
                | Action::AppStart { .. }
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
    Apps,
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
    pub lsu_on_path: bool,
    /// Where the install is, or will go.
    pub folder: String,
    /// How the install is laid out, in a few words.
    pub layout: String,
    /// Versions, empty when not installed.
    pub wine: String,
    pub winecarte: String,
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
    Apps,
    Tools,
    Details,
    Log,
    Quit,
}

const HOME: [HomeItem; 7] = [
    HomeItem::Install,
    HomeItem::Plugins,
    HomeItem::Apps,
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

fn no_install() -> &'static str {
    tr!("Nothing is installed yet. Select Install on the Overview screen.")
}

fn no_lsu() -> &'static str {
    tr!("lsu not found next to lsu-tui or on PATH. Install, plugins and launcher repair require lsu.")
}

fn no_apps() -> &'static str {
    tr!("No apps found. Add programs on the Plugins screen.")
}

fn no_job() -> &'static str {
    tr!("No job has run yet.")
}

/// The name of the row that holds the directory lsu is installed in.
pub fn install_directory() -> &'static str {
    // A field is the name in front of a value, as in "Install directory  /opt/lsu".
    tr!("field" => "Install directory")
}

/// What stands in for the version of a part that is not installed.
pub fn not_installed() -> &'static str {
    // A value is what stands beside the name of a field. This one stands
    // where the version of Wine or Winecarte would be.
    tr!("value" => "not installed")
}

/// What stands in for the path of lsu when it is missing.
pub fn not_found() -> &'static str {
    // Said of the lsu program, where its path would be.
    tr!("value" => "not found")
}

/// The name of the setting that picks the language, and of its question.
pub fn language() -> &'static str {
    // The name of the setting whose values are the languages lsu can use.
    tr!("field" => "Language")
}

fn tools() -> Vec<(Entry, Action)> {
    let tool = |label: &str, detail: &str, action: Action| (Entry::new(label, detail), action);
    vec![
        tool(
            // An entry of a menu. One that ends in "..." asks a question first.
            tr!("menu" => "Wine configuration"),
            tr!("Run winecfg in the Wine prefix."),
            Action::WineProgram(vec!["winecfg".to_owned()]),
        ),
        tool(
            tr!("menu" => "Registry editor"),
            tr!("Run regedit in the Wine prefix."),
            Action::WineProgram(vec!["regedit".to_owned()]),
        ),
        tool(
            tr!("menu" => "Run Wine command..."),
            tr!("Run a command with the bundled Wine."),
            Action::WineCommand,
        ),
        tool(
            tr!("menu" => "Stop wineserver..."),
            tr!("Stop all programs running in the Wine prefix."),
            Action::StopWineserver,
        ),
        tool(
            tr!("menu" => "List hidraw devices"),
            tr!("List the USB devices that Wine reads through hidraw instead of SDL."),
            Action::HidrawList,
        ),
        tool(
            tr!("menu" => "Add hidraw device..."),
            tr!("Add a device by vendor and product ID. The change takes effect when wineserver next starts."),
            Action::HidrawAdd,
        ),
        tool(
            tr!("menu" => "Remove hidraw device..."),
            tr!("Remove a device from the hidraw list."),
            Action::HidrawRemove,
        ),
        tool(
            tr!("menu" => "Repair desktop launchers"),
            tr!("Create missing launchers and update existing ones to use the bundled Wine."),
            Action::FixLaunchers,
        ),
        tool(
            tr!("menu" => "Migrate to XDG directories..."),
            tr!("Move a portable install into the XDG directories."),
            Action::Migrate,
        ),
        tool(
            tr!("menu" => "Check for updates"),
            tr!("Compare the installed version with the latest release."),
            Action::SelfUpdate { check: true },
        ),
        tool(
            tr!("menu" => "Update lsu"),
            tr!("Update lsu, lsu-tui and lsu-gui to the latest release."),
            Action::SelfUpdate { check: false },
        ),
        tool(
            tr!("menu" => "Language..."),
            tr!("Set the language of lsu, lsu-tui and lsu-gui."),
            Action::Language,
        ),
    ]
}

fn plugin_items(row: &Row) -> Vec<(Entry, PluginItem)> {
    let mut items = Vec::new();
    if !row.installed() {
        items.push((
            Entry::new(
                tr!("menu" => "Add"),
                tr!("Download the plugin and run the install step."),
            ),
            PluginItem::Add,
        ));
        return items;
    }
    for (name, what) in &row.actions {
        items.push((Entry::new(name, what), PluginItem::Do(name.clone())));
    }
    items.push((
        Entry::new(
            tr!("menu" => "Update"),
            tr!("Download the plugin again and rerun the install step."),
        ),
        PluginItem::Update,
    ));
    if !row.library() {
        items.push((
            Entry::new(
                tr!("menu" => "Switch branch or tag..."),
                tr!("Switch to another branch or tag of the plugin's git repository."),
            ),
            PluginItem::Move,
        ));
    }
    items.push((
        Entry::new(
            tr!("menu" => "Remove..."),
            tr!("Run the plugin's remove step, then remove the plugin files."),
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

/// Breaks a value that is mostly paths into rows of `width` columns, after
/// a slash or at a space, so no folder name is cut in two.
fn wrap_value(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut rows = Vec::new();
    let mut rest = text;
    while theme::width(rest) > width {
        let mut fits = 0;
        let mut at = None;
        let mut used = 0;
        let mut before = ' ';
        for (i, c) in rest.char_indices() {
            let w = theme::width(c.encode_utf8(&mut [0; 4]));
            if used + w > width {
                break;
            }
            used += w;
            fits = i + c.len_utf8();
            // The slash a path starts with stays with the path.
            let starts_path = c == '/' && matches!(before, ' ' | '"' | '\'');
            if (c == '/' || c == ' ') && i > 0 && !starts_path {
                at = Some(fits);
            }
            before = c;
        }
        // A name longer than a row is cut where the row ends.
        let cut = at.unwrap_or(fits).max(1);
        rows.push(rest[..cut].trim_end().to_owned());
        rest = rest[cut..].trim_start();
    }
    rows.push(rest.to_owned());
    rows
}

pub struct App {
    /// The screens that are open, the last one on top. Never empty.
    stack: Vec<Screen>,
    home: usize,
    list: usize,
    item: usize,
    tool: usize,
    app: usize,
    /// The names of the prefix's apps, `None` until read or when out of date.
    apps: Option<Vec<String>>,
    pub plugins: Plugins,
    pub facts: Facts,
    /// A line for the user about the last key, gone on the next one.
    notice: Option<String>,
    help: bool,
    /// An action has run, so there is a log to show again.
    pub has_log: bool,
    /// Rows the details screen is scrolled down by, and the most it can be,
    /// which is only known once it has been drawn.
    details: usize,
    details_most: Cell<usize>,
}

impl App {
    pub fn new(facts: Facts) -> Self {
        Self {
            stack: vec![Screen::Home],
            home: 0,
            list: 0,
            item: 0,
            tool: 0,
            app: 0,
            apps: None,
            plugins: Plugins::Unloaded,
            facts,
            notice: None,
            help: false,
            has_log: false,
            details: 0,
            details_most: Cell::new(0),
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

    /// Whether the app list should be read now.
    pub fn wants_apps(&self) -> bool {
        self.apps.is_none() && self.screen() == &Screen::Apps
    }

    pub fn set_apps(&mut self, names: Vec<String>) {
        self.app = self.app.min(names.len().saturating_sub(1));
        self.apps = Some(names);
    }

    /// The app list is stale, as after an action that may have saved shortcuts.
    pub fn apps_changed(&mut self) {
        self.apps = None;
    }

    fn app_names(&self) -> &[String] {
        self.apps.as_deref().unwrap_or_default()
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
            self.set_notice(no_install());
            None
        } else if action.needs_lsu() && !self.facts.lsu {
            self.set_notice(no_lsu());
            None
        } else {
            Some(Request::Run(action))
        }
    }

    fn home_entry(&self, item: HomeItem) -> Entry {
        let needs_install = |mut entry: Entry| {
            if !self.facts.installed {
                entry.off = Some(no_install().to_owned());
            }
            entry
        };
        match item {
            HomeItem::Install if self.facts.installed => Entry::new(
                tr!("menu" => "Install or update"),
                tr!("Update Wine, the Wine prefix and Winecarte, then all installed plugins."),
            ),
            HomeItem::Install => Entry::new(
                tr!("menu" => "Install"),
                tr!("Install Wine, the Wine prefix and Winecarte."),
            ),
            HomeItem::Plugins => needs_install(Entry::new(
                tr!("menu" => "Plugins"),
                tr!("Add, update and remove programs such as SimHub, and run plugin actions."),
            )),
            HomeItem::Apps => needs_install(Entry::new(
                tr!("menu" => "Apps"),
                tr!("Start programs in the Wine prefix with winehub."),
            )),
            HomeItem::Tools => Entry::new(
                tr!("menu" => "Tools"),
                tr!("Wine tools, wineserver, hidraw devices, desktop launchers, migration and lsu updates."),
            ),
            HomeItem::Details => Entry::new(
                tr!("menu" => "Install details"),
                tr!("Install paths, versions and environment."),
            ),
            HomeItem::Log => {
                let mut entry = Entry::new(
                    tr!("menu" => "Last log"),
                    tr!("Output of the last job."),
                );
                if !self.has_log {
                    entry.off = Some(no_job().to_owned());
                }
                entry
            }
            HomeItem::Quit => Entry::new(tr!("menu" => "Quit"), ""),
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
            KeyCode::Enter if row.installed() => {
                self.item = 0;
                self.stack.push(Screen::Plugin(row));
                return None;
            }
            KeyCode::Enter | KeyCode::Char('a') if !row.installed() => PluginItem::Add,
            KeyCode::Char('a') => {
                self.set_notice(&tr!("{id} is already installed.", id = row.id));
                return None;
            }
            KeyCode::Char('u' | 'r') if !row.installed() => {
                let notice = tr!("{id} is not installed. Press a to add it.", id = row.id);
                self.set_notice(&notice);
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
                self.set_notice(no_job());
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
                    HomeItem::Apps => {
                        self.apps = None;
                        self.stack.push(Screen::Apps);
                    }
                    HomeItem::Tools => self.stack.push(Screen::Tools),
                    HomeItem::Details => {
                        self.details = 0;
                        self.stack.push(Screen::Details);
                    }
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
            Screen::Apps => {
                if key.code == KeyCode::Char('g') {
                    self.apps = None;
                    return None;
                }
                let len = self.app_names().len();
                if step(&mut self.app, len, key.code) || key.code != KeyCode::Enter {
                    return None;
                }
                let name = self.app_names().get(self.app)?.clone();
                self.gate(Action::AppStart { name })
            }
            Screen::Tools => {
                let mut tools = tools();
                if step(&mut self.tool, tools.len(), key.code) || key.code != KeyCode::Enter {
                    return None;
                }
                let (_, action) = tools.swap_remove(self.tool);
                self.gate(action)
            }
            Screen::Details => {
                let page = 8;
                self.details = match key.code {
                    KeyCode::Up | KeyCode::Char('k') => self.details.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') => self.details + 1,
                    KeyCode::PageUp => self.details.saturating_sub(page),
                    KeyCode::PageDown => self.details + page,
                    KeyCode::Home => 0,
                    KeyCode::End => usize::MAX,
                    _ => self.details,
                }
                .min(self.details_most.get());
                None
            }
            Screen::Log => None,
        }
    }

    fn crumbs(&self) -> Vec<String> {
        let one = |text: &str| vec![text.to_owned()];
        let plugins = tr!("heading" => "Plugins");
        match self.screen() {
            // A heading names a screen or a part of one. This is the first screen.
            Screen::Home => one(tr!("heading" => "Overview")),
            Screen::Plugins => one(plugins),
            Screen::Plugin(row) if row.library() => {
                vec![plugins.to_owned(), format!("{} {}", row.id, row.label)]
            }
            Screen::Plugin(row) => vec![plugins.to_owned(), row.label.clone()],
            Screen::Apps => one(tr!("heading" => "Apps")),
            Screen::Tools => one(tr!("heading" => "Tools")),
            Screen::Details => one(tr!("heading" => "Install details")),
            Screen::Log => one(tr!("heading" => "Log")),
        }
    }

    /// The keys of the screen that is up, each with what it does. The footer
    /// shows as many as fit and `?` shows them all.
    fn keys(&self) -> Vec<Hint> {
        let letter = str::to_owned;
        let moves = (key::up_down(), tr!("key hint" => "move"));
        // Read the list again.
        let reload = (letter("g"), tr!("key hint" => "reload"));
        let mut keys = match self.screen() {
            Screen::Home | Screen::Tools => {
                vec![moves, (key::enter(), tr!("key hint" => "select"))]
            }
            Screen::Plugins => vec![
                moves,
                (key::enter(), tr!("key hint" => "open")),
                (letter("a"), tr!("key hint" => "add")),
                (letter("s"), tr!("key hint" => "add from URL or path")),
                (letter("u"), tr!("key hint" => "update")),
                (letter("U"), tr!("key hint" => "update all")),
                (letter("r"), tr!("key hint" => "remove")),
                reload,
            ],
            Screen::Plugin(_) => vec![
                moves,
                (key::enter(), tr!("key hint" => "run")),
                (letter("e"), tr!("key hint" => "run with arguments")),
            ],
            Screen::Apps => vec![moves, (key::enter(), tr!("key hint" => "start")), reload],
            Screen::Details => vec![(key::up_down(), tr!("key hint" => "scroll"))],
            Screen::Log => Vec::new(),
        };
        let back = if self.stack.len() > 1 {
            tr!("key hint" => "back")
        } else {
            tr!("key hint" => "quit")
        };
        keys.extend([
            (format!("q/{}", key::esc()), back),
            (letter("l"), tr!("key hint" => "last log")),
            // Show the list of keys.
            (letter("?"), tr!("key hint" => "keys")),
        ]);
        keys
    }

    /// Draws a menu. True when what the cursor's entry does is on screen in
    /// full beside it, so it need not be said again under the menu.
    fn draw_menu(
        frame: &mut Frame,
        area: Rect,
        title: &str,
        entries: &[Entry],
        cursor: usize,
    ) -> bool {
        let width = area.width as usize;
        // A screen too short for the title gives its rows to the entries.
        let titled = area.height >= 5;
        let height = (area.height as usize)
            .saturating_sub(if titled { 2 } else { 0 })
            .max(1);
        let start = window_start(cursor, entries.len(), height);
        // What each entry does sits beside it when there is room to say it.
        let label_width = entries.iter().map(|e| theme::width(&e.label)).max();
        let label_width = label_width.unwrap_or(0).min(width.saturating_sub(2));
        let detail_width = width.saturating_sub(2 + label_width + 3);
        let beside = detail_width >= 32;
        let mut lines = if titled {
            vec![theme::section(title, width), Line::default()]
        } else {
            Vec::new()
        };
        lines.extend(
            entries
                .iter()
                .enumerate()
                .skip(start)
                .take(height)
                .map(|(i, entry)| {
                    let on = i == cursor;
                    let style = match (on, entry.off.is_some()) {
                        (true, _) => theme::selected(),
                        (false, true) => theme::fg(Role::Faint),
                        (false, false) => theme::fg(Role::Text),
                    };
                    let label = theme::ellipsis(&clean(&entry.label), label_width);
                    let gap = label_width - theme::width(&label) + 3;
                    let mut spans = vec![theme::cursor(on), Span::styled(label, style)];
                    if beside {
                        let detail = theme::ellipsis(&clean(&entry.detail), detail_width);
                        let role = if on { Role::Muted } else { Role::Faint };
                        spans.push(Span::raw(" ".repeat(gap)));
                        spans.push(Span::styled(detail, theme::fg(role)));
                    }
                    Line::from(spans)
                }),
        );
        frame.render_widget(Paragraph::new(lines), area);
        beside
            && entries.get(cursor).is_some_and(|entry| {
                entry.off.is_none() && theme::width(&entry.detail) <= detail_width
            })
    }

    /// The mark that sums up a plugin's state.
    fn row_mark(status: &PluginStatus) -> Status {
        match status {
            PluginStatus::NotInstalled => Status::Off,
            PluginStatus::LibraryInUse { .. } | PluginStatus::LibraryUnused { .. } => {
                Status::Library
            }
            PluginStatus::FilesMissing => Status::Failed,
            PluginStatus::UpdateAvailable { .. } => Status::Attention,
            PluginStatus::Installed { .. }
            | PluginStatus::UpToDate { .. }
            | PluginStatus::NothingInstalled => Status::Good,
        }
    }

    fn draw_plugins(&self, frame: &mut Frame, area: Rect) {
        let width = area.width as usize;
        let message = match &self.plugins {
            Plugins::Unloaded | Plugins::Loading => Some(vec![
                Span::styled(format!("{} ", theme::spinner()), theme::fg(Role::Accent)),
                Span::styled(tr!("Loading plugins..."), theme::fg(Role::Muted)),
            ]),
            Plugins::Failed(why) => Some(vec![
                Span::styled("✗ ", theme::fg(Role::Error)),
                Span::styled(clean(why), theme::fg(Role::Error)),
            ]),
            Plugins::Loaded(rows) if rows.is_empty() => Some(vec![Span::styled(
                tr!("No plugins found. Press s to add one from a URL or path."),
                theme::fg(Role::Muted),
            )]),
            Plugins::Loaded(_) => None,
        };
        if let Some(spans) = message {
            let lines = vec![
                theme::section(tr!("heading" => "Plugins"), width),
                Line::default(),
                Line::from(spans),
            ];
            frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
            return;
        }

        let rows = self.rows();
        let column = |of: fn(&Row) -> &str, most: usize| {
            let widest = rows.iter().map(|row| theme::width(of(row))).max();
            widest.unwrap_or(0).clamp(8, most)
        };
        let id_width = column(|row| &row.id, 16);
        let label_width = column(|row| &row.label, 26);
        // Cursor, dot, two columns and the gaps between them.
        let state_width = width.saturating_sub(4 + id_width + 2 + label_width + 2);

        // Screen lines, each with the row it shows, if any.
        let mut lines: Vec<(Option<usize>, Line)> = Vec::new();
        for (i, row) in rows.iter().enumerate() {
            let first_library = row.library() && !rows[..i].iter().any(|r| r.library());
            if i == 0 || first_library {
                if i > 0 {
                    lines.push((None, Line::default()));
                }
                let title = if row.library() {
                    // The plugins that other plugins use and that start no program.
                    tr!("heading" => "Libraries")
                } else {
                    tr!("heading" => "Programs")
                };
                lines.push((None, theme::section(title, width)));
                lines.push((None, Line::default()));
            }
            let on = i == self.list;
            let name = match (on, row.installed()) {
                (true, _) => theme::selected(),
                (false, true) => theme::fg(Role::Text),
                (false, false) => theme::fg(Role::Muted),
            };
            let state = if row.installed() && !row.library() {
                theme::fg(Role::Soft)
            } else {
                theme::fg(Role::Muted)
            };
            let pad = |text: &str, to: usize| {
                let text = theme::ellipsis(&clean(text), to);
                let gap = to.saturating_sub(theme::width(&text));
                format!("{text}{}", " ".repeat(gap))
            };
            lines.push((
                Some(i),
                Line::from(vec![
                    theme::cursor(on),
                    theme::status(Self::row_mark(&row.status)),
                    Span::raw(" "),
                    Span::styled(pad(&row.id, id_width), name),
                    Span::raw("  "),
                    Span::styled(pad(&row.label, label_width), name),
                    Span::raw("  "),
                    Span::styled(theme::ellipsis(&clean(&row.state()), state_width), state),
                ]),
            ));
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
        let width = area.width as usize;
        let names = self
            .facts
            .details
            .iter()
            .map(|(name, _)| theme::width(name));
        let name_width = names.max().unwrap_or(0);
        let value_width = width.saturating_sub(name_width + 2).max(1);
        let title = tr!("heading" => "Install details");
        let mut lines = vec![theme::section(title, width), Line::default()];
        for (name, value) in &self.facts.details {
            for (i, row) in wrap_value(&clean(value), value_width)
                .into_iter()
                .enumerate()
            {
                let name = if i == 0 { name.as_str() } else { "" };
                let name = text::pad(name, name_width);
                lines.push(Line::from(vec![
                    Span::styled(format!("{name}  "), theme::fg(Role::Muted)),
                    Span::styled(row, theme::fg(Role::Text)),
                ]));
            }
        }
        // The last row says there is more when the list runs past the area.
        let height = area.height as usize;
        let most = lines.len().saturating_sub(height);
        self.details_most.set(most);
        let start = self.details.min(most);
        let mut shown: Vec<Line> = lines.into_iter().skip(start).take(height).collect();
        if start < most {
            if let Some(last) = shown.last_mut() {
                // Shown under a list that goes on below the screen.
                let more = tr!("status" => "more");
                *last = Line::styled(format!("↓ {more}"), theme::fg(Role::Faint));
            }
        }
        frame.render_widget(Paragraph::new(shown), area);
    }

    fn draw_help(&self, frame: &mut Frame, area: Rect) {
        let mut keys = self.keys();
        keys.push((key::ctrl('c'), tr!("key hint" => "quit")));
        let key_width = keys.iter().map(|(key, _)| theme::width(key)).max();
        let key_width = key_width.unwrap_or(0);
        let mut lines = vec![Line::default()];
        lines.extend(keys.iter().map(|(key, what)| {
            let gap = " ".repeat(key_width - theme::width(key) + 3);
            Line::from(vec![
                Span::styled(format!("{key}{gap}"), theme::bold(Role::Soft)),
                Span::styled((*what).to_owned(), theme::fg(Role::Muted)),
            ])
        }));
        lines.push(Line::default());
        lines.push(Line::styled(
            tr!("Press any key to close."),
            theme::fg(Role::Faint),
        ));
        // Wider than usual when a language needs the room. Four columns are
        // the border and the padding.
        let widest = lines.iter().map(Line::width).max().unwrap_or(0);
        let width = (widest + 4).clamp(46, usize::from(u16::MAX)) as u16;
        let popup = centred(area, width, lines.len() as u16 + 3);
        frame.render_widget(Clear, popup);
        // The title of the dialog that lists the keys of a screen.
        let title = tr!("dialog title" => "Keys");
        frame.render_widget(Paragraph::new(lines).block(theme::dialog(title)), popup);
        theme::tint_border(frame, popup);
    }

    /// The install at a glance, beside whatever the main pane shows.
    fn draw_sidebar(&self, frame: &mut Frame, area: Rect) {
        let width = area.width as usize;
        let facts = &self.facts;
        let pair = |name: &str, value: &str, role: Role| {
            let room = width.saturating_sub(11);
            Line::from(vec![
                Span::styled(format!("{name:<11}"), theme::fg(Role::Muted)),
                Span::styled(theme::ellipsis(value, room), theme::fg(role)),
            ])
        };
        let version = |value: &str| -> (String, Role) {
            if value.is_empty() {
                (not_installed().to_owned(), Role::Faint)
            } else {
                (value.to_owned(), Role::Text)
            }
        };

        let title = tr!("heading" => "Install");
        let mut lines = vec![theme::section(title, width), Line::default()];
        let folder = theme::short_path(&facts.folder);
        if facts.installed {
            for row in theme::path_rows(&folder, width) {
                lines.push(Line::styled(row, theme::fg(Role::Text)));
            }
            lines.push(Line::styled(facts.layout.clone(), theme::fg(Role::Muted)));
        } else {
            // Said of lsu as a whole, where the install directory would be named.
            let none = tr!("value" => "Not installed");
            lines.push(Line::from(vec![
                theme::status(Status::Off),
                Span::styled(format!(" {none}"), theme::fg(Role::Text)),
            ]));
            if !folder.is_empty() {
                lines.push(Line::styled(install_directory(), theme::fg(Role::Muted)));
                for row in theme::path_rows(&folder, width) {
                    lines.push(Line::styled(row, theme::fg(Role::Muted)));
                }
            }
        }

        lines.push(Line::default());
        lines.push(theme::section(tr!("heading" => "Versions"), width));
        lines.push(Line::default());
        let (wine, wine_role) = version(&facts.wine);
        let (winecarte, winecarte_role) = version(&facts.winecarte);
        lines.push(pair("Wine", &wine, wine_role));
        lines.push(pair("Winecarte", &winecarte, winecarte_role));
        lines.push(pair("lsu-tui", env!("CARGO_PKG_VERSION"), Role::Text));

        lines.push(Line::default());
        lines.push(theme::section("lsu", width));
        lines.push(Line::default());
        let (mark, text) = match (facts.lsu, facts.lsu_on_path) {
            // Said of the lsu program. PATH is the environment variable.
            (true, true) => (Status::Good, tr!("value" => "found, on PATH")),
            (true, false) => (Status::Good, tr!("value" => "found, not on PATH")),
            (false, _) => (Status::Failed, not_found()),
        };
        lines.push(Line::from(vec![
            theme::status(mark),
            Span::styled(format!(" {text}"), theme::fg(Role::Text)),
        ]));

        if let Plugins::Loaded(rows) = &self.plugins {
            let programs = rows.iter().filter(|row| !row.library());
            let installed = programs.clone().filter(|row| row.installed()).count();
            lines.push(Line::default());
            lines.push(theme::section(tr!("heading" => "Plugins"), width));
            lines.push(Line::default());
            lines.push(Line::styled(
                // How many of the plugins that install a program are installed.
                tr!(
                    "{installed} of {total} installed",
                    installed,
                    total = programs.count()
                ),
                theme::fg(Role::Text),
            ));
        }
        frame.render_widget(Paragraph::new(lines), area);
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
                .map(|row| format!("{}: {}", row.name, row.state()))
                .unwrap_or_default(),
            Screen::Plugin(row) => plugin_items(row)
                .into_iter()
                .nth(self.item)
                .map(|(entry, _)| of(entry))
                .unwrap_or_default(),
            Screen::Apps => match self.app_names().get(self.app) {
                Some(name) => tr!("Start {name} in the Wine prefix with winehub.", name),
                None if self.apps.is_some() => no_apps().to_owned(),
                None => String::new(),
            },
            Screen::Details | Screen::Log => String::new(),
        }
    }

    pub fn draw(&self, frame: &mut Frame) {
        let area = frame.area();
        // The gap under the header is the first thing a short screen loses.
        let gap = u16::from(area.height >= 12);
        let [header, _, page, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(gap),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .areas(area);

        let sidebar = area.width >= SIDEBAR_FROM;
        let note = if sidebar || !self.facts.installed {
            String::new()
        } else {
            theme::short_path(&self.facts.folder)
        };
        theme::header(frame, header, &self.crumbs(), &note);

        let page = page.inner(Margin::new(2.min(page.width / 8), 0));
        let [main, _, side] = Layout::horizontal([
            Constraint::Min(1),
            Constraint::Length(if sidebar { 4 } else { 0 }),
            Constraint::Length(if sidebar { SIDEBAR_WIDTH } else { 0 }),
        ])
        .areas(page);
        // Two lines about the cursor's entry, with a blank line each side
        // while the screen has the rows for them.
        let (info_height, info_pad) = match page.height {
            12.. => (4, 1),
            7..=11 => (2, 0),
            _ => (0, 0),
        };
        let [body, info] =
            Layout::vertical([Constraint::Min(1), Constraint::Length(info_height)]).areas(main);

        let said = match self.screen() {
            Screen::Home => {
                let entries: Vec<Entry> = HOME.iter().map(|item| self.home_entry(*item)).collect();
                Self::draw_menu(frame, body, tr!("heading" => "Menu"), &entries, self.home)
            }
            Screen::Plugins => {
                self.draw_plugins(frame, body);
                false
            }
            Screen::Plugin(row) => {
                let entries: Vec<Entry> = plugin_items(row).into_iter().map(|(e, _)| e).collect();
                let title = if row.library() {
                    format!("{} {}", row.id, row.label)
                } else {
                    format!("{} ({})", row.label, row.id)
                };
                Self::draw_menu(frame, body, &title, &entries, self.item)
            }
            Screen::Apps => {
                let entries: Vec<Entry> = self
                    .app_names()
                    .iter()
                    .map(|name| Entry::new(name, ""))
                    .collect();
                Self::draw_menu(frame, body, tr!("heading" => "Apps"), &entries, self.app);
                false
            }
            Screen::Tools => {
                let entries: Vec<Entry> = tools().into_iter().map(|(e, _)| e).collect();
                Self::draw_menu(frame, body, tr!("heading" => "Tools"), &entries, self.tool)
            }
            Screen::Details => {
                // Nothing is said under this screen, so it takes those rows.
                self.draw_details(frame, main);
                false
            }
            Screen::Log => false,
        };
        if sidebar {
            self.draw_sidebar(frame, side);
        }

        let (mark, text, role) = match &self.notice {
            Some(notice) => ("! ", notice.clone(), Role::Warn),
            None if !self.facts.lsu && self.screen() == &Screen::Home => {
                ("! ", no_lsu().to_owned(), Role::Warn)
            }
            None if said => ("", String::new(), Role::Muted),
            None => ("", self.detail(), Role::Muted),
        };
        let text_width = (info.width as usize).saturating_sub(theme::width(mark));
        let lines: Vec<Line> = wrap(&clean(&text), text_width)
            .into_iter()
            .take(2)
            .enumerate()
            .map(|(i, row)| {
                let lead = match (mark.is_empty(), i) {
                    (true, _) => "",
                    (false, 0) => mark,
                    (false, _) => "  ",
                };
                Line::from(vec![
                    Span::styled(lead, theme::bold(role)),
                    Span::styled(row, theme::fg(role)),
                ])
            })
            .collect();
        let [_, text_area, _] = Layout::vertical([
            Constraint::Length(info_pad),
            Constraint::Length(2),
            Constraint::Length(info_pad),
        ])
        .areas(info);
        frame.render_widget(Paragraph::new(lines), text_area);

        theme::footer(frame, footer, None, &self.keys(), 3);

        if self.help {
            self.draw_help(frame, page);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Mode;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use ratatui::style::Color;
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

    fn buffer(app: &App, width: u16, height: u16) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
        terminal.backend().buffer().clone()
    }

    fn screen(app: &App, width: u16, height: u16) -> Vec<String> {
        let buffer = buffer(app, width, height);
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

    /// The first row holding every one of `parts`.
    fn find<'a>(rows: &'a [String], parts: &[&str]) -> Option<&'a String> {
        rows.iter()
            .find(|row| parts.iter().all(|part| row.contains(part)))
    }

    fn installed() -> App {
        App::new(Facts {
            installed: true,
            lsu: true,
            lsu_on_path: true,
            folder: "/opt/lsu-install".to_owned(),
            layout: "Portable".to_owned(),
            wine: "sangria-11.19".to_owned(),
            winecarte: "v0.6.2".to_owned(),
            details: vec![("Install".to_owned(), "/home/u/x".to_owned())],
        })
    }

    fn row(id: &str, installed: bool, library: bool) -> Row {
        Row {
            id: id.to_owned(),
            label: if library { "v1" } else { "Name" }.to_owned(),
            status: match (installed, library) {
                (false, _) => PluginStatus::NotInstalled,
                (true, false) => PluginStatus::UpToDate {
                    version: "1.0".to_owned(),
                },
                (true, true) => PluginStatus::LibraryInUse {
                    plugins: vec!["pithouse".to_owned()],
                    by_user: false,
                    origin: "example.org/lib".to_owned(),
                },
            },
            tags: Vec::new(),
            name: id.to_owned(),
            base: id.to_owned(),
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
            ..Facts::default()
        });
        let rows = screen(&app, 80, 24);
        assert!(rows[0].contains("lsu-tui ▚▚") && rows[0].ends_with("┄ Overview"));
        assert!(find(&rows, &["▌ Install", "Install Wine, the Wine prefix"]).is_some());
        assert!(rows[23].contains("q/esc quit") && rows[23].contains("? keys"));

        assert_eq!(
            press(&mut app, KeyCode::Enter),
            Some(Request::Run(Action::Install))
        );

        press(&mut app, KeyCode::Down);
        assert_eq!(press(&mut app, KeyCode::Enter), None);
        assert_eq!(app.screen(), &Screen::Home);
        let rows = screen(&app, 80, 24);
        assert!(find(&rows, &["! Nothing is installed yet"]).is_some());
    }

    #[test]
    fn work_that_calls_lsu_is_refused_without_it() {
        let mut app = App::new(Facts {
            installed: true,
            ..Facts::default()
        });
        let rows = screen(&app, 80, 24);
        assert!(find(&rows, &["lsu not found"]).is_some());
        assert_eq!(press(&mut app, KeyCode::Enter), None);

        // Tools that neither write launchers nor run plugins still work.
        typed(&mut app, "jjj");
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
        typed(&mut app, "jjj");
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
    fn apps_are_listed_and_enter_starts_one() {
        let mut app = installed();
        let rows = screen(&app, 80, 24);
        let at = |label: &str| rows.iter().position(|row| row.contains(label)).unwrap();
        assert!(at("  Plugins") < at("  Apps") && at("  Apps") < at("  Tools"));

        typed(&mut app, "jj");
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.screen(), &Screen::Apps);
        assert!(app.wants_apps());
        app.set_apps(vec!["CrewChief".to_owned(), "SimHub".to_owned()]);
        assert!(!app.wants_apps());

        let rows = screen(&app, 80, 24);
        assert!(rows[0].contains("┄ Apps"));
        assert!(find(&rows, &["▌ CrewChief"]).is_some());
        assert!(find(&rows, &["  SimHub"]).is_some());
        assert!(find(&rows, &["Start CrewChief in the Wine prefix with winehub."]).is_some());
        assert!(rows[23].contains("enter start") && rows[23].contains("g reload"));

        press(&mut app, KeyCode::Down);
        let start = Action::AppStart {
            name: "SimHub".to_owned(),
        };
        assert_eq!(start.title(), "Start SimHub");
        assert_eq!(press(&mut app, KeyCode::Enter), Some(Request::Run(start)));

        // A shorter list keeps the cursor on an app.
        app.apps_changed();
        assert!(app.wants_apps());
        app.set_apps(vec!["SimHub".to_owned()]);
        assert!(find(&screen(&app, 80, 24), &["▌ SimHub"]).is_some());
        typed(&mut app, "g");
        assert!(app.wants_apps());
    }

    #[test]
    fn an_empty_app_list_points_at_plugins() {
        let mut app = installed();
        typed(&mut app, "jj");
        press(&mut app, KeyCode::Enter);
        app.set_apps(Vec::new());
        let rows = screen(&app, 80, 24);
        assert!(find(
            &rows,
            &["No apps found. Add programs on the Plugins screen."]
        )
        .is_some());
        assert_eq!(press(&mut app, KeyCode::Enter), None);
        assert_eq!(app.screen(), &Screen::Apps);
    }

    #[test]
    fn apps_need_an_install_and_lsu() {
        let mut app = App::new(Facts {
            lsu: true,
            ..Facts::default()
        });
        typed(&mut app, "jj");
        assert_eq!(press(&mut app, KeyCode::Enter), None);
        assert_eq!(app.screen(), &Screen::Home);

        let mut app = App::new(Facts {
            installed: true,
            ..Facts::default()
        });
        typed(&mut app, "jj");
        press(&mut app, KeyCode::Enter);
        app.set_apps(vec!["SimHub".to_owned()]);
        assert_eq!(press(&mut app, KeyCode::Enter), None);
        let rows = screen(&app, 80, 24);
        assert!(find(&rows, &["lsu not found"]).is_some());
    }

    #[test]
    fn plugin_list_shows_programs_then_libraries() {
        let mut app = installed();
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Enter);
        assert!(app.wants_plugins());
        app.plugins = Plugins::Loading;
        assert!(!app.wants_plugins());
        let rows = screen(&app, 80, 24);
        assert!(find(&rows, &["Loading plugins"]).is_some());
        assert_eq!(typed(&mut app, "s"), None);

        let app = with_plugins();
        let rows = screen(&app, 80, 24);
        let at = |parts: &[&str]| {
            let found = find(&rows, parts).unwrap_or_else(|| panic!("{parts:?} in {rows:#?}"));
            rows.iter().position(|row| row == found).unwrap()
        };
        let programs = at(&["Programs ─"]);
        let simhub = at(&["▌ ● simhub", "Name", "1.0, up to date"]);
        let crewchief = at(&["  ○ crewchief", "Name", "not installed"]);
        let libraries = at(&["Libraries ─"]);
        let library = at(&["▪ lsu-bash", "v1"]);
        assert!(programs < simhub && simhub < crewchief);
        assert!(crewchief < libraries && libraries < library);
        assert!(find(&rows, &["simhub: 1.0, up to date"]).is_some());
    }

    #[test]
    fn the_status_decides_the_mark() {
        let s = |text: &str| text.to_owned();
        let cases = [
            (PluginStatus::NotInstalled, Status::Off),
            (PluginStatus::Installed { version: s("1") }, Status::Good),
            (PluginStatus::UpToDate { version: s("1") }, Status::Good),
            (
                PluginStatus::UpdateAvailable {
                    installed: s("1"),
                    available: s("2"),
                },
                Status::Attention,
            ),
            (PluginStatus::NothingInstalled, Status::Good),
            (PluginStatus::FilesMissing, Status::Failed),
            (
                PluginStatus::LibraryInUse {
                    plugins: vec![s("a")],
                    by_user: false,
                    origin: s("example.org/lib"),
                },
                Status::Library,
            ),
            (
                PluginStatus::LibraryUnused {
                    origin: s("example.org/lib"),
                },
                Status::Library,
            ),
        ];
        for (status, mark) in cases {
            assert_eq!(App::row_mark(&status), mark, "{}", status.text());
        }
    }

    #[test]
    fn a_long_state_is_cut_with_an_ellipsis() {
        let mut app = with_plugins();
        let mut library = row("lsu-bash", true, true);
        library.status = PluginStatus::LibraryInUse {
            plugins: vec!["pithouse".to_owned()],
            by_user: false,
            origin: "github.com/SimRacingOnLinux/lsu-lib-bash and more".to_owned(),
        };
        app.plugins = Plugins::Loaded(vec![row("simhub", true, false), library]);
        let rows = screen(&app, 80, 24);
        let line = find(&rows, &["lsu-bash", "for pithouse"]).unwrap();
        assert!(line.ends_with('…'), "{line}");
        assert!(line.chars().count() <= 78);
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
        assert!(rows[0].ends_with("Plugins › Name  /opt/lsu-install"));
        let labels = [
            "▌ status",
            "  hello",
            "  Update",
            "  Switch branch or tag...",
            "  Remove...",
        ];
        let first = rows.iter().position(|row| row.contains(labels[0])).unwrap();
        for (row, label) in rows[first..].iter().zip(labels) {
            assert!(row.contains(label), "{row}");
        }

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
        assert!(find(&rows, &["▌ Update"]).is_some());
        assert!(find(&rows, &["  Remove..."]).is_some());
        assert!(find(&rows, &["Move to another"]).is_none());
    }

    #[test]
    fn back_and_quit_work_from_every_screen() {
        for open in ["j\n", "jj\n", "jjj\n", "jjjj\n"] {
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
        assert!(find(&rows, &["╭ Keys ─"]).is_some());
        assert!(find(&rows, &["s        add from URL or path"]).is_some());
        assert!(find(&rows, &["ctrl+c   quit"]).is_some());
        assert_eq!(typed(&mut app, "q"), None);
        assert_eq!(app.screen(), &Screen::Plugins);
        let rows = screen(&app, 80, 24);
        assert!(find(&rows, &["Any key closes"]).is_none());
    }

    #[test]
    fn the_sidebar_shows_the_install_when_there_is_room() {
        let app = with_plugins();
        let wide = screen(&app, 110, 30);
        assert!(find(&wide, &["Programs ─", "Install ─"]).is_some());
        assert!(find(&wide, &["/opt/lsu-install"]).is_some());
        assert!(find(&wide, &["Wine", "sangria-11.19"]).is_some());
        assert!(find(&wide, &["● found, on PATH"]).is_some());
        assert!(find(&wide, &["1 of 2 installed"]).is_some());
        // The folder is in the sidebar, so the header leaves it out.
        assert!(wide[0].ends_with("┄ Plugins"));

        let narrow = screen(&app, 80, 24);
        assert!(find(&narrow, &["Versions"]).is_none());
        assert!(narrow[0].ends_with("Plugins  /opt/lsu-install"));

        let none = App::new(Facts {
            lsu: false,
            folder: "/opt/new".to_owned(),
            ..Facts::default()
        });
        let wide = screen(&none, 110, 30);
        assert!(find(&wide, &["○ Not installed"]).is_some());
        assert!(find(&wide, &["Install directory"]).is_some());
        assert!(find(&wide, &["/opt/new"]).is_some());
        assert!(find(&wide, &["Wine", "not installed"]).is_some());
        assert!(find(&wide, &["✗ not found"]).is_some());
    }

    #[test]
    fn a_long_path_wraps_after_a_slash() {
        assert_eq!(wrap_value("/opt/lsu", 20), ["/opt/lsu"]);
        assert_eq!(
            wrap_value(
                "/home/u/.local/share/linux-simracing-utils/var/lsu.conf",
                30
            ),
            [
                "/home/u/.local/share/",
                "linux-simracing-utils/var/",
                "lsu.conf"
            ]
        );
        assert_eq!(
            wrap_value("\"/opt/lsu\" --target-dir \"/opt/x\"", 16),
            ["\"/opt/lsu\"", "--target-dir", "\"/opt/x\""]
        );
        assert_eq!(wrap_value("abcdefghij", 4), ["abcd", "efgh", "ij"]);
    }

    #[test]
    fn colour_follows_the_mode_and_plain_has_none() {
        let app = with_plugins();
        let colours = |buffer: &Buffer| -> Vec<Color> {
            buffer
                .content()
                .iter()
                .flat_map(|cell| [cell.fg, cell.bg])
                .filter(|colour| *colour != Color::Reset)
                .collect()
        };

        theme::set_test_mode(Mode::True);
        let seen = colours(&buffer(&app, 110, 30));
        assert!(seen.contains(&Color::Rgb(0xF5, 0x3D, 0xD0)));
        assert!(seen.iter().all(|c| matches!(c, Color::Rgb(..))));

        theme::set_test_mode(Mode::Indexed);
        let seen = colours(&buffer(&app, 110, 30));
        assert!(seen.contains(&Color::Indexed(200)));
        assert!(seen.iter().all(|c| matches!(c, Color::Indexed(_))));

        theme::set_test_mode(Mode::Basic);
        let seen = colours(&buffer(&app, 110, 30));
        assert!(seen.contains(&Color::Magenta) && seen.contains(&Color::Cyan));
        assert!(!seen
            .iter()
            .any(|c| matches!(c, Color::Rgb(..) | Color::Indexed(_))));

        theme::set_test_mode(Mode::Plain);
        assert!(colours(&buffer(&app, 110, 30)).is_empty());
        // The cursor's row is still marked without colour.
        let rows = screen(&app, 110, 30);
        assert!(find(&rows, &["▌ ● simhub"]).is_some());
    }

    #[test]
    fn everything_fits_in_80_by_24() {
        let mut app = with_plugins();
        let hints = screen(&app, 80, 24)[23].clone();
        assert!(
            hints.contains("q/esc back") && hints.contains("? keys"),
            "{hints}"
        );
        assert!(hints.chars().count() <= 80);

        typed(&mut app, "q");
        typed(&mut app, "jj");
        press(&mut app, KeyCode::Enter);
        let rows = screen(&app, 80, 24);
        assert!(find(&rows, &["Update lsu"]).is_some());
        assert!(rows.iter().all(|r| r.chars().count() <= 80));

        // A small terminal still draws, with the cursor's entry in view.
        press(&mut app, KeyCode::End);
        let rows = screen(&app, 30, 8);
        assert!(find(&rows, &["▌ Language..."]).is_some(), "{rows:#?}");
        for (w, h) in [(1, 1), (3, 2), (10, 3), (200, 4)] {
            screen(&app, w, h);
        }
    }

    #[test]
    fn install_details_scroll_when_they_do_not_fit() {
        let mut app = installed();
        app.facts.details = (0..30)
            .map(|i| (format!("NAME_{i}"), format!("value {i}")))
            .collect();
        for _ in 0..4 {
            press(&mut app, KeyCode::Down);
        }
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.screen(), &Screen::Details);

        let rows = screen(&app, 80, 16);
        assert!(find(&rows, &["NAME_0", "value 0"]).is_some());
        assert!(find(&rows, &["NAME_29"]).is_none());
        assert!(find(&rows, &["↓ more"]).is_some());
        assert!(rows[15].contains("↑/↓ scroll"));

        press(&mut app, KeyCode::End);
        let rows = screen(&app, 80, 16);
        assert!(find(&rows, &["NAME_29", "value 29"]).is_some());
        assert!(find(&rows, &["NAME_0 "]).is_none());
        assert!(find(&rows, &["↓ more"]).is_none());

        // Scrolling stops at both ends.
        press(&mut app, KeyCode::Down);
        assert_eq!(screen(&app, 80, 16), rows);
        press(&mut app, KeyCode::Home);
        press(&mut app, KeyCode::Up);
        assert!(find(&screen(&app, 80, 16), &["NAME_0", "value 0"]).is_some());
    }
}
