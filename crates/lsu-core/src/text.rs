//! Helpers for text the user reads.

use unicode_width::UnicodeWidthStr as _;

use crate::tr;

/// `items` as one list inside a sentence, such as "a, b, c".
pub fn join<I>(items: I) -> String
where
    I: IntoIterator,
    I::Item: AsRef<str>,
{
    // Goes between the items of a list inside a sentence, as in "a, b, c".
    let separator = tr!("list separator" => ", ");
    let mut list = String::new();
    for (index, item) in items.into_iter().enumerate() {
        if index > 0 {
            list.push_str(separator);
        }
        list.push_str(item.as_ref());
    }
    list
}

/// The key that answers yes in the active language, besides `y`.
pub fn yes_letter() -> &'static str {
    // The single key a user presses to answer yes to a question. It is shown
    // in hints such as [y/N]. One lowercase letter. y always works as well.
    tr!("answer letter" => "y")
}

/// The key that answers no in the active language, besides `n`.
pub fn no_letter() -> &'static str {
    // The single key a user presses to answer no to a question. It is shown
    // in hints such as [y/N]. One lowercase letter. n always works as well.
    tr!("answer letter" => "n")
}

/// How many terminal columns `text` takes.
pub fn width(text: &str) -> usize {
    text.width()
}

/// `text` with spaces after it until it takes `columns` terminal columns.
pub fn pad(text: &str, columns: usize) -> String {
    let spaces = columns.saturating_sub(width(text));
    format!("{text}{}", " ".repeat(spaces))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_is_joined_with_commas() {
        assert_eq!(join(Vec::<String>::new()), "");
        assert_eq!(join(["a"]), "a");
        assert_eq!(join([String::from("a"), String::from("b")]), "a, b");
        assert_eq!(join(["a", "b", "c"]), "a, b, c");
    }

    #[test]
    fn padding_counts_columns_not_bytes_or_chars() {
        assert_eq!(pad("abc", 5), format!("{:<5}", "abc"));
        assert_eq!(pad("abcdef", 3), "abcdef");
        assert_eq!(pad("größe", 7), "größe  ");
        // A wide character takes two columns.
        assert_eq!(width("日本"), 4);
        assert_eq!(pad("日本", 6), "日本  ");
        assert_eq!(pad("", 2), "  ");
    }
}
