//! Helpers for text the user reads.

/// The wording for a count of `n`: `one` for exactly one, else `other`.
pub fn plural<T>(n: usize, one: T, other: T) -> T {
    if n == 1 {
        one
    } else {
        other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_is_singular() {
        assert_eq!(plural(0, "device", "devices"), "devices");
        assert_eq!(plural(1, "device", "devices"), "device");
        assert_eq!(plural(2, "device", "devices"), "devices");
        assert_eq!(plural(21, "device", "devices"), "devices");
        let n = 1;
        assert_eq!(
            plural(n, format!("{n} device"), format!("{n} devices")),
            "1 device"
        );
    }
}
