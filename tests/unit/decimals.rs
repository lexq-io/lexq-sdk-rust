//! The exact decimal type.

use std::cmp::Ordering;
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};

use crate::{Decimal, NotFinite};

fn decimal(text: &str) -> Decimal {
    text.parse().unwrap_or_else(|_| panic!("{text} is not a number"))
}

fn hash(number: &Decimal) -> u64 {
    BuildHasherDefault::<DefaultHasher>::default().hash_one(number)
}

#[test]
fn texts() {
    for text in [
        "0",
        "-0",
        "-0.0",
        "1.50",
        "-12.50",
        "1E+400",
        "1e-07",
        "0.0000001",
        "10e9999999999999999999999",
    ] {
        let number = decimal(text);
        assert_eq!((number.as_str(), number.to_string().as_str()), (text, text));
        assert_eq!(format!("{number:?}"), text);
    }
    for text in [
        "", " 1", "1 ", "+1", "01", "-", "1.", ".5", "1e", "1e+", "1_000", "1,5", "NaN", "inf",
        "\u{661}", "1.5x",
    ] {
        let failed = text.parse::<Decimal>().unwrap_err();
        assert_eq!(failed.to_string(), "the text is not a number as JSON writes one", "{text:?}");
    }
    // A width pads a number, and a precision cuts nothing off.
    let number = decimal("-1.25");
    assert_eq!(
        format!("[{number:8}] [{number:<8}] [{number:08}] [{number:.1}]"),
        "[   -1.25] [-1.25   ] [-0001.25] [-1.25]"
    );
    assert_eq!(format!("{:+}", decimal("1.50")), "+1.50");
}

/// Numbers in order. Those in one row are equal.
const ORDERED: [&[&str]; 22] = [
    &["-1E+99999999999999999999", "-10e99999999999999999998"],
    &["-1E+9223372036854775807", "-0.1e9223372036854775808", "-10e+9223372036854775806"],
    &["-21"],
    &["-20.5", "-205e-1", "-0.205e2"],
    &["-20", "-20.0", "-2E+1"],
    &["-1E-99999999999999999999"],
    &["0", "-0", "0.0", "-0.00", "0e5", "0E+99999999999999999999", "0.000e-7"],
    &["1E-99999999999999999999", "10E-100000000000000000000", "0.1e-99999999999999999998"],
    &["1E-9223372036854775809", "0.1E-9223372036854775808", "10e-9223372036854775810"],
    &["1E-9223372036854775808", "0.1e-9223372036854775807"],
    &["1E-7", "0.0000001", "0.1e-6", "1e-07", "10.0e-8"],
    &["0.99"],
    &["1", "1.0", "1e0", "1E-0", "10e-1", "0.001e3"],
    &["1.01"],
    &["9.99"],
    &["20", "20.0", "2E+1", "2e1", "0.2e2", "200e-1", "0.00020E5"],
    &["20.00000000000000000000000000000000000001"],
    &["150000", "1.5E+5", "150000.000", "15e4"],
    &["1E+400", "10e399", "0.01e402"],
    &["1E+9223372036854775807", "0.1e9223372036854775808"],
    &["1E+9223372036854775808", "10e9223372036854775807", "100e9223372036854775806"],
    &["1E+99999999999999999999", "10E+99999999999999999998", "0.1E+100000000000000000000"],
];

#[test]
fn numbers_compare_by_value() {
    let all = ORDERED.iter().enumerate();
    let all: Vec<(usize, Decimal)> =
        all.flat_map(|(rank, row)| row.iter().map(move |text| (rank, decimal(text)))).collect();
    for (rank, a) in &all {
        for (other, b) in &all {
            assert_eq!(a.cmp(b), rank.cmp(other), "{a} and {b}");
            assert_eq!(a.partial_cmp(b), Some(rank.cmp(other)));
            assert_eq!(a == b, rank == other, "{a} and {b}");
            assert_eq!(hash(a) == hash(b), rank == other, "the hashes of {a} and {b}");
        }
    }
}

/// Numbers that look random and are the same in every run.
struct Numbers(u64);

impl Numbers {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, end: u64) -> u64 {
        self.next() % end
    }
}

#[test]
fn numbers_compare_as_integers_do_once_they_share_a_scale() {
    let mut numbers = Numbers(7);
    // Writes a number with few digits, so that two of them are often equal, and returns its value
    // in units of 10^-6.
    let mut draw = || {
        let digits = numbers.below(24) as i128 - 12;
        let places = numbers.below(4) as u32;
        let exponent = numbers.below(5) as i32 - 2;
        let (sign, magnitude) = (if digits < 0 { "-" } else { "" }, digits.unsigned_abs());
        let scale = 10u128.pow(places);
        let mut text = format!("{sign}{}", magnitude / scale);
        if places > 0 {
            text += &format!(".{:0width$}", magnitude % scale, width = places as usize);
        }
        if exponent != 0 {
            text += &format!("e{exponent}");
        }
        (decimal(&text), digits * 10i128.pow((6 - places as i32 + exponent) as u32))
    };
    let mut equal = 0;
    for _ in 0..20_000 {
        let ((a, a_value), (b, b_value)) = (draw(), draw());
        assert_eq!(a.cmp(&b), a_value.cmp(&b_value), "{a} and {b}");
        if a == b {
            assert_eq!(hash(&a), hash(&b), "{a} and {b}");
            equal += usize::from(a.as_str() != b.as_str());
        }
        let whole = (a_value % 1_000_000 == 0).then_some(a_value / 1_000_000);
        assert_eq!(i128::try_from(&a).ok(), whole, "{a}");
    }
    assert!(equal > 100, "only {equal} equal numbers had different texts");
}

#[test]
fn integers() {
    assert_eq!(Decimal::from(i128::MIN).as_str(), "-170141183460469231731687303715884105728");
    assert_eq!(Decimal::from(u128::MAX).as_str(), "340282366920938463463374607431768211455");
    let zeros = format!("1{}e-5000", "0".repeat(5000));
    for (text, want) in [
        ("0", 0),
        ("-0", 0),
        ("0e999999999", 0),
        ("3", 3),
        ("3.0", 3),
        ("3.00e0", 3),
        ("3e2", 300),
        ("300e-2", 3),
        ("0.003e3", 3),
        ("-12.50e1", -125),
        ("9223372036854775807", i64::MAX),
        ("-9223372036854775808", i64::MIN),
        ("9.223372036854775807e18", i64::MAX),
        ("0.0000000000000000000000001e25", 1),
        (zeros.as_str(), 1),
    ] {
        assert_eq!(i64::try_from(&decimal(text)), Ok(want), "{text}");
    }
    for text in [
        "0.5",
        "1e-1",
        "12.34e1",
        "9223372036854775808",
        "-9223372036854775809",
        "1e19",
        "1e999999999",
        "1e-999999999",
        "1e99999999999999999999",
        "1e-99999999999999999999",
        // The place of the first digit is the least i64, however the number is written.
        "1e-9223372036854775808",
        "0.1e-9223372036854775807",
        "12.3e-9223372036854775809",
    ] {
        let failed = i64::try_from(&decimal(text)).unwrap_err();
        assert_eq!(
            failed.to_string(),
            "the number is not whole, or the integer type does not hold it",
            "{text}"
        );
    }
    assert_eq!(i128::try_from(&Decimal::from(i128::MIN)), Ok(i128::MIN));
    assert_eq!(i128::try_from(&Decimal::from(i128::MAX)), Ok(i128::MAX));
    assert!(i128::try_from(&decimal("-170141183460469231731687303715884105729")).is_err());
    assert_eq!(u128::try_from(&Decimal::from(u128::MAX)), Ok(u128::MAX));
    assert!(u128::try_from(&decimal("340282366920938463463374607431768211456")).is_err());
    assert!(u128::try_from(&decimal("1e39")).is_err());
    assert_eq!(u8::try_from(&decimal("255")), Ok(255));
    assert!(u8::try_from(&decimal("256")).is_err() && u8::try_from(&decimal("-1")).is_err());
    assert_eq!(i8::try_from(&decimal("-128")), Ok(-128));
    assert_eq!(usize::try_from(&decimal("7")), Ok(7));
}

#[test]
fn floats() {
    for (number, text) in [
        (0.0, "0"),
        (-0.0, "0"),
        (0.1, "0.1"),
        (0.1 + 0.2, "0.30000000000000004"),
        (100.0, "100"),
        (-150_000.0, "-150000"),
        (123.456, "123.456"),
        (0.000001, "0.000001"),
        (0.0000015, "0.0000015"),
        (0.0000001, "1e-7"),
        (0.00000015, "1.5e-7"),
        (1e20, "100000000000000000000"),
        (123_456_789_012_345_680_000.0, "123456789012345680000"),
        (1e21, "1e+21"),
        (2e23, "2e+23"),
        (1e300, "1e+300"),
        (9_007_199_254_740_993.0, "9007199254740992"),
        // Two texts of 16 digits are equally near, and the one with the even digit goes out.
        (904_169_666_483_526.0 + 0.25, "904169666483526.2"),
        (904_169_666_483_526.0 + 0.75, "904169666483526.8"),
        // 5.960464477539062e-8 is as near and has the even digit, but reads back as another number.
        (2f64.powi(-24), "5.960464477539063e-8"),
        (5e-324, "5e-324"),
        (f64::MAX, "1.7976931348623157e+308"),
        (f64::MIN_POSITIVE, "2.2250738585072014e-308"),
    ] {
        assert_eq!(Decimal::try_from(number).unwrap().as_str(), text);
    }
    for (number, text) in
        [(0.1, "0.1"), (16_777_216.0, "16777216"), (1e-7, "1e-7"), (f32::MAX, "3.4028235e+38")]
    {
        assert_eq!(Decimal::try_from(number).unwrap().as_str(), text);
    }
    assert_eq!(Decimal::try_from(f64::NAN), Err(NotFinite::Nan));
    assert_eq!(Decimal::try_from(-f64::NAN), Err(NotFinite::Nan));
    assert_eq!(Decimal::try_from(f32::INFINITY), Err(NotFinite::Infinity));
    assert_eq!(Decimal::try_from(f64::NEG_INFINITY), Err(NotFinite::NegativeInfinity));

    let mut numbers = Numbers(1);
    for _ in 0..20_000 {
        let number = f64::from_bits(numbers.next());
        let Ok(decimal) = Decimal::try_from(number) else { continue };
        assert_eq!(decimal.to_f64(), Some(number));
        assert_eq!(decimal.as_str().parse::<Decimal>().unwrap(), decimal);
        assert!(decimal.as_str().len() <= 25, "{decimal}");
        let number = f32::from_bits(numbers.next() as u32);
        if let Ok(decimal) = Decimal::try_from(number) {
            assert_eq!(decimal.as_str().parse(), Ok(number));
        }
    }
}

#[test]
fn the_nearest_float() {
    assert_eq!(decimal("0.1000000000000000055").to_f64(), Some(0.1));
    assert_eq!(decimal("-1.5E+3").to_f64(), Some(-1500.0));
    assert_eq!(decimal("1e-400").to_f64(), Some(0.0));
    assert_eq!(decimal("1e400").to_f64(), None);
    assert_eq!(decimal("-1e400").to_f64(), None);
}

#[test]
fn a_number_moves_between_threads_and_sorts_in_a_map() {
    fn is_a_value<T: Clone + Ord + std::hash::Hash + Send + Sync + 'static>() {}
    is_a_value::<Decimal>();
    let mut numbers = ["10", "9.5", "-1", "1e1"].map(decimal);
    numbers.sort();
    assert_eq!(numbers.map(|number| number.to_string()), ["-1", "9.5", "10", "1e1"]);
    assert_eq!(decimal("1").max(decimal("2")).cmp(&decimal("2.0")), Ordering::Equal);
}
