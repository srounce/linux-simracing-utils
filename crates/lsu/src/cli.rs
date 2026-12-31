//! Plain terminal frontend: coloured lines out, typed answers in.

use std::io::{self, IsTerminal, Write};

use lsu_core::frontend::{Cancelled, Frontend, Level, Question, SelectItem, SummaryRow};
use lsu_core::{text, tr};

const RED: &str = "\x1b[0;31m";
const GREEN: &str = "\x1b[0;32m";
const YELLOW: &str = "\x1b[1;33m";
const CYAN: &str = "\x1b[0;36m";
const MAGENTA: &str = "\x1b[0;35m";
const RESET: &str = "\x1b[0m";

pub struct Cli {
    colour: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Reply {
    Line(String),
    /// The input ended and nobody is there to ask, as with a pipe.
    Nobody,
    Cancelled,
}

/// Reads one line a byte at a time through `read`, so nothing past it is
/// taken. An interrupted read, or the end of input at a terminal, cancels.
fn read_reply(mut read: impl FnMut(&mut [u8]) -> io::Result<usize>, terminal: bool) -> Reply {
    let mut line = Vec::new();
    let mut byte = [0u8];
    loop {
        match read(&mut byte) {
            Ok(1) if byte[0] == b'\n' => break,
            Ok(1) => line.push(byte[0]),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => return Reply::Cancelled,
            _ if !line.is_empty() => break,
            _ if terminal => return Reply::Cancelled,
            _ => return Reply::Nobody,
        }
    }
    Reply::Line(String::from_utf8_lossy(&line).trim().to_owned())
}

extern "C" fn interrupted(_signal: libc::c_int) {}

/// The replies a language takes for yes and no, besides y and n.
#[derive(Debug, Clone, Copy, Default)]
struct Letters<'a> {
    yes: &'a [&'a str],
    no: &'a [&'a str],
}

/// What a typed reply answers. Case is ignored, and y and n always count.
fn yes_no(reply: &str, letters: Letters) -> Option<bool> {
    let reply = reply.to_lowercase();
    let among = |known: &[&str]| known.iter().any(|k| k.to_lowercase() == reply);
    if reply == "y" || among(letters.yes) {
        Some(true)
    } else if reply == "n" || among(letters.no) {
        Some(false)
    } else {
        None
    }
}

/// The letters for yes and no as a question shows them, the default in capitals.
fn confirm_hint(yes: &str, no: &str, default: bool) -> String {
    if default {
        format!("[{}/{no}]", yes.to_uppercase())
    } else {
        format!("[{yes}/{}]", no.to_uppercase())
    }
}

/// The key that selects every item in the active language, besides `a`.
fn all_letter() -> &'static str {
    // The single key a user presses to select every item of a list. One
    // lowercase letter. a always works as well.
    tr!("select letter" => "a")
}

/// The key that selects no item in the active language, besides `n`.
fn none_letter() -> &'static str {
    // The single key a user presses to select no item of a list. One
    // lowercase letter. n always works as well.
    tr!("select letter" => "n")
}

/// Whether a reply at a selection asks for every item or for none. Case is
/// ignored, and a and n always count.
fn all_or_none(reply: &str, all: &str, none: &str) -> Option<bool> {
    let reply = reply.to_lowercase();
    if reply == "a" {
        Some(true)
    } else if reply == "n" {
        Some(false)
    } else if reply == all.to_lowercase() {
        Some(true)
    } else if reply == none.to_lowercase() {
        Some(false)
    } else {
        None
    }
}

/// One item of a selection, its label padded so that the statuses line up.
fn select_line(number: usize, item: &SelectItem, selected: bool) -> String {
    let mark = if selected { "x" } else { " " };
    let label = text::pad(&item.label, 24);
    format!("  {number:2}) [{mark}] {label} {}", item.status)
}

/// One row of the summary without its text, which is painted.
fn summary_name(name: &str) -> String {
    format!("  {} ", text::pad(name, 24))
}

/// Reads a reply from stdin. While it waits, Ctrl-C ends the read instead of
/// lsu, so that a cancel can be cleaned up after.
fn stdin_reply() -> Reply {
    let read = |buf: &mut [u8]| {
        let n = unsafe { libc::read(libc::STDIN_FILENO, buf.as_mut_ptr().cast(), buf.len()) };
        if n < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(n as usize)
        }
    };
    unsafe {
        // Without SA_RESTART, so the read returns when the signal arrives.
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = interrupted as extern "C" fn(libc::c_int) as libc::sighandler_t;
        libc::sigemptyset(&mut action.sa_mask);
        let mut previous: libc::sigaction = std::mem::zeroed();
        libc::sigaction(libc::SIGINT, &action, &mut previous);
        let reply = read_reply(read, io::stdin().is_terminal());
        libc::sigaction(libc::SIGINT, &previous, std::ptr::null_mut());
        reply
    }
}

impl Cli {
    pub fn new() -> Self {
        Self {
            colour: io::stdout().is_terminal(),
        }
    }

    fn paint(&self, level: Level, text: &str) -> String {
        let colour = match level {
            Level::Info => CYAN,
            Level::Success => GREEN,
            Level::Warn => YELLOW,
            Level::Error => RED,
            Level::Heading => MAGENTA,
            Level::Plain => "",
        };
        if self.colour && !colour.is_empty() {
            format!("{colour}{text}{RESET}")
        } else {
            text.to_owned()
        }
    }

    /// The lines that explain a question go above it.
    fn explain(&self, question: Question) {
        if !question.detail.is_empty() {
            self.message(question.level, question.detail);
        }
    }

    /// The trimmed reply, or `None` once stdin is closed.
    fn ask(&self, prompt: &str) -> Result<Option<String>, Cancelled> {
        print!("{}", self.paint(Level::Info, prompt));
        let _ = io::stdout().flush();

        match stdin_reply() {
            Reply::Line(reply) => Ok(Some(reply)),
            Reply::Nobody => {
                println!();
                Ok(None)
            }
            Reply::Cancelled => {
                println!();
                Err(Cancelled)
            }
        }
    }
}

impl Frontend for Cli {
    fn message(&self, level: Level, text: &str) {
        match level {
            Level::Error => eprintln!("{}", self.paint(level, text)),
            Level::Heading => println!("\n{}", self.paint(level, text)),
            _ => println!("{}", self.paint(level, text)),
        }
    }

    fn confirm(&self, question: Question, default: bool) -> Result<bool, Cancelled> {
        self.explain(question);
        let (yes, no) = (text::yes_letter(), text::no_letter());
        let letters = Letters {
            yes: &[yes],
            no: &[no],
        };
        let hint = confirm_hint(yes, no, default);
        loop {
            let Some(reply) = self.ask(&format!("{} {hint} ", question.text))? else {
                return Ok(default);
            };
            if reply.is_empty() {
                return Ok(default);
            }
            match yes_no(&reply, letters) {
                Some(answer) => return Ok(answer),
                None => println!("{}", tr!("Enter {yes} or {no}.", yes, no)),
            }
        }
    }

    fn choose(
        &self,
        question: Question,
        options: &[String],
        default: usize,
    ) -> Result<usize, Cancelled> {
        self.explain(question);
        self.message(Level::Info, question.text);
        for (i, option) in options.iter().enumerate() {
            println!("  {}) {option}", i + 1);
        }
        loop {
            // The number in brackets is the choice that Enter alone takes.
            let prompt = tr!("Choose [{default}]", default = default + 1);
            let Some(reply) = self.ask(&format!("{prompt} "))? else {
                return Ok(default);
            };
            if reply.is_empty() {
                return Ok(default);
            }
            match reply.parse::<usize>() {
                Ok(n) if (1..=options.len()).contains(&n) => return Ok(n - 1),
                _ => println!(
                    "{}",
                    tr!("Enter a number from 1 to {last}.", last = options.len())
                ),
            }
        }
    }

    fn input(&self, question: Question, default: &str) -> Result<Option<String>, Cancelled> {
        self.explain(question);
        let hint = if default.is_empty() {
            String::new()
        } else {
            format!(" [{default}]")
        };
        let reply = self.ask(&format!("{}{hint}: ", question.text))?;
        Ok(reply.map(|reply| {
            if reply.is_empty() {
                default.to_owned()
            } else {
                reply
            }
        }))
    }

    fn select(
        &self,
        question: Question,
        items: &[SelectItem],
        mut selected: Vec<bool>,
    ) -> Result<Vec<bool>, Cancelled> {
        self.explain(question);
        let (all, none) = (all_letter(), none_letter());
        loop {
            println!();
            self.message(Level::Info, question.text);
            for (i, item) in items.iter().enumerate() {
                println!("{}", select_line(i + 1, item, selected[i]));
                if !item.description.is_empty() {
                    println!("           {}", item.description);
                }
            }

            // {all} and {none} are the keys translated as "select letter".
            let prompt = tr!(
                "Numbers to toggle (e.g. 1 3), {all} for all, {none} for none, Enter to continue:",
                all,
                none
            );
            let reply = self.ask(&format!("{prompt} "))?;
            let Some(reply) = reply.filter(|reply| !reply.is_empty()) else {
                return Ok(selected);
            };
            if let Some(fill) = all_or_none(&reply, all, none) {
                selected.fill(fill);
                continue;
            }
            for choice in reply.split([',', ' ']).filter(|c| !c.is_empty()) {
                match choice.parse::<usize>() {
                    Ok(n) if (1..=items.len()).contains(&n) => {
                        selected[n - 1] = !selected[n - 1];
                    }
                    _ => self.message(
                        Level::Warn,
                        &tr!(
                            "Ignoring '{choice}': not a number from 1 to {last}.",
                            choice,
                            last = items.len()
                        ),
                    ),
                }
            }
        }
    }

    fn output(&self, line: &str) {
        println!("{line}");
    }

    fn progress(&self, text: &str, current: Option<u64>, total: Option<u64>) {
        let step = match (current, total) {
            (Some(current), Some(total)) => format!("[{current}/{total}] "),
            (Some(current), None) => format!("[{current}] "),
            _ => String::new(),
        };
        self.message(Level::Info, &format!("{step}{text}"));
    }

    fn summary(&self, rows: &[SummaryRow]) {
        println!();
        self.message(Level::Info, tr!("Summary:"));
        for row in rows {
            let name = summary_name(&row.name);
            println!("{name}{}", self.paint(row.level, &row.text));
        }
    }
}

#[cfg(test)]
mod tests {
    use lsu_core::i18n::{with_catalogue, Catalogue};
    // Under another name, so that extraction leaves the sentences of the tests out.
    use lsu_core::tr as translate;

    use super::*;

    /// A reader over `input` that fails with `end` once it is used up.
    fn reader(
        input: &'static [u8],
        end: Option<io::ErrorKind>,
    ) -> impl FnMut(&mut [u8]) -> io::Result<usize> {
        let mut bytes = input.iter();
        move |buf| match (bytes.next(), end) {
            (Some(byte), _) => {
                buf[0] = *byte;
                Ok(1)
            }
            (None, Some(kind)) => Err(kind.into()),
            (None, None) => Ok(0),
        }
    }

    #[test]
    fn a_line_is_read_without_what_follows_it() {
        let mut read = reader(b" y \nn\n", None);
        assert_eq!(read_reply(&mut read, false), Reply::Line("y".to_owned()));
        assert_eq!(read_reply(&mut read, false), Reply::Line("n".to_owned()));
        assert_eq!(read_reply(&mut read, false), Reply::Nobody);
    }

    #[test]
    fn the_end_of_input_cancels_only_at_a_terminal() {
        assert_eq!(read_reply(reader(b"", None), false), Reply::Nobody);
        assert_eq!(read_reply(reader(b"", None), true), Reply::Cancelled);
        // A last line without its newline is still an answer.
        assert_eq!(
            read_reply(reader(b"abc", None), true),
            Reply::Line("abc".to_owned())
        );
    }

    #[test]
    fn y_and_n_answer_in_any_case_and_nothing_else_does() {
        let plain = Letters::default();
        assert_eq!(yes_no("y", plain), Some(true));
        assert_eq!(yes_no("Y", plain), Some(true));
        assert_eq!(yes_no("n", plain), Some(false));
        assert_eq!(yes_no("N", plain), Some(false));
        for other in ["", "yes", "no", "j", "1", "yn", " y"] {
            assert_eq!(yes_no(other, plain), None, "{other:?}");
        }
    }

    #[test]
    fn a_language_adds_letters_without_losing_y_and_n() {
        let german = Letters {
            yes: &["j", "ja"],
            no: &["nein"],
        };
        assert_eq!(yes_no("J", german), Some(true));
        assert_eq!(yes_no("ja", german), Some(true));
        assert_eq!(yes_no("Nein", german), Some(false));
        assert_eq!(yes_no("y", german), Some(true));
        assert_eq!(yes_no("n", german), Some(false));
        assert_eq!(yes_no("o", german), None);
    }

    /// A made-up language that answers with j and x, and selects with t and k.
    fn xx() -> &'static Catalogue {
        let text = "msgctxt \"answer letter\"\nmsgid \"y\"\nmsgstr \"j\"\n\
                    msgctxt \"answer letter\"\nmsgid \"n\"\nmsgstr \"x\"\n\
                    msgctxt \"select letter\"\nmsgid \"a\"\nmsgstr \"t\"\n\
                    msgctxt \"select letter\"\nmsgid \"n\"\nmsgstr \"k\"\n\
                    msgid \"Enter {yes} or {no}.\"\nmsgstr \"Xenter {no} xor {yes}.\"\n";
        Box::leak(Box::new(Catalogue::parse(text).unwrap()))
    }

    #[test]
    fn a_translation_names_its_answers_and_y_and_n_still_count() {
        with_catalogue(xx(), || {
            let (yes, no) = (text::yes_letter(), text::no_letter());
            assert_eq!((yes, no), ("j", "x"));
            let letters = Letters {
                yes: &[yes],
                no: &[no],
            };
            for (reply, answer) in [("j", true), ("J", true), ("x", false), ("X", false)] {
                assert_eq!(yes_no(reply, letters), Some(answer), "{reply}");
            }
            assert_eq!(yes_no("y", letters), Some(true));
            assert_eq!(yes_no("N", letters), Some(false));
            assert_eq!(yes_no("t", letters), None);

            assert_eq!(confirm_hint(yes, no, true), "[J/x]");
            assert_eq!(confirm_hint(yes, no, false), "[j/X]");
            assert_eq!(
                translate!("Enter {yes} or {no}.", yes, no),
                "Xenter x xor j."
            );
        });

        let (yes, no) = (text::yes_letter(), text::no_letter());
        assert_eq!(confirm_hint(yes, no, true), "[Y/n]");
        assert_eq!(confirm_hint(yes, no, false), "[y/N]");
        assert_eq!(translate!("Enter {yes} or {no}.", yes, no), "Enter y or n.");
    }

    #[test]
    fn a_translation_names_its_select_letters_and_a_and_n_still_count() {
        with_catalogue(xx(), || {
            let (all, none) = (all_letter(), none_letter());
            assert_eq!((all, none), ("t", "k"));
            for (reply, fill) in [("t", true), ("T", true), ("k", false), ("K", false)] {
                assert_eq!(all_or_none(reply, all, none), Some(fill), "{reply}");
            }
            assert_eq!(all_or_none("a", all, none), Some(true));
            assert_eq!(all_or_none("N", all, none), Some(false));
            for other in ["1 3", "j", "tk", ""] {
                assert_eq!(all_or_none(other, all, none), None, "{other:?}");
            }
        });

        let (all, none) = (all_letter(), none_letter());
        assert_eq!(all_or_none("A", all, none), Some(true));
        assert_eq!(all_or_none("n", all, none), Some(false));
        assert_eq!(all_or_none("t", all, none), None);
    }

    #[test]
    fn columns_line_up_whatever_the_width_of_a_character() {
        let item = |label: &str| SelectItem {
            label: label.to_owned(),
            status: "installed".to_owned(),
            description: String::new(),
        };
        assert_eq!(
            select_line(1, &item("SimHub"), true),
            format!("   1) [x] {:<24} installed", "SimHub")
        );
        assert_eq!(summary_name("Wine"), format!("  {:<24} ", "Wine"));

        // The status starts in the same column after a label of wide characters.
        let column = |line: String| text::width(line.split("installed").next().unwrap());
        assert_eq!(
            column(select_line(2, &item("日本語のアプリ"), false)),
            column(select_line(1, &item("SimHub"), true))
        );
        assert_eq!(
            text::width(&summary_name("ワイン (größe)")),
            text::width(&summary_name("Wine"))
        );
    }

    #[test]
    fn an_interrupted_read_cancels() {
        let ctrl_c = Some(io::ErrorKind::Interrupted);
        assert_eq!(read_reply(reader(b"", ctrl_c), false), Reply::Cancelled);
        assert_eq!(read_reply(reader(b"ab", ctrl_c), true), Reply::Cancelled);
    }
}
