//! Deterministic file-name slugs for review reports.
//!
//! The mapping module -> slug must be injective: two modules of one run may
//! never share a report file. `/` becomes a single `-` and a literal `-` is
//! doubled, so `crates/cg-core` (`crates-cg--core`) and `crates/cg/core`
//! (`crates-cg-core`) stay apart. Module names that cannot become such a
//! slug (characters outside `[A-Za-z0-9_-]`, a first char that is not a
//! letter or digit, more than 64 chars) fall back to the FNV-1a hash of the
//! whole name: always a valid, stable slug, never a silent skip.

use cg_core::parser::fnv1a_hex;

/// Longest report slug (file names stay short and readable).
pub const MAX_SLUG: usize = 64;

/// Slug of one module name, or `None` only for a blank name.
pub fn slug_of(module: &str) -> Option<String> {
    let module = module.trim();
    if module.is_empty() {
        return None;
    }
    if let Some(slug) = plain_slug(module) {
        return Some(slug);
    }
    // Hash fallback: `u` + 16 hex chars, deterministic for the same name.
    Some(format!("u{}", fnv1a_hex(module.as_bytes())))
}

/// The injective plain-ASCII mapping, when it applies.
fn plain_slug(module: &str) -> Option<String> {
    let mut slug = String::new();
    for (i, segment) in module.split('/').enumerate() {
        if segment.is_empty() {
            return None;
        }
        if i > 0 {
            slug.push('-');
        }
        for ch in segment.chars() {
            match ch {
                '-' => slug.push_str("--"),
                c if c.is_ascii_alphanumeric() || c == '_' => slug.push(c),
                _ => return None,
            }
        }
    }
    valid_slug(&slug).then_some(slug)
}

/// Shape of a slug accepted in `review/<slug>.json`: starts with a letter or
/// digit, then ASCII alphanumeric / `_` / `-` (no dots: the only dot of the
/// file name is the one before `json`), at most [`MAX_SLUG`] chars.
pub fn valid_slug(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphanumeric())
        && s.len() <= MAX_SLUG
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_names_keep_their_shape_and_stay_injective() {
        assert_eq!(slug_of("web/src").as_deref(), Some("web-src"));
        assert_eq!(
            slug_of("crates/cg-core").as_deref(),
            Some("crates-cg--core")
        );
        assert_eq!(slug_of("crates/cg/core").as_deref(), Some("crates-cg-core"));
        assert_ne!(slug_of("crates/cg-core"), slug_of("crates/cg/core"));
        assert_ne!(slug_of("a-b"), slug_of("a/b"));
        assert_eq!(slug_of("  web/src  ").as_deref(), Some("web-src"));
    }

    #[test]
    fn unplain_names_hash_instead_of_being_dropped() {
        let slug = slug_of("模块/中文").expect("a slug for a unicode module");
        assert!(valid_slug(&slug), "{slug}");
        assert!(slug.starts_with('u') && slug.len() == 17);
        assert_eq!(slug, slug_of("模块/中文").unwrap(), "deterministic");
        assert!(valid_slug(&slug_of("bad name").unwrap()));
        assert!(valid_slug(
            &slug_of(&format!("a/{}", "x".repeat(80))).unwrap()
        ));
        assert_eq!(slug_of("   "), None);
    }

    #[test]
    fn valid_slug_rejects_shapes_the_gateway_never_writes() {
        for bad in [
            "",
            "-a",
            "a/b",
            "a.json.js",
            "a.json",
            "a b",
            "é",
            "_a",
            "..-etc",
        ] {
            assert!(!valid_slug(bad), "{bad:?}");
        }
        for good in [
            "a",
            "review-1",
            "mod_1",
            "u0123456789abcdef",
            "crates-cg--core",
        ] {
            assert!(valid_slug(good), "{good:?}");
        }
    }

    #[test]
    fn every_slug_of_a_name_is_a_valid_slug() {
        for name in ["../etc", ".hidden", "-x", "_x", "a.json", "web/dist.js"] {
            let slug = slug_of(name).expect("never skipped");
            assert!(valid_slug(&slug), "{name:?} -> {slug}");
            assert!(
                slug.starts_with('u'),
                "{name:?} -> {slug} is the hash fallback"
            );
        }
    }
}
