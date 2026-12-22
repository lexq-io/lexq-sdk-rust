//! Writes `src/contract.rs` from `spec/values.json`, the values of the LexQ SDK specification.
//!
//! The test fails when the file is not what this module writes. To write the file again:
//!
//! ```sh
//! UPDATE_CONTRACT=1 cargo test --lib contract
//! ```

use std::fmt::Write as _;
use std::{env, fs};

use crate::contract::{BACKOFF, MAX_ATTEMPTS};
use crate::{Object, Value, json};

const VALUES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/spec/values.json");
const CONTRACT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/contract.rs");

/// Returns the type and the value of a constant, or `None` when the value in `spec/values.json`
/// does not have the form that the constant needs.
type Write = fn(&Value) -> Option<(String, String)>;

/// A value that the client uses: its name in `spec/values.json`, its name in `src/contract.rs`, how
/// it is written, and what it is.
type Listed = (&'static str, &'static str, Write, &'static str);

/// The LexQ constants that the client uses.
const CONSTANTS: [Listed; 1] = [(
    "MAX_REQUEST_NESTING_DEPTH",
    "MAX_REQUEST_NESTING_DEPTH",
    size,
    "How many levels of objects and lists a request body may nest, counting the body's outermost braces. LexQ refuses a deeper one.",
)];

/// Every default of the specification.
const DEFAULTS: [Listed; 16] = [
    ("baseUrl", "BASE_URL", address, "Where calls go unless the client is given another base URL."),
    (
        "deadlineMs",
        "DEADLINE",
        duration,
        "The deadline for a call. It covers every attempt and every wait between attempts.",
    ),
    (
        "attemptTimeoutMs",
        "ATTEMPT_TIMEOUT",
        duration,
        "The timeout for one attempt while retries are on.",
    ),
    ("maxAttempts", "MAX_ATTEMPTS", size, "The most attempts a call makes, counting the first."),
    (
        "backoff",
        "BACKOFF",
        waits,
        "The wait before the next attempt: the first range after the first failed attempt, the second after the second, and so on.",
    ),
    ("rateLimitWait", "RATE_LIMIT_WAIT", wait, "The wait after a 429 that has no Retry-After."),
    ("keyInUseWait", "KEY_IN_USE_WAIT", wait, "The wait after I-002."),
    (
        "breakerThreshold",
        "BREAKER_THRESHOLD",
        count,
        "How many counted calls in a row open the breaker.",
    ),
    (
        "breakerCooldownMs",
        "BREAKER_COOLDOWN",
        duration,
        "How long the breaker stays open before it lets a trial call through.",
    ),
    (
        "maxResponseBytes",
        "MAX_RESPONSE_BYTES",
        size,
        "The largest response body the client reads, in bytes.",
    ),
    (
        "maxResponseNestingDepth",
        "MAX_RESPONSE_NESTING_DEPTH",
        size,
        "How many levels of objects and lists a response body may nest, counting the body's outermost braces.",
    ),
    (
        "maxResponseNumberLength",
        "MAX_RESPONSE_NUMBER_LENGTH",
        size,
        "The longest number a response body may hold, in characters as the body writes it.",
    ),
    (
        "maxMessageLength",
        "MAX_MESSAGE_LENGTH",
        size,
        "The longest part of LexQ's message that an error message keeps, in UTF-16 code units.",
    ),
    (
        "maxKeyPathLength",
        "MAX_KEY_PATH_LENGTH",
        size,
        "The longest key path that an error message keeps, in UTF-16 code units.",
    ),
    (
        "maxErrorCodeLength",
        "MAX_ERROR_CODE_LENGTH",
        size,
        "The longest errorCode that an error keeps, in characters.",
    ),
    (
        "maxTraceIdLength",
        "MAX_TRACE_ID_LENGTH",
        size,
        "The longest trace ID of a failed execution that an error keeps, in characters.",
    ),
];

/// Returns `src/contract.rs` for the values. It fails when they lack a value listed here, when one
/// has another form, or when they hold a default that is not listed.
fn render(values: &str) -> Result<String, String> {
    let values = json::read(values.as_bytes(), '?').map_err(|unreadable| unreadable.to_string())?;
    let part =
        |name| values.get(name).and_then(Value::as_object).cloned().ok_or(format!("no {name}"));
    let mut out = "// Generated from spec/values.json by tests/unit/contract.rs, which says how. Do not edit.\n\n\
        //! The values of the LexQ SDK specification that the client uses.\n\n\
        use std::time::Duration;\n\n\
        use crate::retry::WaitRange;\n"
        .to_owned();
    let mut write = |listed: &[Listed], mut given: Object| {
        for (key, name, write, is) in listed {
            let (of, value) = given
                .remove(key)
                .and_then(|value| write(&value))
                .ok_or(format!("{key} is missing or has another form"))?;
            _ = write!(out, "\n{}pub(crate) const {name}: {of} = {value};\n", comment(is));
        }
        Ok::<_, String>(given)
    };
    write(&CONSTANTS, part("constants")?)?;
    match write(&DEFAULTS, part("defaults")?)?.keys().next() {
        Some(key) => Err(format!("the default {key} is not listed")),
        None => Ok(out),
    }
}

fn address(value: &Value) -> Option<(String, String)> {
    let url = value.as_str().filter(|url| url.starts_with("https://"))?;
    Some(("&str".into(), format!("{url:?}")))
}

fn number(value: &Value) -> Option<u32> {
    u32::try_from(value.as_number()?).ok().filter(|&number| number > 0)
}

fn count(value: &Value) -> Option<(String, String)> {
    Some(("u32".into(), number(value)?.to_string()))
}

fn size(value: &Value) -> Option<(String, String)> {
    Some(("usize".into(), number(value)?.to_string()))
}

fn duration(value: &Value) -> Option<(String, String)> {
    Some(("Duration".into(), format!("Duration::from_millis({})", number(value)?)))
}

fn range(value: &Value) -> Option<String> {
    let (shortest, longest) = (number(value.get("minMs")?)?, number(value.get("maxMs")?)?);
    (shortest <= longest).then(|| format!("WaitRange::from_millis({shortest}, {longest})"))
}

fn wait(value: &Value) -> Option<(String, String)> {
    Some(("WaitRange".into(), range(value)?))
}

fn waits(value: &Value) -> Option<(String, String)> {
    let ranges = value.as_list()?.iter().map(|value| Some(format!("    {},\n", range(value)?)));
    let ranges: Vec<String> = ranges.collect::<Option<_>>()?;
    Some((format!("[WaitRange; {}]", ranges.len()), format!("[\n{}]", ranges.concat())))
}

/// Returns the text as a doc comment with lines of at most 100 characters.
fn comment(text: &str) -> String {
    let mut out = String::new();
    let mut line = "///".to_owned();
    for word in text.split(' ') {
        if line.len() + 1 + word.len() > 100 {
            out += &line;
            out += "\n";
            line = "///".to_owned();
        }
        line += " ";
        line += word;
    }
    out + &line + "\n"
}

#[test]
fn the_contract_is_what_this_module_writes() {
    let want = render(&fs::read_to_string(VALUES).unwrap()).unwrap();
    if env::var_os("UPDATE_CONTRACT").is_some() {
        fs::write(CONTRACT, &want).unwrap();
    }
    assert!(
        fs::read_to_string(CONTRACT).unwrap() == want,
        "src/contract.rs is not what tests/unit/contract.rs writes from spec/values.json. Run: UPDATE_CONTRACT=1 cargo test --lib contract"
    );
}

#[test]
fn values_of_another_form_fail() {
    let values = fs::read_to_string(VALUES).unwrap();
    let four = r#""maxAttempts": 4,"#;
    let form = "maxAttempts is missing or has another form";
    for (old, new, want) in [
        (four, r#""maxAttempts": 4, "maxTries": 4,"#, "the default maxTries is not listed"),
        (four, "", form),
        (four, r#""maxAttempts": 0,"#, form),
        (four, r#""maxAttempts": -4,"#, form),
        (four, r#""maxAttempts": 4.5,"#, form),
        (four, r#""maxAttempts": "4","#, form),
        (
            r#""https://api.lexq.io""#,
            r#""http://api.lexq.io""#,
            "baseUrl is missing or has another form",
        ),
        (r#""maxMs": 100"#, r#""maxMs": 10"#, "backoff is missing or has another form"),
        (
            r#""MAX_REQUEST_NESTING_DEPTH": 32,"#,
            "",
            "MAX_REQUEST_NESTING_DEPTH is missing or has another form",
        ),
    ] {
        assert_eq!(values.matches(old).count(), 1, "spec/values.json does not hold {old} once");
        assert_eq!(render(&values.replace(old, new)), Err(want.to_owned()));
    }
}

#[test]
fn there_is_a_wait_between_any_two_attempts() {
    assert_eq!(BACKOFF.len(), MAX_ATTEMPTS - 1);
}
