//! Writes the body of a request, and reads the body of an answer.

use std::fmt::{self, Write as _};
use std::{error, mem};

use crate::contract::{
    MAX_KEY_PATH_LENGTH, MAX_REQUEST_NESTING_DEPTH, MAX_RESPONSE_NESTING_DEPTH,
    MAX_RESPONSE_NUMBER_LENGTH,
};
use crate::decimal::{Decimal, NotFinite, number_end};
use crate::text::{cut, escaped};
use crate::value::{Object, Value};

/// Why the client does not send a request.
#[derive(Debug)]
pub(crate) struct Refusal {
    /// What the error of the call says. It names a value by its key path, and never quotes it.
    pub(crate) message: String,
    pub(crate) cause: Cause,
}

/// What stopped a request, as the source of the call's error.
#[derive(Clone, Debug)]
pub(crate) enum Cause {
    NotFinite(NotFinite),
    Rule(Rule),
}

impl Cause {
    pub(crate) fn as_error(&self) -> &(dyn error::Error + 'static) {
        match self {
            Cause::NotFinite(value) => value,
            Cause::Rule(rule) => rule,
        }
    }
}

/// A rule that a request breaks.
#[derive(Clone, Debug)]
pub(crate) struct Rule(pub(crate) &'static str);

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl error::Error for Rule {}

/// Returns the request body: the facts, and the contexts unless there are none. The keys of each
/// object go out sorted.
pub(crate) fn write_body(facts: &Object, contexts: Option<&Object>) -> Result<Vec<u8>, Refusal> {
    let mut body = String::with_capacity(512);
    body.push_str("{\"facts\":");
    // The body's outermost braces are the first level, so the facts are the second.
    write_object(&mut body, facts, 2, &Path::Root("facts"))?;
    if let Some(contexts) = contexts {
        body.push_str(",\"contexts\":");
        write_object(&mut body, contexts, 2, &Path::Root("contexts"))?;
    }
    body.push('}');
    Ok(body.into_bytes())
}

/// Where a value is. It becomes text only when the client refuses the value.
enum Path<'a> {
    Root(&'static str),
    Key(&'a Path<'a>, &'a str),
    Index(&'a Path<'a>, usize),
}

impl fmt::Display for Path<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Path::Root(root) => f.write_str(root),
            Path::Key(outer, key) => write!(f, "{outer}.{key}"),
            Path::Index(outer, index) => write!(f, "{outer}[{index}]"),
        }
    }
}

impl Path<'_> {
    fn refuse(&self, problem: impl fmt::Display, cause: Cause) -> Refusal {
        let path = cut(&escaped(&self.to_string(), MAX_KEY_PATH_LENGTH), MAX_KEY_PATH_LENGTH);
        Refusal { message: format!("{path} {problem}"), cause }
    }

    fn too_deep(&self) -> Refusal {
        let problem = format!(
            "would nest the request body more than {MAX_REQUEST_NESTING_DEPTH} levels deep"
        );
        self.refuse(problem, Cause::Rule(Rule("the request body is nested too deep")))
    }
}

/// Writes one value. `level` is the level of nesting it takes if it is an object or a list. The
/// function calls itself once for each level, so the limit on them bounds the stack too.
fn write_value(
    body: &mut String,
    value: &Value,
    level: usize,
    path: &Path<'_>,
) -> Result<(), Refusal> {
    match value {
        Value::Null => body.push_str("null"),
        Value::Bool(value) => body.push_str(if *value { "true" } else { "false" }),
        Value::Number(number) => body.push_str(number.as_str()),
        Value::String(text) => write_text(body, text),
        Value::Object(object) => write_object(body, object, level, path)?,
        Value::NotFinite(value) => {
            return Err(path.refuse(format_args!("is {value}"), Cause::NotFinite(*value)));
        }
        Value::List(list) => {
            if level > MAX_REQUEST_NESTING_DEPTH {
                return Err(path.too_deep());
            }
            body.push('[');
            for (index, value) in list.iter().enumerate() {
                if index > 0 {
                    body.push(',');
                }
                write_value(body, value, level + 1, &Path::Index(path, index))?;
            }
            body.push(']');
        }
    }
    Ok(())
}

fn write_object(
    body: &mut String,
    object: &Object,
    level: usize,
    path: &Path<'_>,
) -> Result<(), Refusal> {
    if level > MAX_REQUEST_NESTING_DEPTH {
        return Err(path.too_deep());
    }
    body.push('{');
    for (index, (key, value)) in object.iter().enumerate() {
        if index > 0 {
            body.push(',');
        }
        write_text(body, key);
        body.push(':');
        write_value(body, value, level + 1, &Path::Key(path, key))?;
    }
    body.push('}');
    Ok(())
}

/// Writes a string with the escapes that JavaScript's `JSON.stringify` writes.
fn write_text(body: &mut String, text: &str) {
    body.push('"');
    let mut rest = text;
    while let Some(at) = rest.find(|c: char| c < ' ' || c == '"' || c == '\\') {
        body.push_str(&rest[..at]);
        match rest.as_bytes()[at] {
            b'"' => body.push_str("\\\""),
            b'\\' => body.push_str("\\\\"),
            0x08 => body.push_str("\\b"),
            0x0c => body.push_str("\\f"),
            b'\n' => body.push_str("\\n"),
            b'\r' => body.push_str("\\r"),
            b'\t' => body.push_str("\\t"),
            // Writing to a string does not fail.
            control => _ = write!(body, "\\u{control:04x}"),
        }
        rest = &rest[at + 1..];
    }
    body.push_str(rest);
    body.push('"');
}

/// What keeps the client from reading a body, in words that follow the status of the answer. They
/// never quote the body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unreadable {
    NotJson,
    TooDeep,
    LongNumber,
}

impl fmt::Display for Unreadable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Unreadable::NotJson => f.write_str("with a body that is not JSON"),
            Unreadable::TooDeep => {
                write!(f, "with a body nested deeper than {MAX_RESPONSE_NESTING_DEPTH} levels")
            }
            Unreadable::LongNumber => {
                write!(f, "with a number longer than {MAX_RESPONSE_NUMBER_LENGTH} characters")
            }
        }
    }
}

/// An object or a list whose end the reader has not reached.
enum Open {
    /// The entries so far, and the key of the next one.
    Object(Vec<(String, Value)>, String),
    List(Vec<Value>),
}

/// Reads a JSON document, which must be UTF-8. A `\uXXXX` escape of a surrogate that is not half
/// of a pair becomes `unpaired`, because a Rust string cannot hold the surrogate.
///
/// The open objects and lists are in a list of their own, so a deep body takes no deep stack.
pub(crate) fn read(body: &[u8], unpaired: char) -> Result<Value, Unreadable> {
    let text = std::str::from_utf8(body).map_err(|_| Unreadable::NotJson)?;
    let mut reader = Reader { text, at: 0, unpaired };
    let mut open = Vec::new();
    loop {
        reader.space();
        let mut value = match reader.peek() {
            Some(b'{' | b'[') if open.len() == MAX_RESPONSE_NESTING_DEPTH => {
                return Err(Unreadable::TooDeep);
            }
            Some(b'{') => {
                reader.at += 1;
                reader.space();
                if !reader.skip(b'}') {
                    open.push(Open::Object(Vec::new(), reader.key()?));
                    continue;
                }
                Value::Object(Object::new())
            }
            Some(b'[') => {
                reader.at += 1;
                reader.space();
                if !reader.skip(b']') {
                    open.push(Open::List(Vec::new()));
                    continue;
                }
                Value::List(Vec::new())
            }
            Some(b'"') => Value::String(reader.string()?),
            Some(b't') => reader.word("true", Value::Bool(true))?,
            Some(b'f') => reader.word("false", Value::Bool(false))?,
            Some(b'n') => reader.word("null", Value::Null)?,
            _ => Value::Number(reader.number()?),
        };
        // The value is whole. It may be the last one of the object or list it is in, which is then
        // whole too.
        loop {
            reader.space();
            value = match open.last_mut() {
                None if reader.at == text.len() => return Ok(value),
                None => return Err(Unreadable::NotJson),
                Some(Open::List(list)) => {
                    list.push(value);
                    if reader.skip(b',') {
                        break;
                    }
                    if !reader.skip(b']') {
                        return Err(Unreadable::NotJson);
                    }
                    let mut list = mem::take(list);
                    list.shrink_to_fit();
                    Value::List(list)
                }
                Some(Open::Object(entries, key)) => {
                    entries.push((mem::take(key), value));
                    if reader.skip(b',') {
                        reader.space();
                        *key = reader.key()?;
                        break;
                    }
                    if !reader.skip(b'}') {
                        return Err(Unreadable::NotJson);
                    }
                    Value::Object(Object::of(mem::take(entries)))
                }
            };
            open.pop();
        }
    }
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
    unpaired: char,
}

impl Reader<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    /// Skips one byte if it is the given one, and reports whether it was.
    fn skip(&mut self, byte: u8) -> bool {
        let found = self.peek() == Some(byte);
        self.at += usize::from(found);
        found
    }

    /// Skips the white space that JSON allows.
    fn space(&mut self) {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.peek() {
            self.at += 1;
        }
    }

    fn word(&mut self, word: &str, value: Value) -> Result<Value, Unreadable> {
        if !self.text.as_bytes()[self.at..].starts_with(word.as_bytes()) {
            return Err(Unreadable::NotJson);
        }
        self.at += word.len();
        Ok(value)
    }

    fn number(&mut self) -> Result<Decimal, Unreadable> {
        let length = number_end(&self.text.as_bytes()[self.at..]);
        if length == 0 {
            return Err(Unreadable::NotJson);
        }
        if length > MAX_RESPONSE_NUMBER_LENGTH {
            return Err(Unreadable::LongNumber);
        }
        self.at += length;
        Ok(Decimal::from_checked(&self.text[self.at - length..self.at]))
    }

    /// Reads a key and the colon after it.
    fn key(&mut self) -> Result<String, Unreadable> {
        let key = self.string()?;
        self.space();
        if self.skip(b':') { Ok(key) } else { Err(Unreadable::NotJson) }
    }

    fn string(&mut self) -> Result<String, Unreadable> {
        if !self.skip(b'"') {
            return Err(Unreadable::NotJson);
        }
        let mut read = String::new();
        loop {
            let from = self.at;
            // Every byte of a character outside ASCII is at least 0x80, so the slices below start
            // and end between characters.
            let plain = self.text.as_bytes()[from..]
                .iter()
                .take_while(|&&byte| byte >= b' ' && byte != b'"' && byte != b'\\');
            self.at += plain.count();
            let part = &self.text[from..self.at];
            if self.skip(b'"') {
                if read.is_empty() {
                    return Ok(part.to_owned());
                }
                read.push_str(part);
                return Ok(read);
            }
            if !self.skip(b'\\') {
                return Err(Unreadable::NotJson);
            }
            read.push_str(part);
            read.push(self.escape()?);
        }
    }

    /// Reads the rest of an escape, after its backslash.
    fn escape(&mut self) -> Result<char, Unreadable> {
        let escaped = self.peek().ok_or(Unreadable::NotJson)?;
        self.at += 1;
        Ok(match escaped {
            b'"' | b'\\' | b'/' => char::from(escaped),
            b'b' => '\u{8}',
            b'f' => '\u{c}',
            b'n' => '\n',
            b'r' => '\r',
            b't' => '\t',
            b'u' => {
                let unit = self.unit(self.at).ok_or(Unreadable::NotJson)?;
                self.at += 4;
                let low = self.text.as_bytes()[self.at..]
                    .starts_with(b"\\u")
                    .then(|| self.unit(self.at + 2))
                    .flatten();
                match char::decode_utf16([unit].into_iter().chain(low)).next() {
                    Some(Ok(whole)) => {
                        if whole > '\u{ffff}' {
                            self.at += 6;
                        }
                        whole
                    }
                    _ => self.unpaired,
                }
            }
            _ => return Err(Unreadable::NotJson),
        })
    }

    /// Reads the four hexadecimal digits that start at the index.
    fn unit(&self, at: usize) -> Option<u16> {
        let digits = self.text.as_bytes().get(at..at + 4)?;
        digits
            .iter()
            .try_fold(0, |unit, &digit| Some(unit << 4 | char::from(digit).to_digit(16)? as u16))
    }
}
