//! The exact decimal type that numbers arrive as and can be sent as.

use std::cmp::Ordering;
use std::error::Error;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::str::FromStr;

/// An exact decimal number, held as its text.
///
/// The text keeps every digit, the scale, and the exponent, so an amount that arrives as `1.50`
/// stays `1.50` and goes back out as `1.50`. [`as_str`](Decimal::as_str) and
/// [`Display`](fmt::Display) give the text, for example to a crate that calculates with decimals.
///
/// Two numbers are equal when their values are: `20`, `20.0`, and `2E+1` are equal, sort as equal,
/// and have the same hash. A comparison never writes an exponent out as zeros, so
/// `1E+1000000000` takes no longer than `1`.
///
/// ```
/// use lexq::Decimal;
///
/// let amount: Decimal = "1234567890123456789012345678901234567890.50".parse()?;
/// assert_eq!(amount.as_str(), "1234567890123456789012345678901234567890.50");
///
/// assert_eq!("20".parse::<Decimal>()?, "20.0".parse::<Decimal>()?);
/// assert!("9.99".parse::<Decimal>()? < Decimal::from(10));
/// # Ok::<(), lexq::ParseDecimalError>(())
/// ```
#[derive(Clone)]
pub struct Decimal(Box<str>);

impl Decimal {
    /// Returns the text of the number: what LexQ wrote for a number of a decision, what was parsed
    /// for a parsed one, and what goes out in a request.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns the `f64` nearest to the number, or `None` when the number is larger than an `f64`
    /// holds. An `f64` holds about 15 digits reliably, so an amount can lose some.
    pub fn to_f64(&self) -> Option<f64> {
        self.0.parse().ok().filter(|number: &f64| number.is_finite())
    }

    /// Makes a number of a text that [`number_end`] has read to its end.
    pub(crate) fn from_checked(text: &str) -> Decimal {
        Decimal(text.into())
    }

    /// Returns the sign and the magnitude of a whole number that a `u128` holds. A number such as
    /// `3.0` or `3e2` is whole.
    fn whole(&self) -> Option<(bool, u128)> {
        let Some(parts) = Parts::of(&self.0) else {
            return Some((false, 0));
        };
        let Power::Small(power) = parts.power else {
            return None;
        };
        // The largest u128 has 39 digits.
        if !(0..39).contains(&power) {
            return None;
        }
        let zeros = power - (parts.whole.len() + parts.fraction.len()) as i64 + 1;
        if zeros < 0 {
            return None;
        }
        let mut magnitude: u128 = 0;
        for digit in parts.digits().copied().chain((0..zeros).map(|_| b'0')) {
            magnitude = magnitude.checked_mul(10)?.checked_add(u128::from(digit - b'0'))?;
        }
        Some((parts.negative, magnitude))
    }
}

/// Writes the text of the number. A width pads it, and a precision is ignored rather than cutting
/// digits off.
impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (negative, magnitude) = sign(&self.0);
        f.pad_integral(!negative, "", magnitude)
    }
}

impl fmt::Debug for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Reads a number as JSON writes one, such as `-12.50` or `1E+400`. A plus sign in front, a space,
/// a zero in front of another digit, and a point without a digit on each side are errors.
impl FromStr for Decimal {
    type Err = ParseDecimalError;

    fn from_str(text: &str) -> Result<Decimal, ParseDecimalError> {
        if text.is_empty() || number_end(text.as_bytes()) != text.len() {
            return Err(ParseDecimalError(()));
        }
        Ok(Decimal::from_checked(text))
    }
}

/// The error of a text that is not a number as JSON writes one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseDecimalError(());

impl fmt::Display for ParseDecimalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the text is not a number as JSON writes one")
    }
}

impl Error for ParseDecimalError {}

/// The error of a number that is not whole, or that the integer type does not hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TryFromDecimalError(());

impl fmt::Display for TryFromDecimalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the number is not whole, or the integer type does not hold it")
    }
}

impl Error for TryFromDecimalError {}

/// A floating-point value that JSON cannot carry.
///
/// It is the error of a [`Decimal`] made of such a value. A [`Value`](crate::Value) made of one
/// holds it until a call refuses to send it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotFinite {
    /// Not a number.
    Nan,
    /// Positive infinity.
    Infinity,
    /// Negative infinity.
    NegativeInfinity,
}

impl fmt::Display for NotFinite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            NotFinite::Nan => "NaN, which JSON cannot carry",
            NotFinite::Infinity => "Infinity, which JSON cannot carry",
            NotFinite::NegativeInfinity => "-Infinity, which JSON cannot carry",
        })
    }
}

impl Error for NotFinite {}

macro_rules! floats {
    ($($float:ty),*) => {$(
        /// Takes the shortest digits that read back as the same value of this type, and writes
        /// them as JavaScript writes a number: `0.1`, `150000`, `1e-7`, or `1e+21`. When two such
        /// texts are equally near, it takes the one with an even last digit, as JavaScript does.
        /// Negative zero becomes `0`.
        impl TryFrom<$float> for Decimal {
            type Error = NotFinite;

            fn try_from(number: $float) -> Result<Decimal, NotFinite> {
                if number.is_nan() {
                    Err(NotFinite::Nan)
                } else if number == <$float>::INFINITY {
                    Err(NotFinite::Infinity)
                } else if number == <$float>::NEG_INFINITY {
                    Err(NotFinite::NegativeInfinity)
                } else {
                    let shortest = format!("{number:e}");
                    // The standard library does not document which of two equally near texts it
                    // takes as the shortest, but with a precision it rounds a tie to even.
                    let places = shortest.find('e').zip(shortest.find('.'));
                    let places = places.map_or(0, |(end, point)| end - point - 1);
                    let even = format!("{number:.places$e}");
                    let text = if even.parse() == Ok(number) { even } else { shortest };
                    Ok(Decimal(plain(&text).into()))
                }
            }
        }
    )*};
}

floats!(f32, f64);

/// Lays out what `{:e}` writes for a floating-point number, such as `-1.5e-7`, as JavaScript lays
/// out the same digits.
fn plain(scientific: &str) -> String {
    let (negative, magnitude) = sign(scientific);
    let (mantissa, exponent) = magnitude.split_once('e').expect("{:e} writes an exponent");
    let exponent: i32 = exponent.parse().expect("the exponent of a float is small");
    let digits = mantissa.replace('.', "");
    if digits == "0" {
        return digits;
    }
    let sign = if negative { "-" } else { "" };
    // The power of ten that the last digit counts.
    let last = exponent + 1 - digits.len() as i32;
    match exponent {
        0..21 if last >= 0 => format!("{sign}{digits}{}", "0".repeat(last as usize)),
        0..21 => {
            let (whole, fraction) = digits.split_at(exponent as usize + 1);
            format!("{sign}{whole}.{fraction}")
        }
        -6..0 => format!("{sign}0.{}{digits}", "0".repeat((-exponent - 1) as usize)),
        _ => format!("{sign}{mantissa}e{exponent:+}"),
    }
}

macro_rules! integers {
    ($($integer:ty),*) => {$(
        impl From<$integer> for Decimal {
            fn from(number: $integer) -> Decimal {
                Decimal(number.to_string().into())
            }
        }

        /// Converts a whole number, however it is written: `3`, `3.0`, and `3e0` all give 3.
        impl TryFrom<&Decimal> for $integer {
            type Error = TryFromDecimalError;

            fn try_from(number: &Decimal) -> Result<$integer, TryFromDecimalError> {
                let (negative, magnitude) = number.whole().ok_or(TryFromDecimalError(()))?;
                if negative {
                    0i128.checked_sub_unsigned(magnitude).and_then(|number| number.try_into().ok())
                } else {
                    magnitude.try_into().ok()
                }
                .ok_or(TryFromDecimalError(()))
            }
        }
    )*};
}

integers!(i8, i16, i32, i64, i128, isize, u8, u16, u32, u64, u128, usize);

/// Compares by value, so `20` equals `20.0`.
impl PartialEq for Decimal {
    fn eq(&self, other: &Decimal) -> bool {
        self.0 == other.0 || self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Decimal {}

impl PartialOrd for Decimal {
    fn partial_cmp(&self, other: &Decimal) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Compares by value.
impl Ord for Decimal {
    fn cmp(&self, other: &Decimal) -> Ordering {
        let (a, b) = (Parts::of(&self.0), Parts::of(&other.0));
        let sign = |parts: &Option<Parts<'_>>| match parts {
            None => 0,
            Some(parts) if parts.negative => -1,
            Some(_) => 1,
        };
        sign(&a).cmp(&sign(&b)).then_with(|| {
            let (Some(a), Some(b)) = (a, b) else {
                return Ordering::Equal;
            };
            let magnitude = a.power.cmp(&b.power).then_with(|| a.digits().cmp(b.digits()));
            if a.negative { magnitude.reverse() } else { magnitude }
        })
    }
}

/// Hashes the value, so equal numbers have the same hash however they are written.
impl Hash for Decimal {
    fn hash<H: Hasher>(&self, state: &mut H) {
        if let Some(parts) = Parts::of(&self.0) {
            parts.negative.hash(state);
            parts.power.hash(state);
            parts.digits().for_each(|&digit| state.write_u8(digit));
        }
        // It ends the digits, and stands alone for zero.
        state.write_u8(0);
    }
}

/// A number other than zero, in a form that numbers of the same value share.
struct Parts<'a> {
    negative: bool,
    /// The digits before the point and after it. Together they neither start nor end with a 0.
    whole: &'a [u8],
    fraction: &'a [u8],
    /// The power of ten that the first digit counts: 2 in `345`, and -3 in `0.0012`.
    power: Power,
}

impl Parts<'_> {
    /// Returns the parts of a JSON number, or `None` for zero.
    fn of(text: &str) -> Option<Parts<'_>> {
        let (negative, magnitude) = sign(text);
        let (mantissa, exponent) = magnitude.split_once(['e', 'E']).unwrap_or((magnitude, ""));
        let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let mut whole = whole.trim_start_matches('0');
        let mut fraction = fraction.trim_end_matches('0');
        // The length of a text in memory fits in an i64.
        let mut place = whole.len() as i64 - 1;
        if whole.is_empty() {
            let digits = fraction.trim_start_matches('0');
            place -= (fraction.len() - digits.len()) as i64;
            fraction = digits;
        }
        if fraction.is_empty() {
            whole = whole.trim_end_matches('0');
        }
        if whole.is_empty() && fraction.is_empty() {
            return None;
        }
        Some(Parts {
            negative,
            whole: whole.as_bytes(),
            fraction: fraction.as_bytes(),
            power: Power::of(exponent, place),
        })
    }

    fn digits(&self) -> impl Iterator<Item = &u8> {
        self.whole.iter().chain(self.fraction)
    }
}

/// A power of ten. JSON allows an exponent of any length, so not every one fits in an integer.
#[derive(PartialEq, Eq, Hash)]
enum Power {
    Small(i64),
    /// A power that an `i64` does not hold, as its digits without a zero in front.
    Large {
        negative: bool,
        digits: String,
    },
}

impl Power {
    /// Returns the sum of `place` and an exponent as JSON writes it, or "" for none.
    fn of(exponent: &str, place: i64) -> Power {
        let (negative, magnitude) = sign(exponent);
        let magnitude = magnitude.trim_start_matches(['+', '0']);
        if magnitude.len() <= 18 {
            // Neither is near the end of an i64, so the sum fits.
            let exponent: i64 = magnitude.parse().unwrap_or(0);
            return Power::Small(place + if negative { -exponent } else { exponent });
        }
        // The exponent is at least 10^18 and place at most the length of a text in memory, so the
        // sum has the sign of the exponent.
        let mut digits: Vec<u8> = magnitude.bytes().map(|digit| digit - b'0').collect();
        let mut carry = if negative { -place } else { place };
        for digit in digits.iter_mut().rev() {
            carry += i64::from(*digit);
            *digit = carry.rem_euclid(10) as u8;
            carry = carry.div_euclid(10);
        }
        let front = if carry > 0 { carry.to_string() } else { String::new() };
        let digits: String = front
            .chars()
            .chain(digits.iter().map(|digit| char::from(b'0' + digit)))
            .skip_while(|&digit| digit == '0')
            .collect();
        let sign = if negative { "-" } else { "" };
        match format!("{sign}{digits}").parse() {
            Ok(small) => Power::Small(small),
            Err(_) => Power::Large { negative, digits },
        }
    }

    /// Returns a key that sorts as the powers do, except among large powers of one sign.
    fn rank(&self) -> (i8, i64) {
        match self {
            Power::Small(power) => (0, *power),
            Power::Large { negative: true, .. } => (-1, 0),
            Power::Large { negative: false, .. } => (1, 0),
        }
    }
}

impl PartialOrd for Power {
    fn partial_cmp(&self, other: &Power) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Power {
    fn cmp(&self, other: &Power) -> Ordering {
        self.rank().cmp(&other.rank()).then_with(|| match (self, other) {
            (Power::Large { negative, digits: a }, Power::Large { digits: b, .. }) => {
                let magnitude = a.len().cmp(&b.len()).then_with(|| a.cmp(b));
                if *negative { magnitude.reverse() } else { magnitude }
            }
            _ => Ordering::Equal,
        })
    }
}

/// Splits a minus sign off a number.
fn sign(text: &str) -> (bool, &str) {
    match text.strip_prefix('-') {
        Some(magnitude) => (true, magnitude),
        None => (false, text),
    }
}

/// Returns how many bytes at the start of the text form a JSON number, or 0 when it does not start
/// with one.
pub(crate) fn number_end(text: &[u8]) -> usize {
    let digits_end =
        |from: usize| from + text[from..].iter().take_while(|byte| byte.is_ascii_digit()).count();
    let start = usize::from(text.first() == Some(&b'-'));
    let mut end = digits_end(start);
    if end == start || text[start] == b'0' && end > start + 1 {
        return 0;
    }
    if text.get(end) == Some(&b'.') {
        let from = end + 1;
        end = digits_end(from);
        if end == from {
            return 0;
        }
    }
    if let Some(b'e' | b'E') = text.get(end) {
        let from = end + 1 + usize::from(matches!(text.get(end + 1), Some(b'+' | b'-')));
        end = digits_end(from);
        if end == from {
            return 0;
        }
    }
    end
}
