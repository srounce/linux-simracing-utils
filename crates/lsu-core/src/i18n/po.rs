//! Reads a gettext `.po` file into a catalogue. Only std is used here,
//! because the build script includes this file to check `po/*.po`.

use std::collections::HashMap;

/// Joins a context to its msgid in a catalogue key, as in `.mo` files.
const CONTEXT_SEP: char = '\u{4}';

/// The translations of one language.
#[derive(Debug)]
pub struct Catalogue {
    /// Every form of each translated message, by msgid or context and msgid.
    messages: HashMap<String, Vec<String>>,
    rule: Rule,
}

impl Catalogue {
    /// The error names the line it is about.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut rule = Rule::default();
        let mut messages = HashMap::new();
        for entry in entries(text)? {
            if entry.context.is_none() && entry.id.is_empty() {
                if let Some(forms) = header(&entry.forms.concat(), "Plural-Forms") {
                    rule = Rule::parse(forms).map_err(|err| format!("Plural-Forms: {err}"))?;
                }
                continue;
            }
            let wanted = if entry.plural.is_some() {
                rule.count
            } else {
                1
            };
            let translated =
                entry.forms.len() >= wanted && entry.forms.iter().all(|f| !f.is_empty());
            if entry.fuzzy || !translated {
                continue;
            }
            if let Some(name) = entry.unknown_placeholder() {
                return Err(format!(
                    "line {}: the msgstr has {{{name}}}, which the msgid does not have",
                    entry.line
                ));
            }
            messages.insert(key(entry.context.as_deref(), &entry.id), entry.forms);
        }
        Ok(Self { messages, rule })
    }

    pub fn get(&self, context: Option<&str>, id: &str) -> Option<&str> {
        let forms = match context {
            None => self.messages.get(id),
            Some(_) => self.messages.get(&key(context, id)),
        }?;
        forms.first().map(String::as_str)
    }

    /// The form for a count of `n`, chosen by the `Plural-Forms` header.
    pub fn get_plural(&self, context: Option<&str>, id: &str, n: u64) -> Option<&str> {
        let forms = match context {
            None => self.messages.get(id),
            Some(_) => self.messages.get(&key(context, id)),
        }?;
        forms.get(self.rule.form(n)).map(String::as_str)
    }
}

fn key(context: Option<&str>, id: &str) -> String {
    match context {
        Some(context) => format!("{context}{CONTEXT_SEP}{id}"),
        None => id.to_owned(),
    }
}

/// The value of one `Name: value` line of the header entry.
fn header<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    text.lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(key, _)| key.trim().eq_ignore_ascii_case(name))
        .map(|(_, value)| value.trim())
}

/// The names of the `{name}` placeholders of `text`, as `fill` reads them.
fn placeholders(text: &str) -> Vec<&str> {
    let mut names = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(['{', '}']) {
        let from = &rest[at..];
        let brace = &from[..1];
        if from[1..].starts_with(brace) {
            rest = &from[2..];
            continue;
        }
        match from[1..].split_once('}') {
            Some((name, after)) if brace == "{" && !name.contains('{') => {
                names.push(name);
                rest = after;
            }
            _ => rest = &from[1..],
        }
    }
    names
}

/// One entry of a `.po` file, as written.
#[derive(Debug, Default)]
pub(super) struct Entry {
    pub(super) context: Option<String>,
    pub(super) id: String,
    /// The msgid_plural of an entry that has one.
    pub(super) plural: Option<String>,
    pub(super) forms: Vec<String>,
    fuzzy: bool,
    /// The line of its msgid.
    line: usize,
}

impl Entry {
    /// A placeholder of a msgstr that the program has no value for. A form
    /// may use the values of either msgid, and may leave any out.
    fn unknown_placeholder(&self) -> Option<&str> {
        let mut known = placeholders(&self.id);
        known.extend(self.plural.iter().flat_map(|plural| placeholders(plural)));
        let mut used = self.forms.iter().flat_map(|form| placeholders(form));
        used.find(|name| !known.contains(name))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Field {
    None,
    Context,
    Id,
    IdPlural,
    Form,
}

pub(super) fn entries(text: &str) -> Result<Vec<Entry>, String> {
    let mut done = Vec::new();
    let mut entry = Entry::default();
    let mut field = Field::None;
    let mut ignored = String::new();

    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    for (number, line) in text.lines().enumerate() {
        let fail = |what: &str| format!("line {}: {what}", number + 1);
        let line = line.trim();
        // An entry ends at a blank line, or where the next one starts.
        let starts_entry = line.starts_with('#') || line.starts_with("msgctxt") || {
            line.starts_with("msgid")
                && !line.starts_with("msgid_plural")
                && field != Field::Context
        };
        if field == Field::Form && (line.is_empty() || starts_entry) {
            done.push(std::mem::take(&mut entry));
            field = Field::None;
        }
        if line.is_empty() || line.starts_with("#~") {
            continue;
        }
        if let Some(flags) = line.strip_prefix("#,") {
            entry.fuzzy |= flags.split(',').any(|flag| flag.trim() == "fuzzy");
            continue;
        }
        if line.starts_with('#') {
            continue;
        }

        let (keyword, quoted) = match line.find('"') {
            Some(at) => (line[..at].trim(), &line[at..]),
            None => return Err(fail("expected a quoted string")),
        };
        let value = unquote(quoted).map_err(|err| fail(&err))?;
        let target = match keyword {
            "" => match field {
                Field::None => return Err(fail("a string with no keyword before it")),
                Field::Context => entry.context.as_mut().unwrap_or(&mut ignored),
                Field::Id => &mut entry.id,
                Field::IdPlural => entry.plural.as_mut().unwrap_or(&mut ignored),
                Field::Form => entry.forms.last_mut().unwrap_or(&mut ignored),
            },
            "msgctxt" if field == Field::None => {
                field = Field::Context;
                entry.context.insert(String::new())
            }
            "msgid" if matches!(field, Field::None | Field::Context) => {
                field = Field::Id;
                entry.line = number + 1;
                &mut entry.id
            }
            "msgid_plural" if field == Field::Id => {
                field = Field::IdPlural;
                entry.plural.insert(String::new())
            }
            "msgstr" if field == Field::Id => {
                field = Field::Form;
                entry.forms.push(String::new());
                entry.forms.last_mut().unwrap_or(&mut ignored)
            }
            _ if matches!(field, Field::IdPlural | Field::Form) && entry.plural.is_some() => {
                let index = keyword
                    .strip_prefix("msgstr[")
                    .and_then(|rest| rest.strip_suffix(']'))
                    .and_then(|index| index.parse::<usize>().ok());
                if index != Some(entry.forms.len()) {
                    return Err(fail(&format!("unexpected {keyword}")));
                }
                field = Field::Form;
                entry.forms.push(String::new());
                entry.forms.last_mut().unwrap_or(&mut ignored)
            }
            _ => return Err(fail(&format!("unexpected {keyword}"))),
        };
        target.push_str(&value);
    }
    match field {
        Field::None => {}
        Field::Form => done.push(entry),
        _ => return Err("the last entry has no msgstr".to_owned()),
    }
    Ok(done)
}

/// The text of a double-quoted string with C escapes.
fn unquote(quoted: &str) -> Result<String, String> {
    let inner = quoted
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .ok_or("a string is not closed")?;
    let mut text = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Err("a quote inside a string needs a backslash".to_owned()),
            '\\' => text.push(match chars.next() {
                Some('n') => '\n',
                Some('t') => '\t',
                Some('r') => '\r',
                Some('a') => '\u{7}',
                Some('b') => '\u{8}',
                Some('f') => '\u{c}',
                Some('v') => '\u{b}',
                Some(c @ ('"' | '\\' | '\'' | '?')) => c,
                Some(c) => return Err(format!("unknown escape \\{c}")),
                None => return Err("a string is not closed".to_owned()),
            }),
            c => text.push(c),
        }
    }
    Ok(text)
}

/// The `Plural-Forms` header: how many forms, and which one a count takes.
#[derive(Debug)]
struct Rule {
    count: usize,
    form: Expr,
}

impl Default for Rule {
    /// The rule of English, for a catalogue that names none.
    fn default() -> Self {
        let not_one = Expr::Binary(Op::Ne, Box::new(Expr::N), Box::new(Expr::Number(1)));
        Self {
            count: 2,
            form: not_one,
        }
    }
}

impl Rule {
    fn parse(header: &str) -> Result<Self, String> {
        let part = |name: &str| {
            header
                .split(';')
                .filter_map(|part| part.split_once('='))
                .find(|(key, _)| key.trim() == name)
                .map(|(_, value)| value.trim())
                .ok_or(format!("no {name}"))
        };
        let count = part("nplurals")?
            .parse::<usize>()
            .ok()
            .filter(|count| (1..=8).contains(count))
            .ok_or("nplurals is not a number from 1 to 8")?;
        // `split_once` cut at the first `=`, so comparisons need the rest back.
        let start = header.find("plural=").ok_or("no plural")? + "plural=".len();
        let source = header[start..].split(';').next().unwrap_or_default();
        let mut parser = Parser {
            rest: source.as_bytes(),
            depth: 0,
        };
        let form = parser.ternary()?;
        parser.skip_spaces();
        if !parser.rest.is_empty() {
            return Err(format!("cannot read the plural rule '{source}'"));
        }
        Ok(Self { count, form })
    }

    fn form(&self, n: u64) -> usize {
        usize::try_from(self.form.value(n)).unwrap_or(usize::MAX)
    }
}

#[derive(Debug, Clone, Copy)]
enum Op {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

#[derive(Debug)]
enum Expr {
    N,
    Number(u64),
    Not(Box<Expr>),
    Binary(Op, Box<Expr>, Box<Expr>),
    If(Box<Expr>, Box<Expr>, Box<Expr>),
}

impl Expr {
    fn value(&self, n: u64) -> u64 {
        match self {
            Self::N => n,
            Self::Number(number) => *number,
            Self::Not(inner) => u64::from(inner.value(n) == 0),
            Self::If(test, yes, no) => {
                if test.value(n) != 0 {
                    yes.value(n)
                } else {
                    no.value(n)
                }
            }
            Self::Binary(op, left, right) => {
                let (a, b) = (left.value(n), right.value(n));
                match op {
                    Op::Or => u64::from(a != 0 || b != 0),
                    Op::And => u64::from(a != 0 && b != 0),
                    Op::Eq => u64::from(a == b),
                    Op::Ne => u64::from(a != b),
                    Op::Lt => u64::from(a < b),
                    Op::Le => u64::from(a <= b),
                    Op::Gt => u64::from(a > b),
                    Op::Ge => u64::from(a >= b),
                    Op::Add => a.wrapping_add(b),
                    Op::Sub => a.wrapping_sub(b),
                    Op::Mul => a.wrapping_mul(b),
                    Op::Div => a.checked_div(b).unwrap_or(0),
                    Op::Rem => a.checked_rem(b).unwrap_or(0),
                }
            }
        }
    }
}

/// Binary operators from loosest to tightest, as C ranks them.
const LEVELS: [&[(&str, Op)]; 6] = [
    &[("||", Op::Or)],
    &[("&&", Op::And)],
    &[("==", Op::Eq), ("!=", Op::Ne)],
    &[("<=", Op::Le), (">=", Op::Ge), ("<", Op::Lt), (">", Op::Gt)],
    &[("+", Op::Add), ("-", Op::Sub)],
    &[("*", Op::Mul), ("/", Op::Div), ("%", Op::Rem)],
];

/// Reads the C expression of a plural rule.
struct Parser<'a> {
    rest: &'a [u8],
    depth: usize,
}

impl Parser<'_> {
    fn skip_spaces(&mut self) {
        let spaces = self.rest.iter().take_while(|b| b.is_ascii_whitespace());
        self.rest = &self.rest[spaces.count()..];
    }

    fn take(&mut self, token: &str) -> bool {
        self.skip_spaces();
        let found = self.rest.starts_with(token.as_bytes());
        if found {
            self.rest = &self.rest[token.len()..];
        }
        found
    }

    fn ternary(&mut self) -> Result<Expr, String> {
        // A header is input from a file, so nesting is bounded.
        self.depth += 1;
        if self.depth > 64 {
            return Err("the plural rule nests too deep".to_owned());
        }
        let test = self.binary(0)?;
        let expr = if self.take("?") {
            let yes = self.ternary()?;
            if !self.take(":") {
                return Err("the plural rule has ? without :".to_owned());
            }
            Expr::If(Box::new(test), Box::new(yes), Box::new(self.ternary()?))
        } else {
            test
        };
        self.depth -= 1;
        Ok(expr)
    }

    fn binary(&mut self, level: usize) -> Result<Expr, String> {
        let Some(ops) = LEVELS.get(level) else {
            return self.unary();
        };
        let mut left = self.binary(level + 1)?;
        while let Some((_, op)) = ops.iter().find(|(token, _)| self.take(token)) {
            let right = self.binary(level + 1)?;
            left = Expr::Binary(*op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Expr, String> {
        // `!=` cannot start an operand, so a `!` here is always a negation.
        if self.take("!") {
            return Ok(Expr::Not(Box::new(self.unary()?)));
        }
        if self.take("(") {
            let inner = self.ternary()?;
            return match self.take(")") {
                true => Ok(inner),
                false => Err("the plural rule has ( without )".to_owned()),
            };
        }
        if self.take("n") {
            return Ok(Expr::N);
        }
        let digits = self.rest.iter().take_while(|b| b.is_ascii_digit()).count();
        let (number, rest) = self.rest.split_at(digits);
        self.rest = rest;
        std::str::from_utf8(number)
            .ok()
            .and_then(|number| number.parse().ok())
            .map(Expr::Number)
            .ok_or_else(|| "the plural rule has an operator with nothing after it".to_owned())
    }
}
