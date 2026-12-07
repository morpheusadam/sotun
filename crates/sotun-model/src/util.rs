//! Small helpers shared by the loader, the validator and the store: "did you mean", and strict
//! syntax checks for dates, datetimes and decimal strings (money is never a float).

/// Closest candidate to `word` (Jaro-Winkler >= 0.8), for "did you mean" hints.
pub fn suggest<'a>(word: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let mut best: Option<&'a str> = None;
    let mut best_score = 0.0_f64;
    for c in candidates {
        if c == word {
            continue;
        }
        let s = strsim::jaro_winkler(word, c);
        if s > best_score {
            best_score = s;
            best = Some(c);
        }
    }
    if best_score >= 0.8 { best } else { None }
}

/// `1.2.3` or `1.2.3-beta.1` (semver shape, no build metadata needed but tolerated).
pub fn is_semver(s: &str) -> bool {
    let core_end = s.find(['-', '+']).unwrap_or(s.len());
    let (core, rest) = s.split_at(core_end);
    let parts: Vec<&str> = core.split('.').collect();
    let nums_ok = parts.len() == 3
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.bytes().all(|b| b.is_ascii_digit())
                && (p.len() == 1 || !p.starts_with('0'))
        });
    let rest_ok = rest.is_empty()
        || (rest.len() > 1
            && rest[1..]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'+'));
    nums_ok && rest_ok
}

fn digits(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn is_leap(y: u32) -> bool {
    (y.is_multiple_of(4) && !y.is_multiple_of(100)) || y.is_multiple_of(400)
}

/// `YYYY-MM-DD`, a real calendar day.
pub fn is_date(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let (Some(y), Some(m), Some(d)) = (digits(&s[0..4]), digits(&s[5..7]), digits(&s[8..10]))
    else {
        return false;
    };
    let dim = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(y) => 29,
        2 => 28,
        _ => return false,
    };
    (1..=dim).contains(&d)
}

/// RFC 3339 timestamp with an explicit zone: `2026-12-08T10:30:00Z`, `...:00.123+01:00`.
pub fn is_datetime(s: &str) -> bool {
    let Some((date, time)) = s.split_once(['T', 't']) else {
        return false;
    };
    if !is_date(date) {
        return false;
    }
    let (clock, zone) = match time.find(['Z', 'z', '+', '-']) {
        Some(i) => time.split_at(i),
        None => return false,
    };
    let (hms, frac) = match clock.split_once('.') {
        Some((h, f)) => (h, Some(f)),
        None => (clock, None),
    };
    if let Some(f) = frac
        && (f.is_empty() || f.len() > 9 || !f.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    let hb: Vec<&str> = hms.split(':').collect();
    if hb.len() != 3 || hb.iter().any(|p| p.len() != 2) {
        return false;
    }
    let (Some(h), Some(m), Some(sec)) = (digits(hb[0]), digits(hb[1]), digits(hb[2])) else {
        return false;
    };
    if h > 23 || m > 59 || sec > 60 {
        return false;
    }
    if zone.eq_ignore_ascii_case("z") {
        return true;
    }
    let sign_ok = zone.starts_with('+') || zone.starts_with('-');
    let zb: Vec<&str> = zone[1..].split(':').collect();
    sign_ok
        && zb.len() == 2
        && zb.iter().all(|p| p.len() == 2)
        && matches!((digits(zb[0]), digits(zb[1])), (Some(h), Some(m)) if h <= 23 && m <= 59)
}

/// Shape of a plain decimal literal `[+-]?digits[.digits]` (no exponent, no separators).
///
/// Returns `(integer_digits, fraction_digits)` where leading zeros of the integer part and
/// trailing zeros of the fraction are not counted, so `"007.500"` is `(1, 1)`.
pub fn decimal_shape(s: &str) -> Option<(usize, usize)> {
    let body = s.strip_prefix(['-', '+']).unwrap_or(s);
    let (int, frac) = match body.split_once('.') {
        Some((i, f)) => (i, f),
        None => (body, ""),
    };
    if int.is_empty()
        || !int.bytes().all(|b| b.is_ascii_digit())
        || !frac.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    if body.contains('.') && frac.is_empty() {
        return None;
    }
    let int_digits = int.trim_start_matches('0').len();
    let frac_digits = frac.trim_end_matches('0').len();
    Some((int_digits, frac_digits))
}
