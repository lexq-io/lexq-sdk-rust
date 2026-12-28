//! How a request body is written and an answer's body is read.

use std::collections::BTreeMap;

use crate::contract::{
    MAX_REQUEST_NESTING_DEPTH, MAX_RESPONSE_NESTING_DEPTH, MAX_RESPONSE_NUMBER_LENGTH,
};
use crate::json::{Unreadable, read, write_body};
use crate::{Decimal, Object, Value, facts};

/// Returns lists that nest so many levels.
fn lists(levels: usize) -> Value {
    (0..levels).fold(Value::Null, |inner, _| Value::List(vec![inner]))
}

/// Returns objects that nest so many levels.
fn objects(levels: usize) -> Value {
    (0..levels).fold(Value::Null, |inner, _| facts! { "a": inner }.into())
}

fn number(text: &str) -> Value {
    text.parse::<Decimal>().unwrap().into()
}

#[test]
fn what_goes_out() {
    let deepest = MAX_REQUEST_NESTING_DEPTH - 2;
    let cases: Vec<(Value, String)> = vec![
        (Value::Null, "null".into()),
        (vec![true, false].into(), "[true,false]".into()),
        (vec![i128::MIN, i128::MAX].into(), format!("[{},{}]", i128::MIN, i128::MAX)),
        (vec![0u64, u64::MAX].into(), "[0,18446744073709551615]".into()),
        (vec![0.1, 100.0, 1e-7, 1e21].into(), "[0.1,100,1e-7,1e+21]".into()),
        (
            ["1.50", "1E+400", "-0.00", "1234567890123456789012345678901234.567890"]
                .map(number)
                .into(),
            "[1.50,1E+400,-0.00,1234567890123456789012345678901234.567890]".into(),
        ),
        (vec![None, Some("s")].into(), r#"[null,"s"]"#.into()),
        (Vec::<Value>::new().into(), "[]".into()),
        (Object::new().into(), "{}".into()),
        (BTreeMap::from([("b", 1), ("a", 2)]).into(), r#"{"a":2,"b":1}"#.into()),
        (
            "\"\\/\u{8}\u{c}\n\r\t\0\u{1f}\u{7f}".into(),
            format!(r#""\"\\/\b\f\n\r\t\u0000\u001f{}""#, '\u{7f}'),
        ),
        (
            "\u{e9}\u{20ac}\u{1f600}\u{2028}\u{2029}<>&\u{fffd}".into(),
            "\"\u{e9}\u{20ac}\u{1f600}\u{2028}\u{2029}<>&\u{fffd}\"".into(),
        ),
        (facts! { "a\n\u{e9}": 1 }.into(), "{\"a\\n\u{e9}\":1}".into()),
        (lists(deepest), "[".repeat(deepest) + "null" + &"]".repeat(deepest)),
        (objects(deepest), r#"{"a":"#.repeat(deepest) + "null" + &"}".repeat(deepest)),
    ];
    for (value, want) in cases {
        let body = write_body(&facts! { "v": value }, None).unwrap();
        assert_eq!(String::from_utf8(body).unwrap(), format!(r#"{{"facts":{{"v":{want}}}}}"#));
    }
}

#[test]
fn what_is_refused() {
    let deep = "would nest the request body more than 32 levels deep";
    let levels = MAX_REQUEST_NESTING_DEPTH - 1;
    let long = |count| "k".repeat(count);
    let nan = "is NaN, which JSON cannot carry";
    for (facts, want) in [
        (facts! { "v": f64::NAN }, format!("facts.v {nan}")),
        (facts! { "v": f32::INFINITY }, "facts.v is Infinity, which JSON cannot carry".into()),
        (facts! { "v": f64::NEG_INFINITY }, "facts.v is -Infinity, which JSON cannot carry".into()),
        (facts! { "v": lists(levels) }, format!("facts.v{} {deep}", "[0]".repeat(levels - 1))),
        (facts! { "v": objects(levels) }, format!("facts.v{} {deep}", ".a".repeat(levels - 1))),
        // Past the limit, even an empty object nests too deep.
        (
            facts! { "v": (0..levels - 1).fold(Object::new(), |inner, _| facts! { "a": inner }) },
            format!("facts.v{} {deep}", ".a".repeat(levels - 1)),
        ),
        (
            facts! { "a\nb\u{202e}\u{e0041}": facts! { "c": vec![1.0, f64::NAN] } },
            format!(r"facts.a\u000ab\u202e\udb40\udc41.c[1] {nan}"),
        ),
        (facts! { (long(294)): f64::NAN }, format!("facts.{} {nan}", long(294))),
        (facts! { (long(295)): f64::NAN }, format!("facts.{}... {nan}", long(294))),
        // A cut splits neither a character of two code units nor, by accident, the path before it.
        (facts! { (long(293) + "\u{1f600}"): f64::NAN }, format!("facts.{}... {nan}", long(293))),
        (facts! { (long(290) + "\n"): f64::NAN }, format!(r"facts.{}\u00... {nan}", long(290))),
        // The path of a value does not hold the keys and the lists that came before it.
        (
            facts! {
                "a": facts! { "x": 1 }, "b": [1], "c": facts! { "a": 1, "b": f64::NAN },
            },
            format!("facts.c.b {nan}"),
        ),
    ] {
        assert_eq!(write_body(&facts, None).unwrap_err().message, want);
    }
    let refused = write_body(&Object::new(), Some(&facts! { "a": f64::NAN })).unwrap_err();
    assert_eq!(refused.message, format!("contexts.a {nan}"));
    let refused = write_body(&facts! { "v": lists(levels) }, None).unwrap_err();
    assert_eq!(refused.cause.as_error().to_string(), "the request body is nested too deep");
}

#[test]
fn the_contexts_go_out_as_the_facts_do() {
    let deepest = MAX_REQUEST_NESTING_DEPTH - 2;
    // A traffic key in the facts stays there.
    let facts = facts! { "trafficKey": "k" };
    let body = write_body(&facts, Some(&facts! { "b": lists(deepest), "a": Value::Null })).unwrap();
    let deep = "[".repeat(deepest) + "null" + &"]".repeat(deepest);
    let want = format!(r#"{{"facts":{{"trafficKey":"k"}},"contexts":{{"a":null,"b":{deep}}}}}"#);
    assert_eq!(String::from_utf8(body).unwrap(), want);

    let refused = write_body(&facts, Some(&facts! { "b": lists(deepest + 1) })).unwrap_err();
    let path = "[0]".repeat(deepest);
    let want = format!("contexts.b{path} would nest the request body more than 32 levels deep");
    assert_eq!(refused.message, want);
}

#[test]
fn what_is_read() {
    let texts = |texts: &[&str]| Value::from(texts);
    let numbers = |texts: &[&str]| Value::List(texts.iter().map(|text| number(text)).collect());
    let written = [
        "1.50",
        "-0",
        "-0.0",
        "0.0000001",
        "1e-07",
        "1E+400",
        "1234567890123456789012345678901234.567890",
    ];
    for (body, want) in [
        (
            " {\"a\" : [ true , false , null , \"s\" , { } ] , \"b\" : [ ] } \t\r\n".to_owned(),
            facts! {
                "a": vec![true.into(), false.into(), Value::Null, "s".into(), Object::new().into()],
                "b": Vec::<Value>::new(),
            }
            .into(),
        ),
        (format!("[{}]", written.join(",")), numbers(&written)),
        (r#""q\"b\\s\/\b\f\n\r\t\u0041\u00e9""#.to_owned(), "q\"b\\s/\u{8}\u{c}\n\r\tA\u{e9}".into()),
        ("\"\\ud83d\\uDE00 \u{1f600}\u{7f}\u{2028}\"".to_owned(), "\u{1f600} \u{1f600}\u{7f}\u{2028}".into()),
        // Each escape of a surrogate that is not half of a pair becomes the given character.
        (
            r#"["\uD800","a\uDC00b","\ud800\ud83d\ude00","\udc00\ud800","\ud800\u0041","\ud800\n"]"#.to_owned(),
            texts(&["?", "a?b", "?\u{1f600}", "??", "?A", "?\n"]),
        ),
        (r#""\u0000""#.to_owned(), "\0".into()),
        // The last value of a repeated key counts.
        (r#"{"a":1,"b":2,"a":3}"#.to_owned(), facts! { "a": 3, "b": 2 }.into()),
        (
            r#"{"":1,"__proto__":{"a":1},"@class":"x"}"#.to_owned(),
            facts! { "": 1, "__proto__": facts! { "a": 1 }, "@class": "x" }.into(),
        ),
        ("12".to_owned(), 12.into()),
    ] {
        let value = read(body.as_bytes(), '?').unwrap();
        // Numbers are equal by value, so their texts are compared too.
        assert_eq!((format!("{value:?}"), &value), (format!("{want:?}"), &want), "{body}");
    }
}

#[test]
fn what_is_not_json() {
    for body in [
        "",
        " ",
        "{",
        "[",
        "[1,]",
        "{\"a\":1,}",
        "{\"a\" 1}",
        "{\"a\":}",
        "{a:1}",
        "{\"a\":1 \"b\":2}",
        "[1 2]",
        "{} {}",
        "[1]]",
        "{\"a\":1}x",
        "[1}",
        "{\"a\":1]",
        "{\"a\"",
        "{\"a\":1",
        "[1",
        "{1:2}",
        ",",
        ":",
        "[,1]",
        "{,}",
        "01",
        "-01",
        "1.",
        ".5",
        "+1",
        "1e",
        "1e+",
        "-",
        "- 1",
        "0x1",
        "1_000",
        "1.e5",
        "NaN",
        "Infinity",
        "-Infinity",
        "tru",
        "nul",
        "True",
        "fals",
        "nulll",
        "\"unterminated",
        "\"\\",
        "\"\\x\"",
        "\"\\u12G4\"",
        "\"\\u123\"",
        "\"\\u+123\"",
        "\"\\u-123\"",
        "\"\\u0x12\"",
        "\"\\u1_23\"",
        "\"\\u\u{663}\u{663}\"",
        "\"\\u\"",
        "\"\\ud83d\\u\"",
        "\"\\ud83d\\",
        "\"a\u{1}\"",
        "\"a\nb\"",
        "'a'",
        "\u{feff}{}",
        "\u{a0}{}",
        "/**/{}",
    ] {
        assert_eq!(read(body.as_bytes(), '?'), Err(Unreadable::NotJson), "{body:?}");
    }
    for body in [
        b"\xc3\x28".as_slice(),
        b"\"\xed\xa0\x80\"",
        b"\"\xc0\xaf\"",
        b"\"\xff\"",
        b"[\"\xe2\x82\"]",
    ] {
        assert_eq!(read(body, '?'), Err(Unreadable::NotJson), "{body:?}");
    }
}

#[test]
fn the_limits_of_an_answer() {
    let (most, longest) = (MAX_RESPONSE_NESTING_DEPTH, MAX_RESPONSE_NUMBER_LENGTH);
    for (open, close) in [("[", "]"), (r#"{"a":"#, "}")] {
        let nested = |levels| open.repeat(levels) + "1" + &close.repeat(levels);
        assert!(read(nested(most).as_bytes(), '?').is_ok());
        assert_eq!(read(nested(most + 1).as_bytes(), '?'), Err(Unreadable::TooDeep));
        // It gives up at the level itself, so the rest need not even be JSON.
        assert_eq!(read(open.repeat(most + 1).as_bytes(), '?'), Err(Unreadable::TooDeep));
    }
    for number in ["9".repeat(longest), format!("-1.{}e+10", "5".repeat(longest - 7))] {
        let value = read(format!("[{number}]").as_bytes(), '?').unwrap();
        assert_eq!(value.as_list().unwrap()[0].as_number().unwrap().as_str(), number);
        let longer = format!("[{number}0]");
        assert_eq!(read(longer.as_bytes(), '?'), Err(Unreadable::LongNumber));
    }
}

#[test]
fn what_was_read_goes_out_unchanged() {
    let facts = "{\"a\":[1.50,-0,1E+400,1e-7,1234567890123456789012345678901234.567890,true,null],\
        \"\u{e9}\u{1f600}\":{\"s\":\"\\\"\\u0001\\\\\"}}";
    let Value::Object(read) = read(facts.as_bytes(), '?').unwrap() else { panic!("not an object") };
    let body = write_body(&read, None).unwrap();
    assert_eq!(String::from_utf8(body).unwrap(), format!(r#"{{"facts":{facts}}}"#));
}
