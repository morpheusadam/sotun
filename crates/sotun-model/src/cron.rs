//! A small cron parser for scheduled jobs. Five fields, evaluated in UTC (or in a fixed offset, see `with_offset`):
//! `minute hour day-of-month month day-of-week`.
//!
//! Each field takes `*`, `*/n`, `a`, `a-b`, `a-b/n`, `a/n` and comma lists of those. Day-of-week is
//! `0-7` (0 and 7 are Sunday). When both day-of-month and day-of-week are restricted, a time
//! matches when either one matches (classic cron). The macros `@hourly @daily @weekly @monthly
//! @yearly` are accepted.

use time::{Duration, OffsetDateTime};

/// A parsed schedule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cron {
    minute: u64,
    hour: u32,
    dom: u32,
    month: u16,
    dow: u8,
    dom_any: bool,
    dow_any: bool,
    offset: time::UtcOffset,
}

/// Parse a fixed UTC offset such as `+03:30`, `-05:00` or `Z` (no daylight saving).
pub fn parse_offset(src: &str) -> Result<time::UtcOffset, String> {
    let src = src.trim();
    if src == "Z" || src == "UTC" {
        return Ok(time::UtcOffset::UTC);
    }
    let bad = || format!("`{src}` is not a UTC offset like +03:30 or -05:00");
    let sign: i8 = match src.chars().next() {
        Some('+') => 1,
        Some('-') => -1,
        _ => return Err(bad()),
    };
    let (h, m) = src[1..].split_once(':').ok_or_else(bad)?;
    let (h, m): (i8, i8) = (h.parse().map_err(|_| bad())?, m.parse().map_err(|_| bad())?);
    if !(0..=14).contains(&h) || !(0..60).contains(&m) {
        return Err(bad());
    }
    time::UtcOffset::from_hms(sign * h, sign * m, 0).map_err(|_| bad())
}

impl Cron {
    /// Evaluate the five fields in this fixed UTC offset instead of UTC.
    pub fn with_offset(mut self, offset: time::UtcOffset) -> Cron {
        self.offset = offset;
        self
    }

    /// Parse a schedule. The error says which field is wrong and why.
    pub fn parse(src: &str) -> Result<Cron, String> {
        let src = src.trim();
        let expanded = match src {
            "@hourly" => "0 * * * *",
            "@daily" | "@midnight" => "0 0 * * *",
            "@weekly" => "0 0 * * 0",
            "@monthly" => "0 0 1 * *",
            "@yearly" | "@annually" => "0 0 1 1 *",
            s => s,
        };
        let parts: Vec<&str> = expanded.split_whitespace().collect();
        if parts.len() != 5 {
            return Err(format!(
                "expected 5 fields (minute hour day-of-month month day-of-week), found {}",
                parts.len()
            ));
        }
        let minute = field(parts[0], 0, 59, "minute")?;
        let hour = field(parts[1], 0, 23, "hour")?;
        let dom = field(parts[2], 1, 31, "day-of-month")?;
        let month = field(parts[3], 1, 12, "month")?;
        let dow_raw = field(parts[4], 0, 7, "day-of-week")?;
        // 7 is Sunday too
        let dow = (if dow_raw >> 7 & 1 == 1 {
            (dow_raw & 0x7f) | 1
        } else {
            dow_raw & 0x7f
        }) as u8;
        Ok(Cron {
            minute,
            hour: hour as u32,
            dom: dom as u32,
            month: month as u16,
            dow,
            offset: time::UtcOffset::UTC,
            // like Vixie cron, a field that starts with `*` (also `*/n`) leaves the day to the
            // other field instead of OR-ing the two (COR-5)
            dom_any: parts[2].starts_with('*'),
            dow_any: parts[4].starts_with('*'),
        })
    }

    /// Does the minute of `t` (in the schedule offset, UTC by default) match?
    pub fn matches(&self, t: OffsetDateTime) -> bool {
        let t = t.to_offset(self.offset);
        if self.minute >> t.minute() & 1 == 0
            || self.hour >> t.hour() & 1 == 0
            || self.month >> (t.month() as u8) & 1 == 0
        {
            return false;
        }
        let dom_ok = self.dom >> t.day() & 1 == 1;
        let dow_ok = self.dow >> t.weekday().number_days_from_sunday() & 1 == 1;
        // Vixie cron: when either day field starts with `*` both must match (a bare `*` matches
        // every day), otherwise either one is enough
        if self.dom_any || self.dow_any {
            dom_ok && dow_ok
        } else {
            dom_ok || dow_ok
        }
    }

    /// The most recent matching minute at or before `now`, looking back at most `lookback_min`
    /// minutes. The result has seconds and nanoseconds cleared.
    pub fn latest_slot(&self, now: OffsetDateTime, lookback_min: u32) -> Option<OffsetDateTime> {
        let now = now.to_offset(self.offset);
        let base = now.replace_second(0).ok()?.replace_nanosecond(0).ok()?;
        (0..=lookback_min as i64)
            .map(|i| base - Duration::minutes(i))
            .find(|t| self.matches(*t))
    }
}

/// Parse one field into a bit set (bit n = value n allowed).
fn field(src: &str, lo: u32, hi: u32, name: &str) -> Result<u64, String> {
    let mut bits = 0u64;
    for item in src.split(',') {
        if item.is_empty() {
            return Err(format!("{name}: empty list item in `{src}`"));
        }
        let (range, step) = match item.split_once('/') {
            Some((r, s)) => {
                let n: u32 = s
                    .parse()
                    .map_err(|_| format!("{name}: step `{s}` is not a number"))?;
                if n == 0 {
                    return Err(format!("{name}: step must be at least 1"));
                }
                (r, n)
            }
            None => (item, 1),
        };
        let (from, to) = if range == "*" {
            (lo, hi)
        } else if let Some((a, b)) = range.split_once('-') {
            (num(a, name)?, num(b, name)?)
        } else {
            let v = num(range, name)?;
            // `a/n` means from a to the end
            if item.contains('/') { (v, hi) } else { (v, v) }
        };
        if from < lo || to > hi || from > to {
            return Err(format!("{name}: `{item}` is outside {lo}-{hi}"));
        }
        let mut v = from;
        while v <= to {
            bits |= 1u64 << v;
            v += step;
        }
    }
    Ok(bits)
}

fn num(s: &str, name: &str) -> Result<u32, String> {
    s.parse()
        .map_err(|_| format!("{name}: `{s}` is not a number"))
}

#[cfg(test)]
mod tests {
    use super::Cron;
    use time::{Date, Month};

    /// 2026-01-`day` 03:00 UTC (1 Jan 2026 is a Thursday, 5 Jan a Monday).
    fn jan(day: u8) -> time::OffsetDateTime {
        Date::from_calendar_date(2026, Month::January, day)
            .unwrap()
            .with_hms(3, 0, 0)
            .unwrap()
            .assume_utc()
    }

    #[test]
    fn a_stepped_day_field_leaves_the_day_to_the_other_field() {
        // COR-5: `*/2` is unrestricted like `*`, so the weekday decides alone
        let c = Cron::parse("0 3 */2 * 1").unwrap();
        assert!(c.matches(jan(5)), "Monday the 5th");
        assert!(!c.matches(jan(3)), "Saturday the 3rd is not a Monday");
        let c = Cron::parse("0 3 1 * */2").unwrap();
        assert!(c.matches(jan(1)), "the 1st (a Thursday)");
        assert!(!c.matches(jan(3)), "Saturday the 3rd is not the 1st");
        let c = Cron::parse("0 3 */2 * *").unwrap();
        assert!(c.matches(jan(3)) && !c.matches(jan(4)), "every other day");
    }

    #[test]
    fn two_restricted_day_fields_match_either() {
        let c = Cron::parse("0 3 1 * 1").unwrap();
        assert!(c.matches(jan(1)) && c.matches(jan(5)));
        assert!(!c.matches(jan(6)));
    }

    #[test]
    fn fixed_offset_shifts_the_hour() {
        use super::{Duration, OffsetDateTime, parse_offset};
        let at = |h: i64, m: i64| OffsetDateTime::UNIX_EPOCH + Duration::minutes(h * 60 + m);
        let c = Cron::parse("30 9 * * *")
            .unwrap()
            .with_offset(parse_offset("+03:30").unwrap());
        // 09:30 Tehran = 06:00 UTC
        assert!(c.matches(at(6, 0)));
        assert!(!c.matches(at(9, 30)));
        assert!(parse_offset("+25:00").is_err() && parse_offset("tehran").is_err());
    }
}
