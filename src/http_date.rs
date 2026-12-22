//! Reads the dates that HTTP headers carry.

const DAYS: [&str; 7] =
    ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const MONTHS: [(&str, i64); 12] = [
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

// What follows the weekday in the three forms that RFC 9110 has a recipient accept: IMF-fixdate,
// such as Sun, 06 Nov 1994 08:49:37 GMT, the form of RFC 850, such as Sunday, 06-Nov-94 08:49:37
// GMT, and the form of asctime, such as Sun Nov  6 08:49:37 1994. A lower-case letter stands for
// one character of the field it names, and any other character for itself.
const IMF_FIXDATE: &str = ", dd ooo yyyy hh:mm:ss GMT";
const RFC_850: &str = ", dd-ooo-yy hh:mm:ss GMT";
const ASCTIME: &str = " ooo dd hh:mm:ss yyyy";

/// Returns the seconds from 1970 to a date, or `None` when the text is not a date in one of the
/// three forms. `now` is the time in seconds from 1970, which a year of two digits is read by.
pub(crate) fn read_http_date(text: &str, now: u64) -> Option<i64> {
    let (weekday, rest) = text.split_at(text.find([',', ' '])?);
    let short = DAYS.iter().any(|day| &day[..3] == weekday);
    let form = match (short, DAYS.contains(&weekday), rest.starts_with(',')) {
        (true, _, true) => IMF_FIXDATE,
        (true, _, false) => ASCTIME,
        (_, true, true) => RFC_850,
        _ => return None,
    };
    let fits = |(have, want): (u8, u8)| want.is_ascii_lowercase() || have == want;
    if rest.len() != form.len() || !rest.is_ascii() || !rest.bytes().zip(form.bytes()).all(fits) {
        return None;
    }
    let field = |name: char| Some(&rest[form.find(name)?..=form.rfind(name)?]);
    let number = |name: char| {
        let digits = field(name)?;
        // Only asctime writes a day below 10 with a space.
        let digits = if form == ASCTIME && name == 'd' {
            digits.strip_prefix(' ').unwrap_or(digits)
        } else {
            digits
        };
        digits.bytes().all(|byte| byte.is_ascii_digit()).then(|| digits.parse::<i64>().ok())?
    };

    let month = MONTHS.iter().position(|(name, _)| Some(*name) == field('o'))?;
    let mut year = number('y')?;
    if form == RFC_850 {
        let this = year_of(now);
        year += this - this % 100;
    }
    let leap_day = |year| i64::from(days_before(year + 1) - days_before(year) == 366);
    let days_in_month = MONTHS[month].1 + if month == 1 { leap_day(year) } else { 0 };
    let (day, hour, minute, second) = (number('d')?, number('h')?, number('m')?, number('s')?);
    // The second 60 is a leap second.
    if !(1..=days_in_month).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let before_month: i64 = MONTHS[..month].iter().map(|(_, days)| days).sum();
    let in_year = |year| {
        let leap_day = if month > 1 { leap_day(year) } else { 0 };
        let days = days_before(year) + before_month + leap_day + day - 1;
        ((days * 24 + hour) * 60 + minute) * 60 + second
    };
    // A date with a year of two digits that appears to be more than 50 years ahead is in the most
    // recent past year with those digits.
    if form == RFC_850 && in_year(year - 50) > now as i64 {
        year -= 100;
    }
    Some(in_year(year))
}

/// Returns the days from the start of 1970 to the start of a year of the Gregorian calendar.
fn days_before(year: i64) -> i64 {
    let leap_years = |year: i64| year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400);
    365 * (year - 1970) + leap_years(year - 1) - leap_years(1969)
}

fn year_of(seconds: u64) -> i64 {
    let days = (seconds / 86400) as i64;
    // No year is longer than 366 days, so this starts at the year or before it.
    let mut year = 1970 + days / 366;
    while days_before(year + 1) <= days {
        year += 1;
    }
    year
}
