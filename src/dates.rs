use chrono::{Datelike, Local, NaiveDate};

use crate::ui::AppError;

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const SHORT: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

pub fn today() -> NaiveDate {
    Local::now().date_naive()
}

/// "22-Oct-2026" -> date. Exact format used by iEngage.
pub fn from_api(value: &str) -> Result<NaiveDate, AppError> {
    let parts: Vec<&str> = value.trim().split('-').collect();
    let bad = || {
        AppError::usage(
            "invalid date",
            "Use the format 22-Oct-2026.",
            "timesheet --help",
        )
    };
    if parts.len() != 3 {
        return Err(bad());
    }
    let day: u32 = parts[0].parse().map_err(|_| bad())?;
    let month = MONTHS
        .iter()
        .position(|m| m.eq_ignore_ascii_case(parts[1]))
        .ok_or_else(bad)?;
    let year: i32 = parts[2].parse().map_err(|_| bad())?;
    NaiveDate::from_ymd_opt(year, month as u32 + 1, day).ok_or_else(bad)
}

/// Accepts "2026-11-01" or "22-Oct-2026".
pub fn parse_any(value: &str) -> Result<NaiveDate, AppError> {
    let value = value.trim();
    if value.len() == 10 && value.chars().filter(|c| *c == '-').count() == 2 {
        let parts: Vec<&str> = value.split('-').collect();
        if let (Ok(y), Ok(m), Ok(d)) = (parts[0].parse(), parts[1].parse(), parts[2].parse()) {
            if let Some(date) = NaiveDate::from_ymd_opt(y, m, d) {
                return Ok(date);
            }
        }
    }
    from_api(value)
}

pub fn ymd(date: NaiveDate) -> String {
    date.format("%Y-%m-%d").to_string()
}

#[cfg(test)]
pub fn to_api(date: NaiveDate) -> String {
    format!(
        "{:02}-{}-{:04}",
        date.day(),
        MONTHS[date.month0() as usize],
        date.year()
    )
}

pub fn day_month(date: NaiveDate) -> String {
    format!("{:02} {}", date.day(), SHORT[date.month0() as usize])
}

pub fn weekday(date: NaiveDate) -> &'static str {
    WEEKDAYS[date.weekday().num_days_from_sunday() as usize]
}

pub fn day_label(date: NaiveDate) -> String {
    format!("{} {}", day_month(date), weekday(date))
}

pub fn short_day_label(date: NaiveDate) -> String {
    let wd = weekday(date);
    let wd = wd
        .chars()
        .enumerate()
        .map(|(i, c)| {
            if i == 0 {
                c.to_uppercase().next().unwrap_or(c)
            } else {
                c
            }
        })
        .collect::<String>();
    format!("{} {:02}", wd, date.day())
}

/// "Nov 22–30, 2026", with the year at both ends when it crosses years.
pub fn range_with_year(start: NaiveDate, end: NaiveDate) -> String {
    if start.year() != end.year() {
        return format!(
            "{}, {} – {}, {}",
            day_month(start),
            start.year(),
            day_month(end),
            end.year()
        );
    }
    let first = SHORT[start.month0() as usize];
    if start.month() == end.month() {
        format!("{} {}–{}, {}", first, start.day(), end.day(), end.year())
    } else {
        let last = SHORT[end.month0() as usize];
        format!(
            "{} {} – {} {}, {}",
            first,
            start.day(),
            last,
            end.day(),
            end.year()
        )
    }
}

/// Short range without the year when it is the current one: "Nov 22–30".
pub fn range(start: NaiveDate, end: NaiveDate, today: NaiveDate) -> String {
    let full = range_with_year(start, end);
    if start.year() == today.year() && end.year() == today.year() {
        full.rsplit_once(", ")
            .map(|(left, _)| left.to_string())
            .unwrap_or(full)
    } else {
        full
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_both_formats() {
        assert_eq!(ymd(from_api("01-Nov-2026").unwrap()), "2026-11-01");
        assert_eq!(ymd(parse_any("2026-11-01").unwrap()), "2026-11-01");
        assert!(from_api("2026-11-01").is_err());
    }

    #[test]
    fn english_ranges() {
        let today = parse_any("2026-11-29").unwrap();
        assert_eq!(
            range_with_year(
                parse_any("2026-11-22").unwrap(),
                parse_any("2026-11-30").unwrap()
            ),
            "Nov 22–30, 2026"
        );
        assert_eq!(
            range(
                parse_any("2026-11-22").unwrap(),
                parse_any("2026-11-30").unwrap(),
                today
            ),
            "Nov 22–30"
        );
        assert_eq!(short_day_label(parse_any("2026-11-23").unwrap()), "Mon 23");
    }

    #[test]
    fn api_date_roundtrip() {
        let date = parse_any("2026-01-05").unwrap();
        assert_eq!(from_api(&to_api(date)).unwrap(), date);
    }
}
