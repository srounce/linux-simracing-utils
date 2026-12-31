//! The window in other languages: all its text comes from the catalogue, and
//! app.slint holds none of its own.

use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::anyhow;
use lsu_core::frontend::{Cancelled, Frontend, Question};
use lsu_core::i18n::pseudo;
use lsu_core::plugins::{NeedsForce, Row, Status};
use lsu_core::stop::Stop;

use crate::bridge::{lock, Bridge, Event, Kind, Prompt, Replies, Sink};
use crate::jobs::{self, Action, Env};
use crate::{model, stop_prompt, texts, Finish};

/// What a string in app.slint may be: a file, a font and the product names.
const NOT_TEXT: [&str; 6] = [
    "",
    "std-widgets.slint",
    "monospace",
    "linux-simracing-utils",
    "Wine",
    "Winecarte",
];

/// The words of `text` that the pseudo language did not mark.
fn untranslated(text: &str) -> Vec<String> {
    let mut text = text.to_owned();
    // Marked text goes, the innermost first.
    while let Some(end) = text.find('»') {
        let start = text[..end].rfind('«');
        let start = start.unwrap_or_else(|| panic!("a mark that closes nothing in {text}"));
        text.replace_range(start..end + '»'.len_utf8(), "");
    }
    assert!(!text.contains('«'), "a mark that is not closed in {text}");
    text.split(|c: char| !c.is_ascii_alphabetic())
        .filter(|word| word.len() > 1)
        .map(str::to_owned)
        .collect()
}

#[track_caller]
fn assert_translated(what: &str, text: &str) {
    assert!(text.contains('«'), "{what}: {text}");
    let left = untranslated(text);
    assert!(left.is_empty(), "{what}: {left:?} in {text}");
}

/// Every text of a question's dialog that the window words.
#[track_caller]
fn assert_prompt_translated(what: &str, prompt: &Prompt) {
    assert_translated(what, &prompt.text);
    if !prompt.detail.is_empty() {
        assert_translated(what, &prompt.detail);
    }
    if let Kind::Confirm { yes, no, .. } = &prompt.kind {
        assert_translated(what, yes);
        if !no.is_empty() {
            assert_translated(what, no);
        }
    }
}

/// The strings of a value as `{:?}` prints it.
fn strings(debug: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = debug;
    while let Some(at) = rest.find(": \"") {
        rest = &rest[at + 3..];
        let end = rest.find("\",").or_else(|| rest.find("\" }")).unwrap();
        found.push(rest[..end].to_owned());
        rest = &rest[end..];
    }
    found
}

/// The string literals of a .slint source with what stands before each on
/// its line. Comments are left out.
fn literals(source: &str) -> Vec<(&str, &str)> {
    let mut found = Vec::new();
    for line in source.lines() {
        let mut from = 0;
        while let Some(open) = line[from..].find('"').map(|at| from + at) {
            if line[from..open].contains("//") {
                break;
            }
            let mut close = open + 1;
            while !line[close..].starts_with('"') {
                close += if line[close..].starts_with('\\') {
                    2
                } else {
                    1
                };
            }
            found.push((&line[open + 1..close], &line[..open]));
            from = close + 1;
        }
    }
    found
}

fn slint_sources() -> Vec<(String, String)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
    let mut sources = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "slint") {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            sources.push((name, std::fs::read_to_string(&path).unwrap()));
        }
    }
    sources
}

/// The fields of the `Texts` struct of app.slint.
fn text_fields(source: &str) -> Vec<&str> {
    let body = source.split("export struct Texts {").nth(1).unwrap();
    let body = body.split('}').next().unwrap();
    body.lines()
        .filter_map(|line| line.trim().strip_suffix(": string,"))
        .collect()
}

#[test]
fn the_slint_files_hold_no_text() {
    let sources = slint_sources();
    assert!(sources.iter().any(|(name, _)| name == "app.slint"));
    for (name, source) in &sources {
        for (literal, before) in literals(source) {
            // What a tool's button sends is an id for `tool` in main.rs.
            let id = before.ends_with("root.tool(");
            assert!(
                id || NOT_TEXT.contains(&literal),
                "{name} holds the text {literal:?}. Add it to `Texts` and word it in texts.rs."
            );
        }
    }
}

#[test]
fn a_string_in_a_slint_file_is_found() {
    let source = "Text { text: \"Hello\" + \": \" + root.x; } // \"not this\"\n\
                  title: \"a \\\" b\"; root.tool(\"winecfg\");";
    let found: Vec<&str> = literals(source).into_iter().map(|(text, _)| text).collect();
    assert_eq!(found, ["Hello", ": ", "a \\\" b", "winecfg"]);
}

#[test]
fn every_text_of_the_window_is_translated_and_used() {
    let source = include_str!("../ui/app.slint");
    let fields = text_fields(source);
    assert!(fields.len() > 60, "{fields:?}");
    for field in &fields {
        let used = source
            .split(&format!("Tr.t.{field}"))
            .skip(1)
            .any(|after| !after.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '-'));
        assert!(used, "app.slint never shows {field}");
    }

    let english = strings(&format!("{:?}", texts::texts()));
    assert_eq!(english.len(), fields.len());
    assert!(english.contains(&"Add from URL or path...".to_owned()));

    let texts = strings(&format!("{:?}", pseudo::with(texts::texts)));
    assert_eq!(texts.len(), fields.len());
    for (field, text) in fields.iter().zip(&texts) {
        assert!(
            text.starts_with('«') && text.ends_with('»'),
            "{field}: {text}"
        );
        assert_eq!(untranslated(text), [""; 0], "{field}");
    }
}

#[test]
fn how_a_job_stands_is_translated() {
    assert_eq!(texts::job_result(0, false), "");
    assert_eq!(texts::job_result(3, false), "Finished with errors");
    assert_eq!(texts::job_result(1, true), "Stopping...");
    assert_eq!(texts::status(0, false, "", true), "Ready");
    assert_eq!(texts::status(0, false, "", false), "lsu not found");
    assert_eq!(
        texts::status(2, false, "Update lsu", true),
        "Update lsu: Done"
    );
    assert_eq!(
        texts::status(1, true, "Update lsu", true),
        "Update lsu: Stopping..."
    );
    assert_eq!(texts::notice(true), "");
    assert!(texts::notice(false).starts_with("lsu not found next to lsu-gui"));

    pseudo::with(|| {
        for state in 1..=7 {
            assert_translated("a state", texts::job_result(state, false));
            assert_translated("a state", &texts::status(state, false, "«Job»", true));
        }
        assert_eq!(texts::job_result(1, true), "«Stopping...»");
        assert_eq!(texts::status(4, false, "«Job»", true), "««Job»: «Failed»»");
        assert_translated("ready", &texts::status(0, false, "", true));
        assert_translated("no lsu", &texts::status(0, false, "", false));
        assert_translated("no lsu", texts::notice(false));

        for label in [texts::ok(), texts::cancel(false), texts::cancel(true)] {
            assert_translated("a button", label);
        }
        assert_prompt_translated("stop", &stop_prompt(false, "«Job»"));
        assert_prompt_translated("stop and quit", &stop_prompt(true, "«Job»"));

        let cancel = || Err(anyhow::Error::from(Cancelled));
        let ends = [
            Finish::of(Ok(Ok(Some(true))), false),
            Finish::of(Ok(Ok(Some(false))), false),
            Finish::of(Ok(Ok(None)), false),
            Finish::of(Ok(cancel()), true),
            Finish::of(Ok(cancel()), false),
            Finish::of(Err(Box::new("boom")), false),
        ];
        for end in ends {
            assert_translated("the last line", &end.text);
        }
        // An error is worded by what failed.
        assert_eq!(
            Finish::of(Ok(Err(anyhow!("no disk"))), false).text,
            "no disk"
        );
    });
}

fn actions() -> Vec<Action> {
    let name = || "demo@example.org/demo".to_owned();
    vec![
        Action::Install,
        Action::PluginAdd { name: name() },
        Action::PluginAddSource {
            source: None,
            link: None,
        },
        Action::PluginAddSource {
            source: Some("/srv/demo".to_owned()),
            link: None,
        },
        Action::PluginUpdate { name: Some(name()) },
        Action::PluginUpdate { name: None },
        Action::PluginMove {
            base: name(),
            reference: None,
        },
        Action::PluginRemove {
            name: name(),
            label: "Demo".to_owned(),
            confirmed: false,
        },
        Action::AppStart {
            name: "SimHub".to_owned(),
        },
        Action::WineProgram(vec!["notepad".to_owned()]),
        Action::WineCommand,
        Action::StopWineserver { confirmed: false },
        Action::HidrawList,
        Action::HidrawAdd {
            vid: None,
            pid: None,
        },
        Action::HidrawAdd {
            vid: Some("1209".to_owned()),
            pid: None,
        },
        Action::HidrawRemove,
        Action::FixLaunchers,
        Action::Migrate,
        Action::SelfUpdate { check: true },
        Action::SelfUpdate { check: false },
    ]
}

#[test]
fn job_titles_and_the_questions_before_a_job_are_translated() {
    let act = Action::PluginDo {
        name: "demo@example.org/demo".to_owned(),
        action: "ask".to_owned(),
        args: None,
    };
    pseudo::with(|| {
        let mut asked = 0;
        for action in actions() {
            let what = format!("{action:?}");
            assert_translated(&what, &action.title());
            if let Some(prompt) = jobs::question(&action) {
                assert_prompt_translated(&what, &prompt);
                asked += 1;
            }
        }
        assert_eq!(asked, 8);

        // A plugin names its own actions.
        assert_eq!(act.title(), "demo: ask");
        let prompt = jobs::question(&act).unwrap();
        assert_eq!(prompt.text, "«Arguments for ask»");
    });
}

/// Keeps what a job asks, and answers like a window that is gone.
struct Asked(Arc<Mutex<Vec<Prompt>>>, Replies);

impl Sink for Asked {
    fn send(&self, event: Event) {
        if let Event::Prompt(prompt) = event {
            lock(&self.0).push(prompt);
            self.1.abandon();
        }
    }
}

fn bridge() -> (Bridge<Asked>, Arc<Mutex<Vec<Prompt>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let replies = Replies::default();
    let sink = Asked(Arc::clone(&asked), replies.clone());
    (Bridge::new(sink, replies, Stop::new()), asked)
}

#[test]
fn the_buttons_of_a_jobs_questions_are_translated() {
    pseudo::with(|| {
        let (ui, asked) = bridge();
        ui.confirm(Question::new("«Keep it?»"), true).unwrap();
        assert_prompt_translated("yes or no", &lock(&asked)[0]);
        assert!(matches!(
            &lock(&asked)[0].kind,
            Kind::Confirm { yes, no, .. } if yes == "«Yes»" && no == "«No»"
        ));

        // A remove that other plugins stand in the way of, and then fails.
        let (ui, asked) = bridge();
        let outcome = jobs::remove(&ui, "Demo", |_force| {
            let warned = Question::new("«Remove all listed plugins?»").warning("«b needs a.»");
            ui.confirm(warned, false)?;
            let why = "«It stays installed.»".to_owned();
            let with_advice = why.clone();
            Err(NeedsForce { why, with_advice }.into())
        });
        assert_eq!(outcome.unwrap(), Some(false));
        let asked = lock(&asked);
        assert_eq!(asked.len(), 2);
        assert!(matches!(
            &asked[0].kind,
            Kind::Confirm { yes, no, .. } if yes == "«Remove all»" && no.is_empty()
        ));
        assert_prompt_translated("remove anyway", &asked[1]);
        assert_eq!(
            asked[1].detail,
            "«It stays installed.»\n«Installed files require manual removal.»"
        );
    });
}

#[test]
fn the_headings_of_the_plugin_list_are_translated() {
    let row = |id: &str, status: Status| Row {
        id: id.to_owned(),
        label: "SimHub".to_owned(),
        status,
        tags: Vec::new(),
        name: id.to_owned(),
        base: id.to_owned(),
        actions: Vec::new(),
    };
    let rows = [
        row("simhub", Status::NotInstalled),
        row(
            "lsu-bash",
            Status::LibraryUnused {
                origin: "1.0".to_owned(),
            },
        ),
    ];
    let shown = pseudo::with(|| model::shown(&rows));
    let headings: Vec<&str> = shown
        .iter()
        .filter(|line| line.row.is_none())
        .map(|line| &*line.label)
        .collect();
    assert_eq!(headings, ["«Programs»", "«Libraries»"]);
    for line in shown.iter().filter(|line| line.row.is_some()) {
        assert_translated("a plugin's state", &line.state);
    }
}

#[test]
fn what_is_known_about_the_install_is_translated_and_its_variables_are_not() {
    let dir = tempfile::tempdir().unwrap();
    let env = Env {
        target: Arc::new(Mutex::new(Some(dir.path().join("sims")))),
        plugin_index: None,
        unattended: false,
        debug: false,
    };
    let english = jobs::facts(&env);
    assert_eq!(english.layout, "Portable, everything in one directory");
    assert_eq!(english.details[0].0, "Settings");

    let facts = pseudo::with(|| jobs::facts(&env));
    assert_eq!(facts.layout, "«Portable, everything in one directory»");
    assert_eq!(facts.wine, "«not installed»");
    assert_eq!(facts.winecarte, "«not installed»");
    // A path is not text.
    assert_eq!(facts.folder, english.folder);
    let names: Vec<&str> = facts.details.iter().map(|(name, _)| &**name).collect();
    assert_eq!(names[..3], ["«Settings»", "lsu", "lsu-gui"]);
    assert_eq!(facts.details[0].1, english.details[0].1);
    assert!(
        facts.details[1].1.starts_with('«'),
        "{:?}",
        facts.details[1]
    );
    // The environment is as a program reads it.
    assert!(facts.details.len() > 3);
    assert_eq!(facts.details[2..], english.details[2..]);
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
