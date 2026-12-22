//! Texts that the client did not write, made fit for one line of a log.

use crate::text::{cut, escaped, one_line, unprintable};

#[test]
fn what_would_break_a_line_or_change_how_it_reads() {
    for c in [
        '\0',
        '\t',
        '\n',
        '\u{1f}',
        '\u{7f}',
        '\u{80}',
        '\u{9f}',
        '\u{ad}',
        '\u{61c}',
        '\u{180e}',
        '\u{200b}',
        '\u{200f}',
        '\u{2028}',
        '\u{2029}',
        '\u{202a}',
        '\u{202e}',
        '\u{2060}',
        '\u{206f}',
        '\u{feff}',
        '\u{fff9}',
        '\u{fffb}',
        '\u{1bca0}',
        '\u{1d17a}',
        '\u{e0001}',
        '\u{e0041}',
        '\u{e007f}',
    ] {
        assert!(unprintable(c), "{c:?}");
    }
    for c in [
        ' ',
        '~',
        'a',
        '\u{a0}',
        '\u{ac}',
        '\u{ae}',
        '\u{e9}',
        '\u{200a}',
        '\u{2010}',
        '\u{2027}',
        '\u{202f}',
        '\u{205f}',
        '\u{2070}',
        '\u{3000}',
        '\u{fffc}',
        '\u{fffd}',
        '\u{1f600}',
        '\u{e0100}',
        '\u{e01ef}',
        '\u{10fffd}',
    ] {
        assert!(!unprintable(c), "{c:?}");
    }
}

#[test]
fn escapes() {
    for (text, want) in [
        ("facts.items[3]", "facts.items[3]"),
        ("\u{e9}\u{20ac}\u{1f600}", "\u{e9}\u{20ac}\u{1f600}"),
        ("a\u{a0}b", "a\u{a0}b"),
        ("a\nb", r"a\u000ab"),
        ("\0\t\u{7f}\u{85}", r"\u0000\u0009\u007f\u0085"),
        ("\u{202e}\u{200b}\u{ad}\u{feff}", r"\u202e\u200b\u00ad\ufeff"),
        // A tag letter takes two UTF-16 code units.
        ("\u{e0041}", r"\udb40\udc41"),
        ("\u{2028}\u{2029}", r"\u2028\u2029"),
    ] {
        assert_eq!(escaped(text, 100), want);
    }
    // It stops once it has more than a cut would leave.
    assert_eq!(escaped(&"a".repeat(1000), 10), "a".repeat(11));
    assert_eq!(escaped(&"\n".repeat(1000), 10), r"\u000a\u000a");
}

#[test]
fn cuts() {
    for (text, want) in [
        ("", ""),
        ("abc", "abc"),
        ("abcd", "abc..."),
        ("a\u{1f600}", "a\u{1f600}"),
        ("ab\u{1f600}", "ab..."),
        ("\u{1f600}\u{1f600}", "\u{1f600}..."),
        ("\u{e9}\u{e9}\u{e9}", "\u{e9}\u{e9}\u{e9}"),
    ] {
        assert_eq!(cut(text, 3), want);
        assert_eq!(one_line(text, 3), want);
    }
}

#[test]
fn one_line_of_several() {
    let spaces = |count| " ".repeat(count);
    for (text, longest, want) in [
        (" a\r\n\u{2028}b\u{202e} c\0 ".to_owned(), 100, "a b  c".to_owned()),
        ("\0\u{a0}\u{2003}".to_owned(), 100, String::new()),
        ("a\u{a0}\u{2003}b".to_owned(), 100, "a\u{a0}\u{2003}b".to_owned()),
        ("abc   ".to_owned(), 3, "abc".to_owned()),
        ("abc\n\n\n".to_owned(), 3, "abc".to_owned()),
        (format!("a{}b", spaces(9)), 11, format!("a{}b", spaces(9))),
        (format!("a{}b", spaces(1000)), 10, format!("a{}...", spaces(9))),
        (format!("a{}b", "\0 ".repeat(1000)), 10, format!("a{}...", spaces(9))),
        (format!("a{}", spaces(1000)), 10, "a".to_owned()),
    ] {
        assert_eq!(one_line(&text, longest), want);
    }
}
