//! Ordering of sangria Wine tags such as `sangria-11.18-pre3`.

use std::cmp::Ordering;

#[derive(Debug, PartialEq, Eq)]
struct Key {
    version: Vec<u64>,
    /// `None` for a full release, which sorts after every prerelease of it.
    pre: Option<u64>,
}

fn key(tag: &str) -> Option<Key> {
    let start = tag.find(|c: char| c.is_ascii_digit())?;
    let rest = &tag[start..];

    let (version, pre) = match rest.split_once('-') {
        Some((version, pre)) => {
            let n = pre.strip_prefix("pre").or_else(|| pre.strip_prefix("rc"))?;
            (version, Some(parse_number(n)?))
        }
        None => (rest, None),
    };

    let version = version
        .split('.')
        .map(parse_number)
        .collect::<Option<Vec<_>>>()?;

    Some(Key { version, pre })
}

fn parse_number(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// `None` when either tag is not a version this understands.
pub fn compare(a: &str, b: &str) -> Option<Ordering> {
    let (a, b) = (key(a)?, key(b)?);

    Some(
        a.version
            .cmp(&b.version)
            .then_with(|| match (a.pre, b.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(&b),
            }),
    )
}

/// Whether `version` is `min` or newer, `None` when they cannot be compared.
pub fn at_least(version: &str, min: &str) -> Option<bool> {
    compare(version, min).map(|o| o != Ordering::Less)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prerelease_sorts_before_its_release() {
        assert_eq!(
            compare("sangria-11.18-pre3", "sangria-11.18"),
            Some(Ordering::Less)
        );
        assert_eq!(
            compare("sangria-11.18", "sangria-11.18-pre3"),
            Some(Ordering::Greater)
        );
    }

    #[test]
    fn numeric_ordering() {
        assert_eq!(
            compare("sangria-11.9", "sangria-11.18-pre1"),
            Some(Ordering::Less)
        );
        assert_eq!(
            compare("sangria-11.18-pre10", "sangria-11.18-pre9"),
            Some(Ordering::Greater)
        );
        assert_eq!(compare("11.17", "sangria-11.17"), Some(Ordering::Equal));
    }

    #[test]
    fn unparseable() {
        assert_eq!(compare("(unknown version)", "sangria-11.17"), None);
        assert_eq!(compare("sangria-11.17-beta1", "sangria-11.17"), None);
        assert_eq!(compare("", "sangria-11.17"), None);
        assert_eq!(
            at_least("sangria-11.18-pre3", "sangria-11.18-pre3"),
            Some(true)
        );
        assert_eq!(at_least("sangria-11.17", "sangria-11.18-pre3"), Some(false));
    }
}
