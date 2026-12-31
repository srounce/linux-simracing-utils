use std::collections::HashMap;
use std::fs;

use super::*;
use crate::frontend::Cancelled;
use crate::layout::Layout;
use crate::plugins::{Row, Status, Tag};
use crate::settings::{conf_get, conf_set, Channel};
use crate::{launchers, session, text};

// Under another name, so that extraction leaves the sentences of the tests out.
use crate::tr as translate;

/// A made-up language with three plural forms: one, two to four, the rest.
const XX: &str = r#"
# A comment.
msgid ""
msgstr ""
"Language: xx\n"
"Content-Type: text/plain; charset=UTF-8\n"
"Plural-Forms: nplurals=3; plural=(n==1 ? 0 : n%10>=2 && n%10<=4 && (n%100<10 "
"|| n%100>=20) ? 1 : 2);\n"

msgctxt "language name"
msgid "English"
msgstr "Xxish"

msgid "Cancelled."
msgstr "Xancelled."

#. Reordered on purpose.
#: src/somewhere.rs:1
msgid "Moving {from} to {to}."
msgstr "To {to} goes {from}, {{braces}} stay."

msgid "{n} device removed."
msgid_plural "{n} devices removed."
msgstr[0] "one xevice gone"
msgstr[1] "{n} xevicy gone"
msgstr[2] "{n} xevic gone"

msgctxt "button"
msgid "Remove"
msgstr "Xremove"

msgctxt "heading"
msgid "Remove"
msgstr "Xremoval"

msgid ""
"A long "
"sentence.\n"
msgstr ""
"A \"quoted\" "
"xentence.\n"

#, fuzzy
msgid "Skipped."
msgstr "Not used while fuzzy."

msgid "Untranslated."
msgstr ""

#~ msgid "Obsolete."
#~ msgstr "Gone."
"#;

const XX_YY: &str = "msgid \"Cancelled.\"\nmsgstr \"Yancelled.\"\n";

fn leak(text: &str) -> &'static Catalogue {
    Box::leak(Box::new(Catalogue::parse(text).unwrap()))
}

fn xx() -> &'static Catalogue {
    leak(XX)
}

/// The language `load` picks from these variables, conf lines and files.
struct Case {
    dir: tempfile::TempDir,
    env: HashMap<&'static str, &'static str>,
    embedded: &'static [(&'static str, &'static str)],
}

impl Case {
    fn new(env: &[(&'static str, &'static str)]) -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            env: env.iter().copied().collect(),
            embedded: &[("xx", XX), ("xx_YY", XX_YY)],
        }
    }

    fn conf(self, language: &str) -> Self {
        conf_set(&self.dir.path().join("lsu.conf"), LANG_KEY, language).unwrap();
        self
    }

    fn file(self, code: &str, text: &str) -> Self {
        let dir = self.dir.path().join("po");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("{code}.po")), text).unwrap();
        self
    }

    fn with<T>(&self, f: impl FnOnce(&Sources) -> T) -> T {
        f(&Sources {
            env: &|key| self.env.get(key).map(|value| (*value).to_owned()),
            conf: self.dir.path().join("lsu.conf"),
            embedded: self.embedded,
            override_dir: self.dir.path().join("po"),
        })
    }

    fn load(&self) -> Loaded {
        self.with(|sources| sources.load())
    }

    fn language(&self) -> String {
        let loaded = self.load();
        assert_eq!(loaded.warnings, Vec::<String>::new());
        assert_eq!(loaded.catalogue.is_none(), loaded.language == "en");
        loaded.language
    }
}

#[test]
fn english_is_the_literal_when_no_language_is_loaded() {
    let (from, to, n) = ("a", "b", 3_usize);
    assert_eq!(translate!("Cancelled."), "Cancelled.");
    assert_eq!(translate!("button" => "Remove"), "Remove");
    assert_eq!(
        translate!("Moving {from} to {to}.", from = from, to = to),
        format!("Moving {from} to {to}.")
    );
    assert_eq!(
        translate!("heading" => "Moving {from}.", from = from),
        "Moving a."
    );
    assert_eq!(translate!("device" | "devices" % 1), "device");
    assert_eq!(translate!("device" | "devices" % 0), "devices");
    assert_eq!(
        translate!("ctx" => "device" | "devices" % 21_u64),
        "devices"
    );
    let removed = |n: usize| translate!("{n} device removed." | "{n} devices removed." % n, n = n);
    assert_eq!(removed(1), "1 device removed.");
    assert_eq!(removed(n), "3 devices removed.");
    assert_eq!(
        translate!("ctx" => "One device." | "{n} devices." % 1, n = 1),
        "One device."
    );
    // A value keeps its own formatting.
    let size = 1.25_f64;
    assert_eq!(
        translate!("{size} GiB", size = format_args!("{size:.1}")),
        "1.2 GiB"
    );
    assert_eq!(language_name(), "English");
}

#[test]
fn a_catalogue_translates_what_it_has() {
    with_catalogue(xx(), || {
        assert_eq!(translate!("Cancelled."), "Xancelled.");
        assert_eq!(translate!("A long sentence.\n"), "A \"quoted\" xentence.\n");
        assert_eq!(language_name(), "Xxish");
        // Missing, untranslated and fuzzy entries stay English.
        assert_eq!(translate!("Not in the catalogue."), "Not in the catalogue.");
        assert_eq!(translate!("Untranslated."), "Untranslated.");
        assert_eq!(translate!("Skipped."), "Skipped.");
        assert_eq!(translate!("Obsolete."), "Obsolete.");
        assert_eq!(translate!("Missing {name}.", name = "x"), "Missing x.");
        assert_eq!(
            translate!("{n} thing" | "{n} things" % 2, n = 2),
            "2 things"
        );
    });
    assert_eq!(translate!("Cancelled."), "Cancelled.");
}

#[test]
fn a_translation_reorders_named_values() {
    with_catalogue(xx(), || {
        assert_eq!(
            translate!("Moving {from} to {to}.", from = "a", to = "b"),
            "To b goes a, {braces} stay."
        );
    });
}

#[test]
fn fill_leaves_what_it_does_not_know() {
    let fill = |template| fill(template, &[("a", &1), ("b", &"two")]);
    assert_eq!(fill("{b} {a} {b}"), "two 1 two");
    assert_eq!(fill("{c} {a:>3} { a } {"), "{c} {a:>3} { a } {");
    assert_eq!(fill("{{a}} }} } {a}"), "{a} } } 1");
    assert_eq!(fill("é{a}ü"), "é1ü");
}

#[test]
fn the_plural_forms_header_picks_the_form() {
    with_catalogue(xx(), || {
        let removed =
            |n: u64| translate!("{n} device removed." | "{n} devices removed." % n, n = n);
        assert_eq!(removed(1), "one xevice gone");
        for n in [2, 3, 4, 22, 104] {
            assert_eq!(removed(n), format!("{n} xevicy gone"));
        }
        for n in [0, 5, 11, 12, 14, 20, 25, 100, 112] {
            assert_eq!(removed(n), format!("{n} xevic gone"));
        }
    });
}

#[test]
fn plural_rules_are_read_as_c() {
    let form = |rule: &str, n| {
        let text = format!(
            "msgid \"\"\nmsgstr \"Plural-Forms: {rule}\\n\"\n\nmsgid \"a\"\nmsgid_plural \"b\"\n\
             msgstr[0] \"0\"\nmsgstr[1] \"1\"\nmsgstr[2] \"2\"\nmsgstr[3] \"3\"\n"
        );
        let catalogue = Catalogue::parse(&text).unwrap();
        catalogue.get_plural(None, "a", n).map(str::to_owned)
    };
    let pick = |rule, n| form(rule, n).unwrap();
    assert_eq!(pick("nplurals=2; plural=(n != 1);", 1), "0");
    assert_eq!(pick("nplurals=2; plural=n>1;", 1), "0");
    assert_eq!(pick("nplurals=2; plural=n>1;", 2), "1");
    assert_eq!(pick("nplurals=1; plural=0;", 7), "0");
    assert_eq!(pick("nplurals=4; plural=!(n-1) ? 0 : 1+2*1", 1), "0");
    assert_eq!(pick("nplurals=4; plural=!(n-1) ? 0 : 1+2*1", 5), "3");
    assert_eq!(pick("nplurals=3; plural=n/0 + n%0 + 2", 5), "2");
    let slavic = "nplurals=3; plural=n%10==1 && n%100!=11 ? 0 : \
                  n%10>=2 && n%10<=4 && (n%100<10 || n%100>=20) ? 1 : 2;";
    assert_eq!(pick(slavic, 21), "0");
    assert_eq!(pick(slavic, 11), "2");
    assert_eq!(pick(slavic, 3), "1");
    // A form the file does not have falls back to English.
    assert_eq!(form("nplurals=4; plural=n;", 9), None);

    for bad in [
        "nplurals=2",
        "plural=n",
        "nplurals=0; plural=0",
        "nplurals=2; plural=n +",
        "nplurals=2; plural=(n",
        "nplurals=2; plural=n ? 1",
        "nplurals=2; plural=n n",
        "nplurals=2; plural=x",
    ] {
        let text = format!("msgid \"\"\nmsgstr \"Plural-Forms: {bad}\\n\"\n");
        let err = Catalogue::parse(&text).unwrap_err();
        assert!(err.starts_with("Plural-Forms: "), "{bad}: {err}");
    }
}

#[test]
fn a_context_tells_two_uses_apart() {
    with_catalogue(xx(), || {
        assert_eq!(translate!("button" => "Remove"), "Xremove");
        assert_eq!(translate!("heading" => "Remove"), "Xremoval");
        assert_eq!(translate!("Remove"), "Remove");
        assert_eq!(translate!("menu" => "Remove"), "Remove");
    });
}

#[test]
fn a_broken_file_names_its_line() {
    let err = |text| Catalogue::parse(text).unwrap_err();
    assert_eq!(
        err("msgid \"a\"\nmsgstr \"b\n"),
        "line 2: a string is not closed"
    );
    assert_eq!(
        err("msgid \"a\"\nmsgstr \"\\q\"\n"),
        "line 2: unknown escape \\q"
    );
    assert_eq!(err("\n\nmsgstr \"b\"\n"), "line 3: unexpected msgstr");
    assert_eq!(
        err("msgid \"a\"\nmsgstr[0] \"b\"\n"),
        "line 2: unexpected msgstr[0]"
    );
    assert_eq!(err("hello\n"), "line 1: expected a quoted string");
    assert_eq!(err("\"a\"\n"), "line 1: a string with no keyword before it");
    assert_eq!(err("msgid \"a\"\n"), "the last entry has no msgstr");
    assert_eq!(
        err("msgid \"a\"\nmsgid_plural \"b\"\nmsgstr[1] \"c\"\n"),
        "line 3: unexpected msgstr[1]"
    );
    // Entries need no blank line between them.
    let tight = Catalogue::parse("msgid \"a\"\nmsgstr \"1\"\nmsgid \"b\"\nmsgstr \"2\"\n").unwrap();
    assert_eq!(
        (tight.get(None, "a"), tight.get(None, "b")),
        (Some("1"), Some("2"))
    );
}

#[test]
fn a_locale_falls_back_to_its_language() {
    assert_eq!(fallbacks("de_AT.UTF-8"), ["de_AT", "de"]);
    assert_eq!(fallbacks("de_AT@euro"), ["de_AT", "de"]);
    assert_eq!(fallbacks("pt-br"), ["pt_BR", "pt"]);
    assert_eq!(fallbacks("DE"), ["de"]);
    assert_eq!(fallbacks("C.UTF-8"), Vec::<String>::new());
    assert_eq!(fallbacks("POSIX"), Vec::<String>::new());

    assert_eq!(Case::new(&[("LANG", "xx_YY.UTF-8")]).language(), "xx_YY");
    assert_eq!(Case::new(&[("LANG", "xx_ZZ.UTF-8")]).language(), "xx");
    assert_eq!(Case::new(&[("LANG", "xx")]).language(), "xx");
    assert_eq!(Case::new(&[("LANG", "zz_ZZ.UTF-8")]).language(), "en");
    assert_eq!(Case::new(&[]).language(), "en");
}

#[test]
fn the_language_comes_from_the_first_source_that_names_one() {
    let all = [
        (LANG_KEY, "xx_YY"),
        ("LANGUAGE", "zz:xx"),
        ("LC_ALL", "en_GB.UTF-8"),
        ("LC_MESSAGES", "xx_YY.UTF-8"),
        ("LANG", "xx.UTF-8"),
    ];
    // The environment's LSU_LANG, then lsu.conf, then the system.
    assert_eq!(Case::new(&all).conf("xx").language(), "xx_YY");
    assert_eq!(Case::new(&all[1..]).conf("xx_YY").language(), "xx_YY");
    assert_eq!(Case::new(&all[1..]).language(), "xx");
    assert_eq!(Case::new(&all[2..]).language(), "en");
    assert_eq!(Case::new(&all[3..]).language(), "xx_YY");
    assert_eq!(Case::new(&all[4..]).language(), "xx");

    // English is a choice like any other, and ends the search.
    assert_eq!(
        Case::new(&[(LANG_KEY, "en"), ("LANG", "xx")]).language(),
        "en"
    );
    assert_eq!(
        Case::new(&[(LANG_KEY, "C"), ("LANG", "xx")]).language(),
        "en"
    );
    assert_eq!(Case::new(&[("LANG", "xx")]).conf("en_US").language(), "en");
    assert_eq!(
        Case::new(&[("LANGUAGE", "en:xx"), ("LANG", "xx")]).language(),
        "en"
    );
    // A language lsu does not have, or an empty setting, is passed over.
    assert_eq!(
        Case::new(&[(LANG_KEY, "zz"), ("LANG", "xx")]).language(),
        "xx"
    );
    assert_eq!(
        Case::new(&[(LANG_KEY, ""), ("LANG", "xx")]).language(),
        "xx"
    );
    // As in gettext, LANGUAGE does nothing in the C locale or with none set.
    assert_eq!(
        Case::new(&[("LANGUAGE", "xx"), ("LANG", "C")]).language(),
        "en"
    );
    assert_eq!(
        Case::new(&[("LANGUAGE", "xx"), ("LC_ALL", "POSIX")]).language(),
        "en"
    );
    assert_eq!(Case::new(&[("LANGUAGE", "xx")]).language(), "en");
}

#[test]
fn an_override_file_wins_over_the_built_in_language() {
    let case = Case::new(&[("LANG", "xx")]).file("xx", "msgid \"Cancelled.\"\nmsgstr \"Mine.\"\n");
    let loaded = case.load();
    assert_eq!(loaded.warnings, Vec::<String>::new());
    let catalogue = loaded.catalogue.unwrap();
    assert_eq!(catalogue.get(None, "Cancelled."), Some("Mine."));
    // The file replaces the built-in language, it is not merged with it.
    assert_eq!(catalogue.get(Some("button"), "Remove"), None);

    // A language can exist in the override folder alone.
    let only = "msgctxt \"language name\"\nmsgid \"English\"\nmsgstr \"Qqish\"\n";
    let case = Case::new(&[(LANG_KEY, "qq_QQ")])
        .file("qq", only)
        .file("ww", "");
    assert_eq!(case.language(), "qq");
    let names: Vec<(String, String)> = case
        .with(|sources| sources.languages())
        .into_iter()
        .map(|language| (language.code, language.name))
        .collect();
    let s = str::to_owned;
    assert_eq!(
        names,
        [
            (s("en"), s("English")),
            (s("qq"), s("Qqish")),
            // A language that does not name itself is listed by its code.
            (s("ww"), s("ww")),
            (s("xx"), s("Xxish")),
            (s("xx_YY"), s("xx_YY")),
        ]
    );
}

#[test]
fn a_broken_override_file_is_reported_once_and_passed_over() {
    let case = Case::new(&[("LANG", "xx")]).file("xx", "msgid \"Cancelled.\"\nmsgstr oops\n");
    let loaded = case.load();
    let path = case.dir.path().join("po/xx.po");
    assert_eq!(
        loaded.warnings,
        [format!(
            "lsu: ignoring the translation file {}: line 2: expected a quoted string",
            path.display()
        )]
    );
    assert_eq!(loaded.language, "xx");
    assert_eq!(
        loaded.catalogue.unwrap().get(None, "Cancelled."),
        Some("Xancelled.")
    );

    // With no built-in language behind it, the next choice is taken.
    let case = Case::new(&[(LANG_KEY, "qq"), ("LANG", "xx_YY")]).file("qq", "msgid");
    let loaded = case.load();
    assert_eq!(loaded.warnings.len(), 1);
    assert_eq!(loaded.language, "xx_YY");
    let case = Case::new(&[("LANG", "qq")]).file("qq", "\u{0}");
    assert_eq!(
        (case.load().language.as_str(), case.load().warnings.len()),
        ("en", 1)
    );
    // It is left out of the list.
    assert_eq!(case.with(|sources| sources.languages()).len(), 3);
}

#[test]
fn a_row_of_the_plugin_list_is_translated_piece_by_piece() {
    let row = Row {
        id: "app".to_owned(),
        label: "App".to_owned(),
        status: Status::Installed {
            version: "1.2".to_owned(),
        },
        tags: vec![Tag::At("v2".to_owned()), Tag::Linked],
        name: "app".to_owned(),
        base: "app".to_owned(),
        actions: Vec::new(),
    };
    assert_eq!(row.state(), "1.2 installed (at v2, linked)");

    let catalogue = leak(
        "msgid \"{status} ({tags})\"\nmsgstr \"[{tags}] {status}\"\n\
         msgctxt \"list separator\"\nmsgid \", \"\nmsgstr \"; \"\n\
         msgctxt \"plugin state\"\nmsgid \"{version} installed\"\nmsgstr \"xinstalled {version}\"\n\
         msgctxt \"plugin tag\"\nmsgid \"at {reference}\"\nmsgstr \"@{reference}\"\n\
         msgctxt \"plugin tag\"\nmsgid \"linked\"\nmsgstr \"xlinked\"\n",
    );
    with_catalogue(catalogue, || {
        assert_eq!(row.state(), "[@v2; xlinked] xinstalled 1.2");
        assert_eq!(text::join(["a", "b"]), "a; b");
    });
}

#[test]
fn what_programs_read_is_the_same_in_any_language() {
    let dir = tempfile::tempdir().unwrap();
    let layout = Layout::portable(dir.path().join("lsu"));
    let conf = dir.path().join("lsu.conf");
    let read_by_programs = || {
        conf_set(&conf, "LSU_WINE_CHANNEL", Channel::Prerelease.as_str()).unwrap();
        (
            session::env(&layout),
            launchers::launch_command(&layout),
            [Channel::Release.as_str(), Channel::Prerelease.as_str()],
            conf_get(&conf, "LSU_WINE_CHANNEL"),
            fs::read_to_string(&conf).unwrap(),
        )
    };
    let english = read_by_programs();
    pseudo::with(|| {
        // Every message is translated here, and none of these change.
        assert_eq!(translate!("Cancelled."), "«Cancelled.»");
        assert_eq!(Cancelled.to_string(), "«Cancelled.»");
        assert_eq!(Status::NotInstalled.text(), "«not installed»");
        assert_eq!(
            translate!("{n} device" | "{n} devices" % 2, n = 2),
            "«2 device»"
        );
        assert_eq!(read_by_programs(), english);
        assert_eq!(english.2, ["release", "prerelease"]);
    });
    assert_eq!(translate!("Cancelled."), "Cancelled.");
}

#[test]
fn a_translation_uses_only_the_values_of_its_msgid() {
    let parse = |entry: &str| Catalogue::parse(entry).map(|_| ());
    let unknown = |name: &str| {
        Err(format!(
            "line 2: the msgstr has {{{name}}}, which the msgid does not have"
        ))
    };
    assert_eq!(
        parse("\nmsgid \"Moving {from}.\"\nmsgstr \"X {form}.\"\n"),
        unknown("form")
    );
    assert_eq!(
        parse("\nmsgid \"Done.\"\nmsgstr \"X {name}.\"\n"),
        unknown("name")
    );
    // A value may be left out or repeated, and a doubled brace is text.
    assert_eq!(
        parse("msgid \"{a} {b}\"\nmsgstr \"{b} {b} {{c}} }\"\n"),
        Ok(())
    );
    // A form may use the values of either msgid.
    let plural = |forms: &str| {
        let ids = "\nmsgid \"One of {total}.\"\nmsgid_plural \"{n} of {total}.\"\n";
        parse(&[ids, forms].concat())
    };
    assert_eq!(
        plural("msgstr[0] \"one\"\nmsgstr[1] \"{total}, {n}\"\n"),
        Ok(())
    );
    assert_eq!(
        plural("msgstr[0] \"{n}\"\nmsgstr[1] \"{count}\"\n"),
        unknown("count")
    );
    // An entry that is not used is not checked.
    assert_eq!(parse("#, fuzzy\nmsgid \"a\"\nmsgstr \"{b}\"\n"), Ok(()));

    // The whole file is passed over, with one line that names the entry.
    let bad = "msgid \"Moving {from} to {to}.\"\nmsgstr \"{from} {too}\"\n";
    let case = Case::new(&[("LANG", "qq")]).file("qq", bad);
    let loaded = case.load();
    let path = case.dir.path().join("po/qq.po");
    assert_eq!(
        loaded.warnings,
        [format!(
            "lsu: ignoring the translation file {}: line 1: the msgstr has {{too}}, which the \
             msgid does not have",
            path.display()
        )]
    );
    assert_eq!(loaded.language, "en");
    assert!(loaded.catalogue.is_none());
}

/// `text` as a `.po` file writes a string.
fn quoted(text: &str) -> String {
    let mut quoted = String::from("\"");
    for c in text.chars() {
        match c {
            '\n' => quoted.push_str("\\n"),
            '\t' => quoted.push_str("\\t"),
            '"' | '\\' => quoted.extend(['\\', c]),
            c => quoted.push(c),
        }
    }
    quoted + "\""
}

#[test]
fn every_message_of_the_template_loads_from_a_translation_of_it() {
    let template = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../po/lsu.pot"));
    let mut entries = po::entries(template).unwrap();
    entries.retain(|entry| !entry.id.is_empty());
    let has = |context: &str, id: &str| {
        let mut found = entries.iter();
        found.any(|entry| entry.context.as_deref() == Some(context) && entry.id == id)
    };
    assert!(has("language name", "English"));
    assert!(has("answer letter", "y") && has("answer letter", "n"));
    assert!(has("select letter", "a") && has("select letter", "n"));
    assert!(entries.iter().any(|entry| entry.plural.is_some()));

    // A made-up language with three forms: one, two to four, the rest.
    let mark = |form: usize, id: &str| format!("«{form}:{id}»");
    let mut file = String::from(
        "msgid \"\"\nmsgstr \"Plural-Forms: nplurals=3; plural=n==1 ? 0 : n<5 ? 1 : 2;\\n\"\n",
    );
    for entry in &entries {
        file.push('\n');
        if let Some(context) = &entry.context {
            file += &format!("msgctxt {}\n", quoted(context));
        }
        file += &format!("msgid {}\n", quoted(&entry.id));
        match &entry.plural {
            None => file += &format!("msgstr {}\n", quoted(&mark(0, &entry.id))),
            Some(plural) => {
                file += &format!("msgid_plural {}\n", quoted(plural));
                for (form, id) in [&entry.id, plural, plural].into_iter().enumerate() {
                    file += &format!("msgstr[{form}] {}\n", quoted(&mark(form, id)));
                }
            }
        }
    }

    let case = Case {
        embedded: &[],
        ..Case::new(&[(LANG_KEY, "zz")])
    }
    .file("zz", &file);
    let loaded = case.load();
    assert_eq!(loaded.warnings, Vec::<String>::new());
    assert_eq!(loaded.language, "zz");
    let catalogue = loaded.catalogue.unwrap();
    for entry in &entries {
        let context = entry.context.as_deref();
        assert_eq!(
            catalogue.get(context, &entry.id),
            Some(mark(0, &entry.id).as_str())
        );
        let Some(plural) = &entry.plural else {
            continue;
        };
        for (n, form, id) in [(1, 0, &entry.id), (4, 1, plural), (5, 2, plural)] {
            assert_eq!(
                catalogue.get_plural(context, &entry.id, n),
                Some(mark(form, id).as_str())
            );
        }
    }
}

#[test]
fn the_languages_built_in_can_be_read() {
    for (code, text) in EMBEDDED {
        assert!(Catalogue::parse(text).is_ok(), "{code}");
        // The template is not a language.
        assert_ne!(*code, "lsu");
    }
}

#[test]
fn the_picker_lists_the_default_then_each_language() {
    let case = Case::new(&[]).file("ww", "");
    let picker = case.with(|sources| sources.picker());
    assert_eq!(
        picker.entries(),
        ["System default", "English", "ww", "Xxish", "xx_YY"]
    );
    assert_eq!(picker.current(), 0);
    assert_eq!(pseudo::with(|| picker.entries())[0], "«System default»");
}

#[test]
fn the_picker_starts_at_the_saved_language() {
    let current = |saved: &str| {
        let case = Case::new(&[]).conf(saved);
        case.with(|sources| sources.picker()).current()
    };
    assert_eq!(current("en"), 1);
    assert_eq!(current("xx"), 2);
    assert_eq!(current("xx_YY"), 3);
    // As when the language is loaded, a region falls back to its language.
    assert_eq!(current("xx_ZZ.UTF-8"), 2);
    // A code with no language is passed over, which leaves the system's.
    assert_eq!(current("qq"), 0);
    assert_eq!(current(""), 0);

    // The environment does not change what is saved.
    let case = Case::new(&[(LANG_KEY, "xx")]);
    assert_eq!(case.with(|sources| sources.picker()).current(), 0);
}

#[test]
fn picking_saves_the_code_and_the_default_removes_it() {
    let dir = tempfile::tempdir().unwrap();
    let conf = dir.path().join("config/lsu/lsu.conf");
    let picker = Sources {
        env: &|_| None,
        conf: conf.clone(),
        embedded: &[("xx", XX)],
        override_dir: dir.path().join("po"),
    }
    .picker();

    // Nothing is written for the entry that is set already.
    assert_eq!(picker.pick(0, "lsu-tui").unwrap(), None);
    assert!(!conf.exists());

    // The file and its directory are made.
    let line = picker.pick(2, "lsu-tui").unwrap().unwrap();
    assert_eq!(
        line,
        "Language set to Xxish. The change takes effect when lsu-tui is restarted."
    );
    assert_eq!(fs::read_to_string(&conf).unwrap(), "LSU_LANG=xx\n");
    assert_eq!(picker.current(), 2);
    let written = fs::metadata(&conf).unwrap().modified().unwrap();
    assert_eq!(picker.pick(2, "lsu-tui").unwrap(), None);
    assert_eq!(fs::metadata(&conf).unwrap().modified().unwrap(), written);
    // An entry the list does not have.
    assert_eq!(picker.pick(3, "lsu-tui").unwrap(), None);

    conf_set(&conf, "LSU_WINE_CHANNEL", "release").unwrap();
    assert!(picker.pick(1, "lsu-gui").unwrap().is_some());
    assert_eq!(conf_get(&conf, LANG_KEY).as_deref(), Some("en"));
    let line = pseudo::with(|| picker.pick(0, "lsu-gui")).unwrap().unwrap();
    assert_eq!(
        line,
        "«Language set to «System default». The change takes effect when lsu-gui is restarted.»"
    );
    assert_eq!(
        fs::read_to_string(&conf).unwrap(),
        "LSU_WINE_CHANNEL=release\n"
    );
    assert_eq!(picker.current(), 0);

    // A code that no language has is replaced.
    conf_set(&conf, LANG_KEY, "qq").unwrap();
    assert_eq!(picker.pick(0, "lsu-tui").unwrap(), None);
    assert!(picker.pick(1, "lsu-tui").unwrap().is_some());
    assert_eq!(conf_get(&conf, LANG_KEY).as_deref(), Some("en"));
}

#[test]
fn a_setting_that_cannot_be_saved_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    // A file stands where the directory of lsu.conf would be.
    fs::write(dir.path().join("config"), "").unwrap();
    let conf = dir.path().join("config/lsu.conf");
    let picker = Sources {
        env: &|_| None,
        conf: conf.clone(),
        embedded: &[],
        override_dir: dir.path().join("po"),
    }
    .picker();
    let err = picker.pick(1, "lsu-tui").unwrap_err().to_string();
    let start = format!("Cannot write {}: ", conf.display());
    assert!(err.starts_with(&start), "{err}");
    assert_eq!(picker.current(), 0);
}
