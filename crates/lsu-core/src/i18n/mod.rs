//! Translation of the text the user reads. The English sentence in the code
//! is the key, and [`tr!`](crate::tr) looks it up in the catalogue of the
//! language that [`init`] picked. With no catalogue the English is used as is.

mod po;
#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::fmt::{Display, Write as _};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use anyhow::{bail, Result};

pub use po::Catalogue;

use crate::{layout, settings};

include!(concat!(env!("OUT_DIR"), "/catalogues.rs"));

/// The setting, in the environment or the user's lsu.conf, that names the language.
pub const LANG_KEY: &str = "LSU_LANG";

/// The context of the msgid whose translation is the language's own name.
const NAME_CONTEXT: &str = "language name";

static ACTIVE: RwLock<Option<&'static Catalogue>> = RwLock::new(None);

thread_local! {
    /// A catalogue for this thread alone, which wins over `ACTIVE`.
    static SCOPED: Cell<Option<&'static Catalogue>> = const { Cell::new(None) };
}

fn active() -> Option<&'static Catalogue> {
    SCOPED.with(Cell::get).or_else(|| {
        *ACTIVE
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    })
}

/// The translation of `msgid`, or `None` to use the English.
pub fn lookup(context: Option<&str>, msgid: &str) -> Option<&'static str> {
    #[cfg(any(test, feature = "pseudo"))]
    if let Some(marked) = pseudo::mark(msgid) {
        return Some(marked);
    }
    active()?.get(context, msgid)
}

/// The translation of a message for a count of `n`.
pub fn lookup_plural(context: Option<&str>, msgid: &str, n: u64) -> Option<&'static str> {
    #[cfg(any(test, feature = "pseudo"))]
    if let Some(marked) = pseudo::mark(msgid) {
        return Some(marked);
    }
    active()?.get_plural(context, msgid, n)
}

/// A language for tests that has every message: the msgid between marks.
#[cfg(any(test, feature = "pseudo"))]
pub mod pseudo {
    use std::cell::Cell;

    thread_local! {
        static ON: Cell<bool> = const { Cell::new(false) };
    }

    pub(super) fn mark(msgid: &str) -> Option<&'static str> {
        ON.with(Cell::get)
            .then(|| &*Box::leak(format!("«{msgid}»").into_boxed_str()))
    }

    /// Runs `f` with every message of this thread translated.
    pub fn with<T>(f: impl FnOnce() -> T) -> T {
        ON.with(|on| on.set(true));
        let result = f();
        ON.with(|on| on.set(false));
        result
    }
}

/// A count as the catalogue takes it.
pub fn count(n: impl TryInto<u64>) -> u64 {
    n.try_into().unwrap_or(u64::MAX)
}

fn process_env(key: &str) -> Option<String> {
    std::env::var(key).ok()
}

/// Whether `msgid` has no brace, so that it can be used with no values.
pub const fn is_plain(msgid: &str) -> bool {
    let bytes = msgid.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'{' || bytes[at] == b'}' {
            return false;
        }
        at += 1;
    }
    true
}

/// Whether English takes its singular for `n`.
pub fn is_one(n: u64) -> bool {
    n == 1
}

/// `template` with each `{name}` replaced by the value of that name. `{{`
/// and `}}` give a brace, and a name with no value is left as written.
pub fn fill(template: &str, values: &[(&str, &dyn Display)]) -> String {
    let mut text = String::with_capacity(template.len() + 16 * values.len());
    let mut rest = template;
    while let Some(at) = rest.find(['{', '}']) {
        let (before, from) = rest.split_at(at);
        text.push_str(before);
        let brace = &from[..1];
        if from[1..].starts_with(brace) {
            text.push_str(brace);
            rest = &from[2..];
            continue;
        }
        let name = from[1..].split_once('}').map(|(name, _)| name);
        let value = name
            .filter(|_| brace == "{")
            .and_then(|name| values.iter().find(|(known, _)| *known == name));
        match (name, value) {
            (Some(name), Some((_, value))) => {
                let _ = write!(text, "{value}");
                rest = &from[name.len() + 2..];
            }
            _ => {
                text.push_str(brace);
                rest = &from[1..];
            }
        }
    }
    text.push_str(rest);
    text
}

/// Translates a sentence written as a string literal, which is its msgid.
/// Without values the result is a `&'static str`, with values a `String`.
/// Values are named, and the names are what a translator can reorder:
///
/// ```
/// use lsu_core::tr;
/// let (name, n) = ("SimHub", 2);
/// let _ = tr!("Cancelled.");
/// // `name` alone is short for `name = name`.
/// let _ = tr!("Installing {name} to {dir}.", name, dir = "/opt");
/// // A context tells apart two uses of the same English.
/// let _ = tr!("button" => "Remove");
/// // One device, or several: the catalogue picks the form for the count.
/// let _ = tr!("{n} device removed." | "{n} devices removed." % n, n);
/// ```
///
/// Only `{name}` is understood in a msgid, with no format options. A `//`
/// comment on the lines above a call reaches the translators.
///
/// A msgid can only use the names given, so that a translation gets them too:
///
/// ```compile_fail
/// let (name, other) = ("a", "b");
/// let _ = lsu_core::tr!("Installing {name} for {other}.", name);
/// ```
///
/// ```compile_fail
/// let name = "a";
/// let _ = lsu_core::tr!("Installing {name}.");
/// ```
#[macro_export]
macro_rules! tr {
    ($msgid:literal) => {{
        $crate::tr!(@plain $msgid);
        $crate::i18n::lookup(::core::option::Option::None, $msgid).unwrap_or($msgid)
    }};
    ($context:literal => $msgid:literal) => {{
        $crate::tr!(@plain $msgid);
        $crate::i18n::lookup(::core::option::Option::Some($context), $msgid).unwrap_or($msgid)
    }};
    ($one:literal | $other:literal % $n:expr) => {{
        $crate::tr!(@plain $one);
        $crate::tr!(@plain $other);
        $crate::tr!(@count ::core::option::Option::None, $one, $other, $n)
    }};
    ($context:literal => $one:literal | $other:literal % $n:expr) => {{
        $crate::tr!(@plain $one);
        $crate::tr!(@plain $other);
        $crate::tr!(@count ::core::option::Option::Some($context), $one, $other, $n)
    }};
    ($msgid:literal, $($values:tt)+) => {
        $crate::tr!(@values {fill (::core::option::Option::None) $msgid} [] $($values)+)
    };
    ($context:literal => $msgid:literal, $($values:tt)+) => {
        $crate::tr!(
            @values {fill (::core::option::Option::Some($context)) $msgid} [] $($values)+
        )
    };
    ($one:literal | $other:literal % $n:expr, $($values:tt)+) => {
        $crate::tr!(
            @values {count_fill (::core::option::Option::None) $one, $other, $n} [] $($values)+
        )
    };
    ($context:literal => $one:literal | $other:literal % $n:expr, $($values:tt)+) => {
        $crate::tr!(
            @values {count_fill (::core::option::Option::Some($context)) $one, $other, $n} []
            $($values)+
        )
    };

    // A msgid given no values is used as written, so one with a brace in it
    // has lost its values.
    (@plain $msgid:literal) => {
        const _: () = ::core::assert!(
            $crate::i18n::is_plain($msgid),
            "this msgid has a brace in it and is given no values"
        );
    };

    // Turns each `name` and `name = value` into a `(name value)` pair.
    (@values $head:tt [$($done:tt)*] $name:ident = $value:expr, $($rest:tt)*) => {
        $crate::tr!(@values $head [$($done)* ($name $value)] $($rest)*)
    };
    (@values $head:tt [$($done:tt)*] $name:ident = $value:expr) => {
        $crate::tr!(@values $head [$($done)* ($name $value)])
    };
    (@values $head:tt [$($done:tt)*] $name:ident, $($rest:tt)*) => {
        $crate::tr!(@values $head [$($done)* ($name $name)] $($rest)*)
    };
    (@values $head:tt [$($done:tt)*] $name:ident) => {
        $crate::tr!(@values $head [$($done)* ($name $name)])
    };
    (@values {$kind:ident ($context:expr) $($text:tt)+} [$(($name:ident $value:expr))+]) => {
        $crate::tr!(@$kind $context, $($text)+, $($name = $value),+)
    };

    (@count $context:expr, $one:literal, $other:literal, $n:expr) => {{
        let n = $crate::i18n::count($n);
        match $crate::i18n::lookup_plural($context, $one, n) {
            ::core::option::Option::Some(text) => text,
            ::core::option::Option::None if $crate::i18n::is_one(n) => $one,
            ::core::option::Option::None => $other,
        }
    }};
    // The English is formatted where only the named values are in scope, so
    // a msgid and its values must agree, as a translation relies on them.
    (@fill $context:expr, $msgid:literal, $($name:ident = $value:expr),+) => {
        match ($(&$value,)+) {
            ($($name,)+) => match $crate::i18n::lookup($context, $msgid) {
                ::core::option::Option::Some(text) => $crate::i18n::fill(
                    text,
                    &[$((::core::stringify!($name), $name as &dyn ::core::fmt::Display)),+],
                ),
                ::core::option::Option::None => {
                    fn english($($name: &dyn ::core::fmt::Display),+) -> ::std::string::String {
                        ::std::format!($msgid, $($name = $name),+)
                    }
                    english($($name),+)
                }
            },
        }
    };
    (@count_fill $context:expr, $one:literal, $other:literal, $n:expr,
     $($name:ident = $value:expr),+) => {
        match ($crate::i18n::count($n), $(&$value,)+) {
            (n, $($name,)+) => match $crate::i18n::lookup_plural($context, $one, n) {
                ::core::option::Option::Some(text) => $crate::i18n::fill(
                    text,
                    &[$((::core::stringify!($name), $name as &dyn ::core::fmt::Display)),+],
                ),
                ::core::option::Option::None => {
                    // One of the two forms may leave a value out.
                    #[allow(unused_variables)]
                    fn one($($name: &dyn ::core::fmt::Display),+) -> ::std::string::String {
                        ::std::format!($one)
                    }
                    #[allow(unused_variables)]
                    fn other($($name: &dyn ::core::fmt::Display),+) -> ::std::string::String {
                        ::std::format!($other)
                    }
                    if $crate::i18n::is_one(n) {
                        one($($name),+)
                    } else {
                        other($($name),+)
                    }
                }
            },
        }
    };
}

/// The active language's name for itself.
pub fn language_name() -> &'static str {
    // The name of the language of this translation, in that language, such
    // as "Deutsch". It is shown where the user picks a language.
    tr!("language name" => "English")
}

/// A language the user can pick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Language {
    /// The name of its `.po` file, such as `de` or `pt_BR`, or `en`.
    pub code: String,
    /// What the language calls itself, or the code when it does not say.
    pub name: String,
}

/// What the entry that names no language is called.
pub fn system_default() -> &'static str {
    // The first entry of the list of languages. It leaves the choice to the locale of the system.
    tr!("value" => "System default")
}

/// The language setting of the user's lsu.conf, as a list to pick from.
#[derive(Debug, Clone)]
pub struct Picker {
    conf: PathBuf,
    languages: Vec<Language>,
}

impl Picker {
    /// "System default", then each language by its name.
    pub fn entries(&self) -> Vec<String> {
        let names = self.languages.iter().map(|language| language.name.clone());
        std::iter::once(system_default().to_owned())
            .chain(names)
            .collect()
    }

    /// The entry that is saved. A code that no language has counts as none,
    /// as it does when the language is loaded.
    pub fn current(&self) -> usize {
        let saved = settings::conf_get(&self.conf, LANG_KEY).unwrap_or_default();
        let known = |code: &String| self.languages.iter().position(|l| l.code == *code);
        fallbacks(&saved)
            .iter()
            .find_map(known)
            .map_or(0, |at| at + 1)
    }

    /// Saves the entry at `entry` for later runs of every program. Gives the
    /// line that tells the user of `program`, or `None` when nothing changed.
    pub fn pick(&self, entry: usize, program: &str) -> Result<Option<String>> {
        if entry == self.current() || entry > self.languages.len() {
            return Ok(None);
        }
        let language = entry.checked_sub(1).map(|at| &self.languages[at]);
        let saved = match language {
            Some(language) => settings::conf_set(&self.conf, LANG_KEY, &language.code),
            None => settings::conf_remove(&self.conf, LANG_KEY),
        };
        if let Err(err) = saved {
            let (path, err) = (self.conf.display(), err.root_cause());
            bail!(tr!("Cannot write {path}: {err}", path, err));
        }
        let name = language.map_or(system_default(), |language| &language.name);
        // Shown once a language was picked. {name} is the entry picked and {program} is lsu-tui or lsu-gui.
        let line = tr!("status" => "Language set to {name}. The change takes effect when {program} is restarted.", name, program);
        Ok(Some(line))
    }
}

/// What [`Sources::load`] settled on.
#[derive(Debug)]
pub struct Loaded {
    /// The code of the language picked, `en` for English.
    pub language: String,
    /// `None` for English.
    pub catalogue: Option<Catalogue>,
    /// One line for each file that could not be used.
    pub warnings: Vec<String>,
}

/// Everything the choice of language depends on, so that a test can set it.
pub struct Sources<'a> {
    pub env: &'a dyn Fn(&str) -> Option<String>,
    /// The lsu.conf whose `LSU_LANG` is used when the environment has none.
    pub conf: PathBuf,
    /// Code and `.po` text of each language built into the program.
    pub embedded: &'a [(&'a str, &'a str)],
    /// Holds `<code>.po` files that win over the embedded ones.
    pub override_dir: PathBuf,
}

/// Where a user puts `<code>.po` files to try a translation without building.
pub fn override_dir() -> PathBuf {
    layout::user_conf().with_file_name("po")
}

impl Sources<'static> {
    /// The environment, the user's lsu.conf and the languages built in.
    pub fn system() -> Self {
        Self {
            env: &process_env,
            conf: layout::user_conf(),
            embedded: EMBEDDED,
            override_dir: override_dir(),
        }
    }
}

impl Sources<'_> {
    /// English first, then every other language by code.
    pub fn languages(&self) -> Vec<Language> {
        let mut codes: Vec<String> = self.embedded.iter().map(|(c, _)| (*c).to_owned()).collect();
        let files = std::fs::read_dir(&self.override_dir).into_iter().flatten();
        for path in files.filter_map(|entry| Some(entry.ok()?.path())) {
            if path.extension().is_some_and(|ext| ext == "po") {
                codes.extend(path.file_stem().and_then(|s| s.to_str()).map(str::to_owned));
            }
        }
        codes.sort();
        codes.dedup();

        let english = Language {
            code: "en".to_owned(),
            name: "English".to_owned(),
        };
        let others = codes.into_iter().filter_map(|code| {
            let catalogue = self.catalogue(&code, &mut Vec::new())?;
            let name = catalogue.get(Some(NAME_CONTEXT), "English");
            Some(Language {
                name: name.unwrap_or(&code).to_owned(),
                code,
            })
        });
        std::iter::once(english)
            .chain(others.filter(|language| language.code != "en"))
            .collect()
    }

    /// The setting of `conf` with the languages there are now.
    pub fn picker(&self) -> Picker {
        Picker {
            conf: self.conf.clone(),
            languages: self.languages(),
        }
    }

    /// Picks the language: `LSU_LANG` in the environment, then in lsu.conf,
    /// then the system's locale, then English.
    pub fn load(&self) -> Loaded {
        let mut warnings = Vec::new();
        for locale in self.wanted() {
            for code in fallbacks(&locale) {
                if let Some(catalogue) = self.catalogue(&code, &mut warnings) {
                    return Loaded {
                        language: code,
                        catalogue: Some(catalogue),
                        warnings,
                    };
                }
                if code == "en" {
                    break;
                }
            }
            if is_english(&locale) {
                break;
            }
        }
        Loaded {
            language: "en".to_owned(),
            catalogue: None,
            warnings,
        }
    }

    /// The locales asked for, most wanted first.
    fn wanted(&self) -> Vec<String> {
        let env = |key: &str| (self.env)(key).filter(|value| !value.is_empty());
        let mut wanted: Vec<String> = env(LANG_KEY).into_iter().collect();
        wanted.extend(settings::conf_get(&self.conf, LANG_KEY).filter(|v| !v.is_empty()));

        let locale = ["LC_ALL", "LC_MESSAGES", "LANG"].into_iter().find_map(env);
        // As in gettext, LANGUAGE counts only when the locale is not C.
        if locale.as_deref().is_some_and(|locale| !is_c(locale)) {
            let list = env("LANGUAGE").unwrap_or_default();
            wanted.extend(list.split(':').filter(|l| !l.is_empty()).map(str::to_owned));
        }
        wanted.extend(locale);
        wanted
    }

    /// The catalogue of exactly `code`, from the override folder if it has
    /// one that can be read, else the embedded one.
    fn catalogue(&self, code: &str, warnings: &mut Vec<String>) -> Option<Catalogue> {
        let path = self.override_dir.join(format!("{code}.po"));
        match read_po(&path) {
            Ok(Some(catalogue)) => return Some(catalogue),
            Ok(None) => {}
            Err(err) => warnings.push(format!(
                "lsu: ignoring the translation file {}: {err}",
                path.display()
            )),
        }
        let (_, text) = self.embedded.iter().find(|(known, _)| *known == code)?;
        match Catalogue::parse(text) {
            Ok(catalogue) => Some(catalogue),
            Err(err) => {
                warnings.push(format!(
                    "lsu: ignoring the built-in {code} translation: {err}"
                ));
                None
            }
        }
    }
}

/// `Ok(None)` when there is no such file.
fn read_po(path: &Path) -> Result<Option<Catalogue>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Catalogue::parse(&text).map(Some),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.to_string()),
    }
}

fn is_c(locale: &str) -> bool {
    let name = locale.split(['.', '@']).next().unwrap_or_default();
    name == "C" || name == "POSIX"
}

fn is_english(locale: &str) -> bool {
    is_c(locale) || fallbacks(locale).last().is_some_and(|code| code == "en")
}

/// The catalogue codes to try for a locale: `de_AT.UTF-8` gives `de_AT`, `de`.
fn fallbacks(locale: &str) -> Vec<String> {
    let name = locale.split(['.', '@']).next().unwrap_or_default();
    if name.is_empty() || is_c(locale) {
        return Vec::new();
    }
    let (language, region) = match name.split_once(['_', '-']) {
        Some((language, region)) => (language, Some(region)),
        None => (name, None),
    };
    let language = language.to_ascii_lowercase();
    let full = region.map(|region| format!("{language}_{}", region.to_ascii_uppercase()));
    full.into_iter().chain([language]).collect()
}

/// Makes `catalogue` the language of every thread, or English with `None`.
pub fn set_catalogue(catalogue: Option<Catalogue>) {
    // A catalogue is kept for good, since text taken from it is `'static`.
    let catalogue = catalogue.map(|catalogue| &*Box::leak(Box::new(catalogue)));
    *ACTIVE
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = catalogue;
}

/// Runs `f` with `catalogue` as the language of this thread only, for tests.
pub fn with_catalogue<T>(catalogue: &'static Catalogue, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<&'static Catalogue>);
    impl Drop for Restore {
        fn drop(&mut self) {
            SCOPED.with(|scoped| scoped.set(self.0));
        }
    }
    let _restore = Restore(SCOPED.with(|scoped| scoped.replace(Some(catalogue))));
    f()
}

/// Picks and loads the language. A program calls this once as it starts,
/// before it writes anything. A file that cannot be used is named on stderr.
pub fn init() -> String {
    let loaded = Sources::system().load();
    for warning in &loaded.warnings {
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), "{warning}");
    }
    set_catalogue(loaded.catalogue);
    loaded.language
}

/// The languages built in or found in the override folder.
pub fn languages() -> Vec<Language> {
    Sources::system().languages()
}

/// The language setting of the user, for a program to show and change.
pub fn picker() -> Picker {
    Sources::system().picker()
}
