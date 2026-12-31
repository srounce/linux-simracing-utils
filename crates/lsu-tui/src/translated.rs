//! The screens in other languages: all their text comes from the catalogue,
//! a language's own letters answer a question, and columns stay in line.

use std::sync::{Arc, Mutex};

use lsu_core::frontend::{Level, SelectItem, SummaryRow};
use lsu_core::i18n::{pseudo, with_catalogue, Catalogue};
use lsu_core::plugins::{Row, Status as PluginStatus};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Frame, Terminal};

use crate::app::{install_directory, language, Action, App, Facts, Plugins, Screen};
use crate::jobs::{self, Env};
use crate::view::{Answer, Outcome, Prompt, State};

/// Wide enough for the sidebar, and for a sentence beside a menu entry.
const WIDTH: u16 = 200;
const HEIGHT: u16 = 50;

/// Text the screens show as it is given to them, in any language.
const FIXED: [&str; 12] = [
    "lsu",
    "tui",
    "Wine",
    "Winecarte",
    "sangria",
    "srv",
    "sims",
    "simhub",
    "crewchief",
    "bash",
    "SimHub",
    "ping",
];

fn press(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn buffer(width: u16, height: u16, draw: impl FnOnce(&mut Frame)) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(draw).unwrap();
    terminal.backend().buffer().clone()
}

/// The screen `draw` paints, as rows of text.
fn rows(draw: impl FnOnce(&mut Frame)) -> Vec<String> {
    let buffer = buffer(WIDTH, HEIGHT, draw);
    (0..HEIGHT)
        .map(|y| (0..WIDTH).map(|x| buffer[(x, y)].symbol()).collect())
        .collect()
}

/// The column of `symbol` in each row that shows it.
fn columns(symbol: &str, draw: impl FnOnce(&mut Frame)) -> Vec<u16> {
    let buffer = buffer(80, 24, draw);
    (0..24)
        .filter_map(|y| (0..80).find(|x| buffer[(*x, y)].symbol() == symbol))
        .collect()
}

/// The words on screen that the pseudo language did not mark, `FIXED` aside.
fn untranslated(rows: &[String]) -> Vec<String> {
    let mut text = rows.join("\n");
    // Marked text goes, the innermost first, then what an ellipsis cut short.
    while let Some(end) = text.find('»') {
        let start = text[..end].rfind('«');
        let start = start.unwrap_or_else(|| panic!("a mark that closes nothing in:\n{text}"));
        text.replace_range(start..end + '»'.len_utf8(), "");
    }
    while let Some(start) = text.find('«') {
        let cut = text[start..].find(['…', '\n']);
        let cut = cut.filter(|cut| text[start + cut..].starts_with('…'));
        let cut = cut.unwrap_or_else(|| panic!("a mark that is not closed in:\n{text}"));
        text.replace_range(start..start + cut + '…'.len_utf8(), "");
    }
    text.split(|c: char| !c.is_ascii_alphabetic())
        .filter(|word| word.len() > 1 && !FIXED.contains(word))
        .map(str::to_owned)
        .collect()
}

#[track_caller]
fn assert_translated(what: &str, rows: &[String]) {
    assert!(
        rows.iter().any(|row| row.contains('«')),
        "{what}: {rows:#?}"
    );
    let left = untranslated(rows);
    assert!(left.is_empty(), "{what}: {left:?} in {rows:#?}");
}

fn facts(installed: bool) -> Facts {
    Facts {
        installed,
        lsu: installed,
        lsu_on_path: false,
        folder: "/srv/sims".to_owned(),
        // As `jobs::facts` words them in the pseudo language.
        layout: "«Portable»".to_owned(),
        wine: if installed { "sangria-11.19" } else { "" }.to_owned(),
        winecarte: String::new(),
        details: vec![
            ("«Install directory»".to_owned(), "/srv/sims".to_owned()),
            ("Wine".to_owned(), "sangria-11.19".to_owned()),
        ],
    }
}

fn plugin(id: &str, status: PluginStatus) -> Row {
    let installed = status != PluginStatus::NotInstalled;
    Row {
        id: id.to_owned(),
        label: "SimHub".to_owned(),
        status,
        tags: Vec::new(),
        name: id.to_owned(),
        base: id.to_owned(),
        actions: if installed {
            vec![("ping".to_owned(), "«Pings»".to_owned())]
        } else {
            Vec::new()
        },
    }
}

fn plugins() -> Vec<Row> {
    let version = || "1.0".to_owned();
    vec![
        plugin("simhub", PluginStatus::UpToDate { version: version() }),
        plugin("crewchief", PluginStatus::NotInstalled),
        plugin(
            "lsu-bash",
            PluginStatus::LibraryInUse {
                plugins: vec!["simhub".to_owned()],
                by_user: false,
                origin: "1.0".to_owned(),
            },
        ),
    ]
}

/// Opens the entry `down` rows under the first one of the home menu.
fn open(app: &mut App, down: usize) {
    while app.screen() != &Screen::Home {
        app.key(press(KeyCode::Esc));
    }
    app.key(press(KeyCode::Home));
    for _ in 0..down {
        app.key(press(KeyCode::Down));
    }
    app.key(press(KeyCode::Enter));
}

#[test]
fn the_menus_show_no_text_that_is_not_translated() {
    pseudo::with(|| {
        let shown = |app: &App| rows(|frame| app.draw(frame));

        let mut app = App::new(facts(false));
        assert_translated("nothing installed", &shown(&app));
        app.key(press(KeyCode::Down));
        app.key(press(KeyCode::Enter));
        assert_translated("an entry that is off", &shown(&app));

        let mut app = App::new(facts(true));
        assert_translated("home", &shown(&app));
        app.key(press(KeyCode::Char('l')));
        assert_translated("no log yet", &shown(&app));
        app.key(press(KeyCode::Char('?')));
        assert_translated("the keys of home", &shown(&app));
        app.key(press(KeyCode::Esc));

        open(&mut app, 1);
        assert_eq!(app.screen(), &Screen::Plugins);
        app.plugins = Plugins::Loading;
        assert_translated("plugins loading", &shown(&app));
        app.plugins = Plugins::Loaded(Vec::new());
        assert_translated("no plugins", &shown(&app));
        app.plugins = Plugins::Loaded(plugins());
        assert_translated("plugins", &shown(&app));
        app.key(press(KeyCode::Char('a')));
        assert_translated("already installed", &shown(&app));
        app.key(press(KeyCode::Down));
        app.key(press(KeyCode::Char('u')));
        assert_translated("not installed", &shown(&app));
        app.key(press(KeyCode::Char('?')));
        assert_translated("the keys of plugins", &shown(&app));
        app.key(press(KeyCode::Esc));

        app.key(press(KeyCode::Home));
        app.key(press(KeyCode::Enter));
        assert!(matches!(app.screen(), Screen::Plugin(_)));
        for _ in 0..4 {
            assert_translated("one plugin", &shown(&app));
            app.key(press(KeyCode::Down));
        }

        open(&mut app, 2);
        assert_eq!(app.screen(), &Screen::Apps);
        app.set_apps(Vec::new());
        assert_translated("no apps", &shown(&app));
        app.set_apps(vec!["SimHub".to_owned()]);
        assert_translated("apps", &shown(&app));

        open(&mut app, 3);
        assert_eq!(app.screen(), &Screen::Tools);
        for _ in 0..12 {
            assert_translated("tools", &shown(&app));
            app.key(press(KeyCode::Down));
        }
        let last = shown(&app).join("\n");
        assert!(last.contains("«Language...»"), "{last}");
        assert!(
            last.contains("«Set the language of lsu, lsu-tui and lsu-gui.»"),
            "{last}"
        );

        open(&mut app, 4);
        assert_eq!(app.screen(), &Screen::Details);
        assert_translated("details", &shown(&app));
    });
}

#[test]
fn the_language_list_and_what_it_says_are_translated() {
    let dir = tempfile::tempdir().unwrap();
    let picker = jobs::picker_in(dir.path());
    pseudo::with(|| {
        assert_eq!(Action::Language.title(), "«Language»");
        // A language is listed under its own name in every language.
        assert_eq!(picker.entries(), ["«System default»", "English"]);

        let mut state = State::titled(&Action::Language.title());
        state.set_prompt(Prompt::Choose {
            title: language().to_owned(),
            options: vec![picker.entries().swap_remove(0)],
            cursor: 0,
        });
        assert_translated("the list", &rows(|frame| state.draw(frame)));

        let mut app = App::new(facts(true));
        open(&mut app, 3);
        app.set_notice(&picker.pick(1, "lsu-tui").unwrap().unwrap());
        assert_translated("the line", &rows(|frame| app.draw(frame)));
    });
}

#[test]
fn the_log_screen_shows_no_text_that_is_not_translated() {
    pseudo::with(|| {
        let shown = |state: &mut State| rows(|frame| state.draw(frame));
        let said = |text: &str| text.to_owned();

        let mut state = State::default();
        assert_translated("working", &shown(&mut state));
        state.set_progress("«Downloading»", Some(2), None);
        assert_translated("a step", &shown(&mut state));
        for line in 0..100 {
            state.push(Some(Level::Info), &line.to_string());
        }
        shown(&mut state);
        state.key(press(KeyCode::PageUp));
        assert_translated("scrolled", &shown(&mut state));
        state.key(press(KeyCode::Char('s')));
        assert_translated("stopping", &shown(&mut state));
        state.key(press(KeyCode::Esc));

        let prompts = [
            Prompt::Confirm {
                question: said("«Add it?»"),
                detail: String::new(),
                yes: true,
            },
            Prompt::Choose {
                title: said("«Which?»"),
                options: vec![said("«One»"), said("«Other»")],
                cursor: 0,
            },
            Prompt::Input {
                prompt: said("«Where?»"),
                default: said("/srv/sims"),
                value: String::new(),
            },
            Prompt::Select {
                title: said("«Which?»"),
                items: vec![SelectItem {
                    label: said("SimHub"),
                    status: said("«installed»"),
                    description: said("«About it»"),
                }],
                selected: vec![true],
                cursor: 0,
            },
        ];
        for prompt in prompts {
            let mut state = State::titled("«Job»");
            state.set_prompt(prompt);
            assert_translated("a question", &shown(&mut state));
        }

        let mut state = State::titled("«Job»");
        state.set_summary(&[SummaryRow {
            name: said("Wine"),
            text: said("«installed»"),
            level: Level::Success,
        }]);
        for worked in [Some(true), Some(false), None] {
            state.finish(worked);
            assert_translated("the end", &shown(&mut state));
        }
        state.finish_stopped();
        assert_translated("stopped", &shown(&mut state));
    });
}

#[test]
fn what_is_known_about_the_install_is_translated_and_its_variables_are_not() {
    let dir = tempfile::tempdir().unwrap();
    let env = Env {
        target: Arc::new(Mutex::new(Some(dir.path().join("sims")))),
        plugin_index: None,
        unattended: false,
        debug: false,
        language: jobs::picker_in(dir.path()),
        notice: Arc::default(),
    };
    let english = jobs::facts(&env);
    assert_eq!(english.layout, "Portable");
    assert_eq!(english.details[0].0, "Install directory");

    let facts = pseudo::with(|| jobs::facts(&env));
    assert_eq!(facts.layout, "«Portable»");
    let names: Vec<&str> = facts.details.iter().map(|(name, _)| &**name).collect();
    assert_eq!(
        names[..7],
        [
            "«Install directory»",
            "«Layout»",
            "«Settings»",
            "Wine",
            "Winecarte",
            "lsu",
            "lsu-tui"
        ]
    );
    let folder = dir.path().join("sims");
    assert_eq!(
        facts.details[0].1,
        format!("«{} (not installed)»", folder.display())
    );
    assert_eq!(
        facts.details[1].1,
        "«Portable, everything in one directory»"
    );
    assert_eq!(facts.details[3].1, "«not installed»");
    // The settings file and the environment are as a program reads them.
    assert_eq!(facts.details[2].1, english.details[2].1);
    assert!(facts.details.len() > 7);
    assert_eq!(facts.details[7..], english.details[7..]);
}

/// A made-up language that answers with j and x.
fn xx() -> &'static Catalogue {
    let text = "msgctxt \"answer letter\"\nmsgid \"y\"\nmsgstr \"j\"\n\
                msgctxt \"answer letter\"\nmsgid \"n\"\nmsgstr \"x\"\n\
                msgctxt \"key hint\"\nmsgid \"yes\"\nmsgstr \"xyes\"\n\
                msgctxt \"key hint\"\nmsgid \"no\"\nmsgstr \"xno\"\n\
                msgctxt \"key\"\nmsgid \"esc\"\nmsgstr \"xesc\"\n\
                msgctxt \"key\"\nmsgid \"ctrl+{letter}\"\nmsgstr \"xtrl+{letter}\"\n\
                msgctxt \"field\"\nmsgid \"Install directory\"\nmsgstr \"安装目录\"\n";
    Box::leak(Box::new(Catalogue::parse(text).unwrap()))
}

#[test]
fn a_language_answers_with_its_own_letters_and_with_y_and_n() {
    let confirm = || Prompt::Confirm {
        question: "Add it?".to_owned(),
        detail: String::new(),
        yes: false,
    };
    let answers = |letters: &str| -> Vec<Option<Outcome>> {
        let answer = |letter| {
            let mut state = State::default();
            state.set_prompt(confirm());
            state.key(press(KeyCode::Char(letter)))
        };
        letters.chars().map(answer).collect()
    };
    let yes = || Some(Outcome::Answer(Answer::Bool(true)));
    let no = || Some(Outcome::Answer(Answer::Bool(false)));

    with_catalogue(xx(), || {
        assert_eq!(
            answers("jJxXyYnNt"),
            [yes(), yes(), no(), no(), yes(), yes(), no(), no(), None]
        );

        let mut state = State::default();
        state.set_prompt(confirm());
        let footer = rows(|frame| state.draw(frame)).pop().unwrap();
        assert!(footer.contains("j xyes • x xno"), "{footer}");
        assert!(footer.contains("xesc "), "{footer}");

        // The question that stops a job takes the same letters.
        let mut state = State::default();
        state.key(press(KeyCode::Char('s')));
        assert_eq!(state.key(press(KeyCode::Char('x'))), None);
        state.key(press(KeyCode::Char('s')));
        assert_eq!(state.key(press(KeyCode::Char('j'))), Some(Outcome::Stop));
    });

    assert_eq!(answers("jxyN"), [None, None, yes(), no()]);
}

#[test]
fn a_key_is_renamed_and_a_command_letter_is_not() {
    with_catalogue(xx(), || {
        let mut app = App::new(facts(true));
        open(&mut app, 1);
        app.plugins = Plugins::Loaded(plugins());
        let footer = rows(|frame| app.draw(frame)).pop().unwrap();
        assert!(footer.contains("q/xesc back"), "{footer}");
        assert!(footer.contains("a add"), "{footer}");

        app.key(press(KeyCode::Char('?')));
        let help = rows(|frame| app.draw(frame)).join("\n");
        assert!(help.contains("xtrl+c"), "{help}");

        // The letters still do what they did.
        app.key(press(KeyCode::Esc));
        assert!(app.key(press(KeyCode::Char('u'))).is_some());
        assert_eq!(app.key(press(KeyCode::Char('q'))), None);
        assert_eq!(app.screen(), &Screen::Home);
    });
}

#[test]
fn columns_line_up_after_wide_characters() {
    with_catalogue(xx(), || {
        assert_eq!(install_directory(), "安装目录");
        let mut app = App::new(Facts {
            details: vec![
                (install_directory().to_owned(), "=a".to_owned()),
                ("Wine".to_owned(), "=b".to_owned()),
                ("größe".to_owned(), "=c".to_owned()),
            ],
            ..facts(true)
        });
        open(&mut app, 4);
        let values = columns("=", |frame| app.draw(frame));
        // Four wide characters and the gap of two columns, after the margin.
        assert_eq!(values, [12, 12, 12]);
    });

    let item = |label: &str| SelectItem {
        label: label.to_owned(),
        status: "=installed".to_owned(),
        description: String::new(),
    };
    let mut state = State::default();
    state.set_prompt(Prompt::Select {
        title: "Programs".to_owned(),
        items: vec![item("日本語のアプリ"), item("SimHub"), item("größe")],
        selected: vec![false; 3],
        cursor: 0,
    });
    let statuses = columns("=", |frame| state.draw(frame));
    assert_eq!(statuses.len(), 3);
    assert!(statuses.iter().all(|x| *x == statuses[0]), "{statuses:?}");

    let row = |name: &str| SummaryRow {
        name: name.to_owned(),
        text: "=done".to_owned(),
        level: Level::Success,
    };
    let mut state = State::default();
    state.set_summary(&[row("ワイン"), row("SimHub")]);
    let texts = columns("=", |frame| state.draw(frame));
    assert_eq!(texts.len(), 2);
    assert_eq!(texts[0], texts[1]);
}

/// The English help of every command, one file each.
const HELP: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/fixtures/help");

#[test]
fn the_english_help_is_unchanged() {
    let command = lsu_core::help::command::<crate::Args>();
    lsu_core::help::testing::assert_snapshots(&command, HELP.as_ref());
}

#[test]
fn every_help_text_is_translated() {
    let found = pseudo::with(|| {
        let command = lsu_core::help::command::<crate::Args>();
        lsu_core::help::testing::unmarked(&command, &[])
    });
    assert_eq!(found, Vec::<String>::new());
}
