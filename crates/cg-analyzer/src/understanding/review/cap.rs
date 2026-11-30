//! Review module cap (`CG_REVIEW_MODULE_CAP`): how many modules one run
//! reviews (`N = min(modules, cap)`); `0` skips the review sessions.

/// Environment variable holding the cap.
pub const ENV: &str = "CG_REVIEW_MODULE_CAP";
/// Modules reviewed when the variable is unset or invalid.
pub const DEFAULT: usize = 10;

/// Parse the cap: a non-negative decimal integer; anything else is `None`
/// (the caller falls back to [`DEFAULT`] and warns).
pub fn parse(raw: &str) -> Option<usize> {
    let raw = raw.trim();
    (!raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit()))
        .then(|| raw.parse().ok())
        .flatten()
}

/// `CG_REVIEW_MODULE_CAP`; unset or invalid → [`DEFAULT`] (invalid warns).
pub fn from_env() -> usize {
    match std::env::var(ENV) {
        Ok(raw) => parse(&raw).unwrap_or_else(|| {
            tracing::warn!(value = %raw, "invalid CG_REVIEW_MODULE_CAP; using {DEFAULT}");
            DEFAULT
        }),
        Err(_) => DEFAULT,
    }
}

/// The reviewed part of a module list: its first `min(len, cap)` entries
/// (the list is the deterministic `list_modules` ranking).
pub fn select<T>(modules: &[T], cap: usize) -> &[T] {
    &modules[..modules.len().min(cap)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cap_parses_non_negative_integers_only() {
        assert_eq!(parse("0"), Some(0));
        assert_eq!(parse("3"), Some(3));
        assert_eq!(parse(" 7 "), Some(7));
        assert_eq!(parse(""), None);
        assert_eq!(parse("-1"), None);
        assert_eq!(parse("1.5"), None);
        assert_eq!(parse("ten"), None);
        assert_eq!(parse("+2"), None);
        assert_eq!(parse("99999999999999999999"), None, "overflow");
    }

    #[test]
    fn select_truncates_to_the_cap() {
        let modules = ["a", "b", "c"];
        assert_eq!(select(&modules, 0), &[] as &[&str]);
        assert_eq!(select(&modules, 2), &["a", "b"]);
        assert_eq!(select(&modules, 10), &modules);
        let none: [u8; 0] = [];
        assert!(select(&none, 4).is_empty());
    }
}
