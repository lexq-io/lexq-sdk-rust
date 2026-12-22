//! Makes a text that the client did not write, such as LexQ's message or a key of the facts, fit
//! for one line of a log.

use std::fmt::Write as _;

/// The first and the last of each range of format characters (Cf) in Unicode 18. The ranges also
/// hold the code points that Unicode keeps for characters it may add with no shape of their own,
/// the unassigned ones of `Default_Ignorable_Code_Point`. The standard library has no such table.
const FORMAT: [(char, char); 20] = [
    ('\u{ad}', '\u{ad}'),
    ('\u{600}', '\u{605}'),
    ('\u{61c}', '\u{61c}'),
    ('\u{6dd}', '\u{6dd}'),
    ('\u{70f}', '\u{70f}'),
    ('\u{890}', '\u{891}'),
    ('\u{8e2}', '\u{8e2}'),
    ('\u{180e}', '\u{180e}'),
    ('\u{200b}', '\u{200f}'),
    ('\u{202a}', '\u{202e}'),
    ('\u{2060}', '\u{206f}'),
    ('\u{feff}', '\u{feff}'),
    ('\u{fff0}', '\u{fffb}'),
    ('\u{110bd}', '\u{110bd}'),
    ('\u{110cd}', '\u{110cd}'),
    ('\u{13430}', '\u{1343f}'),
    ('\u{1bca0}', '\u{1bca3}'),
    ('\u{1d173}', '\u{1d17a}'),
    ('\u{e0000}', '\u{e00ff}'),
    ('\u{e01f0}', '\u{e0fff}'),
];

/// Reports whether a character would break the line it is on or change how the line reads: a
/// control character (Cc) such as a line feed, a format character (Cf) such as a right-to-left
/// override, or a line or paragraph separator (Zl and Zp).
pub(crate) fn unprintable(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_control();
    }
    let after = FORMAT.partition_point(|&(first, _)| first <= c);
    c.is_control() || c == '\u{2028}' || c == '\u{2029}' || after > 0 && c <= FORMAT[after - 1].1
}

/// Returns the text with each unprintable character written as a `\uXXXX` escape, one for each
/// UTF-16 code unit. It stops once it has written more than `longest` code units, because what
/// follows would be cut anyway.
pub(crate) fn escaped(text: &str, longest: usize) -> String {
    let mut out = String::new();
    let mut units = 0;
    for c in text.chars() {
        if units > longest {
            break;
        }
        if unprintable(c) {
            for unit in c.encode_utf16(&mut [0; 2]) {
                // Writing to a string does not fail.
                _ = write!(out, "\\u{unit:04x}");
                units += 6;
            }
        } else {
            out.push(c);
            units += c.len_utf16();
        }
    }
    out
}

/// Returns the text cut to at most `longest` UTF-16 code units, with `...` where it was cut. A cut
/// never splits a character that takes two code units, and the `...` is not counted.
pub(crate) fn cut(text: &str, longest: usize) -> String {
    let mut units = 0;
    for (at, c) in text.char_indices() {
        units += c.len_utf16();
        if units > longest {
            return format!("{}...", &text[..at]);
        }
    }
    text.to_owned()
}

/// Returns the text with each run of unprintable characters made one space, the spaces at either
/// end removed, and the rest cut as [`cut`] does. It stops reading once it knows that the text
/// runs past `longest`.
pub(crate) fn one_line(text: &str, longest: usize) -> String {
    let mut out = String::new();
    let mut units = 0;
    // Spaces wait here until another character follows them, so that none is left at the end.
    let mut waiting = Vec::new();
    let mut in_run = false;
    for c in text.chars() {
        let was_in_run = in_run;
        in_run = unprintable(c);
        if in_run && was_in_run {
            continue;
        }
        // Among the printable characters, the white space is the space separators (Zs).
        if in_run || c.is_whitespace() {
            // More spaces than the limit holds would be cut anyway, so no more are kept.
            if !out.is_empty() && waiting.len() <= longest {
                waiting.push(if in_run { ' ' } else { c });
            }
            continue;
        }
        for next in waiting.drain(..).chain([c]) {
            units += next.len_utf16();
            if units > longest {
                out.push_str("...");
                return out;
            }
            out.push(next);
        }
    }
    out
}
