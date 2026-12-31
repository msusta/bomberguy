//! Small helpers: randomness for tokens/seeds, string sanitizing, timestamps.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Non-cryptographic random u64 (SipHash keyed by the OS-seeded `RandomState`).
/// Good enough for LAN tokens and match seeds.
pub fn random_u64() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut h = RandomState::new().build_hasher();
    h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    h.write_u64(nanos);
    h.finish()
}

/// Trim, drop control/format characters, collapse whitespace runs, cap at `max` chars.
pub fn sanitize_text(s: &str, max: usize) -> String {
    let mut out = String::new();
    let mut count = 0;
    let mut last_space = false;
    for c in s.trim().chars() {
        if count >= max {
            break;
        }
        if c.is_whitespace() {
            if last_space {
                continue;
            }
            out.push(' ');
            last_space = true;
        } else if c.is_control() || is_invisible(c) {
            continue;
        } else {
            out.push(c);
            last_space = false;
        }
        count += 1;
    }
    out.trim_end().to_string()
}

/// Zero-width and bidi control characters that make names look identical or garbled.
fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}'
        | '\u{2066}'..='\u{2069}' | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}')
}

/// Sanitized player name, never empty.
pub fn sanitize_name(s: &str) -> String {
    let n = sanitize_text(s, bg_proto::MAX_NAME_LEN);
    if n.is_empty() {
        "Player".to_string()
    } else {
        n
    }
}

/// Make `wanted` unique against `taken` (case-insensitive) by appending " (n)".
/// The result stays within `MAX_NAME_LEN` chars.
pub fn dedupe_name(wanted: &str, taken: &[String]) -> String {
    let is_taken = |n: &str| taken.iter().any(|t| t.to_lowercase() == n.to_lowercase());
    if !is_taken(wanted) {
        return wanted.to_string();
    }
    for i in 2.. {
        let suffix = format!(" ({i})");
        let keep = bg_proto::MAX_NAME_LEN.saturating_sub(suffix.chars().count());
        let base: String = wanted.chars().take(keep).collect();
        let cand = format!("{}{suffix}", base.trim_end());
        if !is_taken(&cand) {
            return cand;
        }
    }
    unreachable!()
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `YYYY-MM-DDTHH-MM-SSZ` (UTC, no colons so it is a valid file name everywhere).
pub fn utc_timestamp(unix: u64) -> String {
    let days = (unix / 86_400) as i64;
    let secs = unix % 86_400;
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}-{:02}-{:02}Z",
        secs / 3600,
        (secs / 60) % 60,
        secs % 60
    )
}

/// Howard Hinnant's days-to-civil algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Minimal HTML escaping for the status page.
pub fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize() {
        assert_eq!(sanitize_name("  bob  "), "bob");
        assert_eq!(sanitize_name("a\u{0}b\nc\u{200B}d"), "ab cd");
        assert_eq!(sanitize_name("   "), "Player");
        assert_eq!(
            sanitize_name(&"x".repeat(100)).chars().count(),
            bg_proto::MAX_NAME_LEN
        );
        assert_eq!(sanitize_text("a    b", 10), "a b");
    }

    #[test]
    fn dedupe() {
        let taken = vec!["Bob".to_string(), "bob (2)".to_string()];
        assert_eq!(dedupe_name("Alice", &taken), "Alice");
        assert_eq!(dedupe_name("BOB", &taken), "BOB (3)");
        let long = "y".repeat(bg_proto::MAX_NAME_LEN);
        let d = dedupe_name(&long, std::slice::from_ref(&long));
        assert!(d.ends_with(" (2)"));
        assert_eq!(d.chars().count(), bg_proto::MAX_NAME_LEN);
    }

    #[test]
    fn timestamp() {
        assert_eq!(utc_timestamp(0), "1970-01-01T00-00-00Z");
        assert_eq!(utc_timestamp(1_700_000_000), "2023-11-14T22-13-20Z");
        assert_eq!(utc_timestamp(951_782_400), "2000-02-29T00-00-00Z");
    }

    #[test]
    fn random_differs() {
        assert_ne!(random_u64(), random_u64());
    }
}
