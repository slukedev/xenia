//! Dates and times as the device's locale writes them: 12- or 24-hour time from its hour cycle,
//! and the day before or after the month from its region. Every date the app shows goes through
//! here, so a list never puts "27 Nov" beside "9:19 PM" from another order.

use chrono::{DateTime, Datelike, Local, NaiveDate, TimeZone};
use nsh_core::platform::{HourCycle, LocaleSettings};
use nsh_core::prelude::locale_settings;

/// How the device's locale writes dates and times.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DateStyle {
    /// "9:41 PM", else "21:41".
    pub twelve_hour: bool,
    /// "Nov 27", else "27 Nov".
    pub month_first: bool,
}

impl DateStyle {
    /// The device's (reading it in a binding follows the settings).
    pub fn current() -> DateStyle {
        DateStyle::of(&locale_settings())
    }

    /// The style of `settings`.
    pub fn of(settings: &LocaleSettings) -> DateStyle {
        let locale = settings.languages.first();
        let region = locale.region();
        let month_first = match region {
            Some(r) => MONTH_FIRST.contains(&r) || matches!(locale.language(), "ja" | "zh" | "ko"),
            None => matches!(locale.language(), "en" | "ja" | "zh" | "ko"),
        };
        DateStyle { twelve_hour: matches!(settings.hour_cycle, HourCycle::H11 | HourCycle::H12), month_first }
    }
}

/// Regions that write the month before the day.
const MONTH_FIRST: [&str; 12] = ["US", "PH", "CA", "FM", "MH", "PW", "GU", "AS", "MP", "PR", "UM", "VI"];

fn local(ms: i64) -> Option<DateTime<Local>> {
    (ms > 0).then(|| Local.timestamp_millis_opt(ms).single()).flatten()
}

/// "9:41 PM" or "21:41".
pub fn clock(ms: i64, style: DateStyle) -> String {
    local(ms).map(|at| clock_of(&at, style)).unwrap_or_default()
}

/// The time of `at`.
pub fn clock_of<Tz: TimeZone>(at: &DateTime<Tz>, style: DateStyle) -> String
where
    Tz::Offset: std::fmt::Display,
{
    if style.twelve_hour { at.format("%-I:%M %p").to_string() } else { at.format("%H:%M").to_string() }
}

/// A list row's time, as Messages writes it: the time today, "Yesterday", the weekday this
/// week, then the date.
pub fn list_time(ms: i64, style: DateStyle) -> String {
    list_time_at(ms, Local::now(), style)
}

/// [`list_time`] as of `now`.
pub fn list_time_at<Tz: TimeZone>(ms: i64, now: DateTime<Tz>, style: DateStyle) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let Some(then) = at(ms, &now) else { return String::new() };
    match (now.date_naive() - then.date_naive()).num_days() {
        ..=0 => clock_of(&then, style),
        1 => "Yesterday".into(),
        2..=6 => then.format("%A").to_string(),
        _ => short_date(then.date_naive(), now.date_naive(), style),
    }
}

/// A day's heading: "Today", "Yesterday", the weekday this week, else the date with its weekday.
pub fn day(ms: i64, style: DateStyle) -> String {
    day_at(ms, Local::now(), style)
}

/// [`day`] as of `now`.
pub fn day_at<Tz: TimeZone>(ms: i64, now: DateTime<Tz>, style: DateStyle) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let Some(then) = at(ms, &now) else { return String::new() };
    day_of(&then, now.date_naive(), style)
}

fn day_of<Tz: TimeZone>(then: &DateTime<Tz>, today: NaiveDate, style: DateStyle) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let date = then.date_naive();
    match (today - date).num_days() {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        2..=6 => then.format("%A").to_string(),
        _ if date.year() == today.year() => {
            if style.month_first {
                date.format("%a, %b %-d").to_string()
            } else {
                date.format("%a %-d %b").to_string()
            }
        }
        _ => full_date(date, style),
    }
}

/// [`day`] and the time: "Yesterday 9:41 PM".
pub fn day_and_time(ms: i64, style: DateStyle) -> String {
    day_and_time_at(ms, Local::now(), style)
}

/// [`day_and_time`] as of `now`.
pub fn day_and_time_at<Tz: TimeZone>(ms: i64, now: DateTime<Tz>, style: DateStyle) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let Some(then) = at(ms, &now) else { return String::new() };
    format!("{} {}", day_at(ms, now, style), clock_of(&then, style))
}

/// [`day_and_time`] in the device's zone as of `today`: labels made ahead of time, and made
/// again when the day they were made on is over.
pub fn day_and_time_on(ms: i64, today: NaiveDate, style: DateStyle) -> String {
    let Some(then) = local(ms) else { return String::new() };
    format!("{} {}", day_of(&then, today, style), clock_of(&then, style))
}

/// A date with its year: "Nov 27, 2026" or "27 Nov 2026".
pub fn full_date(date: NaiveDate, style: DateStyle) -> String {
    if style.month_first { date.format("%b %-d, %Y").to_string() } else { date.format("%-d %b %Y").to_string() }
}

/// A date, with its year only when it isn't `today`'s: "Nov 27" or "27 Nov".
pub fn short_date(date: NaiveDate, today: NaiveDate, style: DateStyle) -> String {
    if date.year() != today.year() {
        return full_date(date, style);
    }
    if style.month_first { date.format("%b %-d").to_string() } else { date.format("%-d %b").to_string() }
}

/// A month and year: "Nov 2026".
pub fn month_year(ms: i64) -> String {
    local(ms).map(|at| at.format("%b %Y").to_string()).unwrap_or_default()
}

fn at<Tz: TimeZone>(ms: i64, now: &DateTime<Tz>) -> Option<DateTime<Tz>> {
    (ms > 0).then(|| now.timezone().timestamp_millis_opt(ms).single()).flatten()
}

#[cfg(test)]
mod tests {
    use chrono::FixedOffset;

    use super::*;

    const US: DateStyle = DateStyle { twelve_hour: true, month_first: true };
    const UK: DateStyle = DateStyle { twelve_hour: false, month_first: false };

    fn zone() -> FixedOffset {
        FixedOffset::east_opt(3600).unwrap_or_else(|| unreachable!())
    }

    fn ms(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> i64 {
        zone().with_ymd_and_hms(y, mo, d, h, mi, 0).single().map_or(0, |t| t.timestamp_millis())
    }

    fn now() -> DateTime<FixedOffset> {
        zone().with_ymd_and_hms(2026, 12, 7, 15, 0, 0).single().unwrap_or_else(|| unreachable!())
    }

    #[test]
    fn list_times_follow_one_locale() {
        assert_eq!(list_time_at(ms(2026, 12, 7, 21, 19), now(), US), "9:19 PM");
        assert_eq!(list_time_at(ms(2026, 12, 7, 21, 19), now(), UK), "21:19");
        assert_eq!(list_time_at(ms(2026, 12, 6, 9, 41), now(), US), "Yesterday");
        assert_eq!(list_time_at(ms(2026, 12, 3, 9, 41), now(), US), "Thursday");
        assert_eq!(list_time_at(ms(2026, 11, 27, 9, 41), now(), US), "Nov 27");
        assert_eq!(list_time_at(ms(2026, 11, 27, 9, 41), now(), UK), "27 Nov");
        assert_eq!(list_time_at(ms(2025, 11, 27, 9, 41), now(), US), "Nov 27, 2025");
        assert_eq!(list_time_at(ms(2025, 11, 27, 9, 41), now(), UK), "27 Nov 2025");
        assert_eq!(list_time_at(0, now(), US), "");
    }

    #[test]
    fn day_headings_carry_the_time_in_the_same_style() {
        assert_eq!(day_and_time_at(ms(2026, 12, 7, 9, 5), now(), US), "Today 9:05 AM");
        assert_eq!(day_and_time_at(ms(2026, 11, 27, 21, 19), now(), US), "Fri, Nov 27 9:19 PM");
        assert_eq!(day_and_time_at(ms(2026, 11, 27, 21, 19), now(), UK), "Fri 27 Nov 21:19");
        assert_eq!(day_at(ms(2024, 2, 29, 12, 0), now(), UK), "29 Feb 2024");
    }

    #[test]
    fn the_locale_picks_the_style() {
        let us = DateStyle::of(&LocaleSettings::parse("en-US"));
        assert_eq!(us, US);
        let gb = DateStyle::of(&LocaleSettings::parse("en-GB"));
        assert!(!gb.month_first);
        let de = DateStyle::of(&LocaleSettings::parse("de-DE"));
        assert_eq!(de, UK);
    }
}
