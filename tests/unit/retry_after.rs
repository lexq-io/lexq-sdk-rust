//! The wait before the next attempt.

use std::collections::BTreeSet;
use std::time::{Duration, UNIX_EPOCH};

use super::{ms, seconds};
use crate::http_date::read_http_date;
use crate::retry::{WaitRange, read_retry_after};

/// 2026-11-10 00:00:00.
const NOW: u64 = 1_794_268_800;

#[test]
fn retry_after() {
    let now = UNIX_EPOCH + seconds(NOW);
    let long = "9".repeat(99);
    for (value, want) in [
        ("0", 0),
        ("5", 5),
        ("  7\t", 7),
        ("007", 7),
        ("18446744073709551615", u64::MAX),
        ("18446744073709551616", u64::MAX),
        (long.as_str(), u64::MAX),
        ("Tue, 10 Nov 2026 00:00:05 GMT", 5),
        ("Tuesday, 10-Nov-26 00:00:05 GMT", 5),
        ("Tue Nov 10 00:00:05 2026", 5),
        ("Tue Nov  1 00:00:05 2026", 0),
        ("Thu, 01 Jan 1970 00:00:00 GMT", 0),
        ("Fri, 31 Dec 1909 23:59:59 GMT", 0),
        // A leap second.
        ("Tue, 10 Nov 2026 00:00:60 GMT", 60),
        // 50 years ahead, 76 is 2076. Later than that, it is 1976.
        ("Tuesday, 10-Nov-76 00:00:00 GMT", 1_577_923_200),
        ("Tuesday, 10-Nov-76 00:00:01 GMT", 0),
        ("Friday, 01-Jan-77 00:00:00 GMT", 0),
    ] {
        assert_eq!(read_retry_after(value, now), Some(seconds(want)), "{value}");
    }
    // The date is in whole seconds, and the time that has passed since the last one counts.
    let later = now + ms(4_300);
    assert_eq!(read_retry_after("Tue, 10 Nov 2026 00:00:05 GMT", later), Some(ms(700)));
    // A clock before 1970 counts as 1970.
    let early = UNIX_EPOCH - seconds(1);
    assert_eq!(read_retry_after("Thu, 01 Jan 1970 00:00:09 GMT", early), Some(seconds(9)));

    for value in [
        "",
        " ",
        "-1",
        "+1",
        "1.5",
        "1 2",
        "5s",
        "soon",
        "\u{665}",
        "Tue, 10 Nov 2026 24:00:00 GMT",
        "Tue, 10 Nov 2026 00:60:00 GMT",
        "Tue, 10 Nov 2026 00:00:61 GMT",
        "Tue, 31 Nov 2026 00:00:00 GMT",
        "Tue, 29 Feb 2026 00:00:00 GMT",
        "Tue, 00 Nov 2026 00:00:00 GMT",
        "Tue,  1 Nov 2026 00:00:00 GMT",
        "Tue, 10 Nov 2026 00:00:05 UTC",
        "tue, 10 Nov 2026 00:00:05 GMT",
        "Tue, 10 nov 2026 00:00:05 GMT",
        "Tue, 10 Nov 2026 00:00:05 +0000",
        "Tue, 10 Nov 26 00:00:05 GMT",
        "Tue, 10-Nov-26 00:00:05 GMT",
        "Monday, 29-Feb-27 00:00:05 GMT",
        "Tuesday, 10 Nov 2026 00:00:05 GMT",
        "Tuesday Nov 10 00:00:05 2026",
        "10 Nov 2026 00:00:05 GMT",
        "Tue, 10 Nov 2026 00:00:05 GMT.",
        "Tue, 10 Nov 2026 00:00:05.5 GMT",
        "Tue, 10 Nov 2026 00:00:+5 GMT",
        "Tue, 1\u{e9}Nov 2026 00:00:05 GMT",
        "Tue Nov 1 00:00:05 2026",
        "Tue Nov 010 00:00:05 2026",
    ] {
        assert_eq!(read_retry_after(value, now), None, "{value}");
    }
}

#[test]
fn a_year_of_two_digits() {
    // 2076 and 1976 have a February 29, and 50 years before 2076, 2026 has none.
    let (this, that) = (3_350_160_000, 194_400_000);
    let end_of_february = 1_772_323_200;
    for (now, want) in [
        (end_of_february - 1, that),
        (end_of_february, this),
        (NOW, this),
        // In 2075, the date is one year ahead. In 2077, it is in the past.
        (this as u64 - 86_400 * 365, this),
        (this as u64 + 86_400 * 365, this),
    ] {
        assert_eq!(read_http_date("Saturday, 29-Feb-76 00:00:00 GMT", now), Some(want), "{now}");
    }
}

/// Counts through every day of 400 years, after which the calendar repeats.
#[test]
fn every_date() {
    let weekdays = ["Thursday", "Friday", "Saturday", "Sunday", "Monday", "Tuesday", "Wednesday"];
    let months = [
        ("Jan", 31),
        ("Feb", 28),
        ("Mar", 31),
        ("Apr", 30),
        ("May", 31),
        ("Jun", 30),
        ("Jul", 31),
        ("Aug", 31),
        ("Sep", 30),
        ("Oct", 31),
        ("Nov", 30),
        ("Dec", 31),
    ];
    let mut days = 0;
    for year in 1970..2370 {
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        for (month, length) in months {
            let length = if month == "Feb" && leap { 29 } else { length };
            for day in 1..=length {
                let weekday = weekdays[days % 7];
                let short = &weekday[..3];
                let century = year % 100;
                let start = days as u64 * 86_400;
                let end = Some(start as i64 + 86_399);
                for date in [
                    format!("{short}, {day:02} {month} {year} 23:59:59 GMT"),
                    format!("{short} {month} {day:2} 23:59:59 {year}"),
                    format!("{weekday}, {day:02}-{month}-{century:02} 23:59:59 GMT"),
                ] {
                    assert_eq!(read_http_date(&date, start), end, "{date}");
                }
                days += 1;
            }
            let date = format!("Mon, {:02} {month} {year} 00:00:00 GMT", length + 1);
            assert_eq!(read_http_date(&date, 0), None, "{date}");
        }
    }
    assert_eq!(days, 146_097);
}

#[test]
fn a_random_wait_covers_its_range() {
    let range = WaitRange::from_millis(10, 12);
    let drawn: BTreeSet<Duration> = (0..1000).map(|_| range.draw()).collect();
    assert_eq!(drawn, BTreeSet::from([ms(10), ms(11), ms(12)]));
}
