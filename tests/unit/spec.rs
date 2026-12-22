//! Checks that `spec/` is the copy of the specification that `CONTRACT.md` names.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use aws_lc_rs::digest::{SHA256, digest};

use crate::contract::*;
use crate::network::{HEAD_START, MOST_LOOKUPS};
use crate::retry::{ACTION_FAILED, KEY_IN_USE, KEY_SPENT, QUOTA_EXCEEDED};
use crate::transport::{LONGEST_UNUSED, MOST_UNUSED};
use crate::{Value, json};

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

/// The content of each file in `spec/`, or `None` for one that is not a regular file.
type Files = BTreeMap<String, Option<Vec<u8>>>;

fn files() -> Files {
    let folder = fs::read_dir(Path::new(ROOT).join("spec")).unwrap().map(Result::unwrap);
    folder
        .map(|entry| {
            let regular = entry.file_type().unwrap().is_file();
            let content = regular.then(|| fs::read(entry.path()).unwrap());
            (entry.file_name().into_string().unwrap(), content)
        })
        .collect()
}

fn contract() -> String {
    read("CONTRACT.md")
}

fn read(file: &str) -> String {
    fs::read_to_string(Path::new(ROOT).join(file)).unwrap()
}

/// Returns the words of a file with one space between them, without the marks of its comments.
fn words(file: &str) -> String {
    let text = read(file);
    let lines = text.lines().map(|line| line.trim_start().trim_start_matches("///"));
    lines.flat_map(str::split_whitespace).collect::<Vec<_>>().join(" ")
}

fn values() -> Value {
    json::read(read("spec/values.json").as_bytes(), '?').unwrap()
}

/// Returns the versions that a text names, such as v1.2.3.
fn versions(text: &str) -> Vec<&str> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '.')
        .map(|word| word.trim_end_matches('.'))
        .filter(|word| {
            let numbers: Option<Vec<_>> =
                word.strip_prefix('v').map(|numbers| numbers.split('.').collect());
            numbers.is_some_and(|numbers| {
                numbers.len() == 3
                    && numbers.iter().all(|part| {
                        !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit())
                    })
            })
        })
        .collect()
}

/// Fails with what is wrong with the files or with the version that the contract names.
fn check(files: &Files, contract: &str) -> Result<(), String> {
    if let Some((name, _)) = files.iter().find(|(_, content)| content.is_none()) {
        return Err(format!("spec/{name} is not a regular file"));
    }
    let names: Vec<&str> = files.keys().map(String::as_str).collect();
    if names != ["SPEC.md", "spec.lock", "values.json"] {
        return Err(format!("spec/ holds {names:?}"));
    }
    let lock = files["spec.lock"].as_deref().unwrap_or_default();
    let lock =
        json::read(lock, '?').map_err(|unreadable| format!("spec/spec.lock comes {unreadable}"))?;
    for name in ["SPEC.md", "values.json"] {
        let sum = digest(&SHA256, files[name].as_deref().unwrap_or_default());
        let sum: String = sum.as_ref().iter().map(|byte| format!("{byte:02x}")).collect();
        let recorded = lock.get("files").and_then(|files| files.get(name)?.get("sha256")?.as_str());
        if recorded != Some(&sum) {
            return Err(format!("spec/{name} is not the copy that spec/spec.lock records"));
        }
    }
    let version = lock.get("version").and_then(Value::as_str).unwrap_or_default();
    match versions(contract).as_slice() {
        [named] if *named == version => Ok(()),
        named => Err(format!("CONTRACT.md names the versions {named:?}")),
    }
}

#[test]
fn the_specification_is_the_copy_that_the_contract_names() {
    assert_eq!(check(&files(), &contract()), Ok(()));
}

#[test]
fn a_changed_specification_fails() {
    type Change = fn(&mut Files, &mut String);
    let flip = |files: &mut Files, name: &str| {
        files.get_mut(name).unwrap().as_mut().unwrap()[0] ^= 1;
    };
    let cases: [(Change, &str); 8] = [
        (
            |files, _| _ = files.insert("SPEC.md".into(), Some(b"other".to_vec())),
            "spec/SPEC.md is not the copy that spec/spec.lock records",
        ),
        (
            |files, _| _ = files.insert("values.json".into(), Some(Vec::new())),
            "spec/values.json is not the copy that spec/spec.lock records",
        ),
        (|files, _| _ = files.insert("SPEC.md".into(), None), "spec/SPEC.md is not a regular file"),
        (
            |files, _| _ = files.insert("notes.md".into(), Some(Vec::new())),
            r#"spec/ holds ["SPEC.md", "notes.md", "spec.lock", "values.json"]"#,
        ),
        (|files, _| _ = files.remove("values.json"), r#"spec/ holds ["SPEC.md", "spec.lock"]"#),
        (
            |files, _| _ = files.insert("spec.lock".into(), Some(b"{".to_vec())),
            "spec/spec.lock comes with a body that is not JSON",
        ),
        (|_, contract| contract.clear(), "CONTRACT.md names the versions []"),
        (
            |_, contract| *contract = "It follows v9.9.9.".into(),
            r#"CONTRACT.md names the versions ["v9.9.9"]"#,
        ),
    ];
    for (change, want) in cases {
        let (mut files, mut contract) = (files(), contract());
        change(&mut files, &mut contract);
        assert_eq!(check(&files, &contract), Err(want.to_owned()));
    }
    // The version of the lock, but twice.
    let contract = contract();
    let version = versions(&contract)[0];
    let twice = check(&files(), &format!("{contract} {version}"));
    assert_eq!(twice, Err(format!("CONTRACT.md names the versions [{version:?}, {version:?}]")));
    let mut files = files();
    flip(&mut files, "SPEC.md");
    assert!(check(&files, &contract).is_err());
}

#[test]
fn what_counts_as_a_version() {
    assert_eq!(versions("v1.2.3, (v10.20.30) and v0.0.1."), ["v1.2.3", "v10.20.30", "v0.0.1"]);
    assert_eq!(versions("1.2.3 v1.2 v1.2.3.4 v1.2.x xv1.2.3 v1..3 HTTP/1.1"), Vec::<&str>::new());
}

#[test]
fn the_error_codes_are_in_the_specification() {
    let values = values();
    let codes = values.get("errorCodes").and_then(Value::as_list).unwrap();
    for code in [KEY_IN_USE, KEY_SPENT, QUOTA_EXCEEDED, ACTION_FAILED] {
        let is_code = |known: &Value| known.get("code").and_then(Value::as_str) == Some(code);
        assert!(codes.iter().any(is_code), "spec/values.json does not hold {code}");
    }
}

#[test]
fn the_documentation_states_the_values_of_the_client() {
    let values = values();
    let constant = |name| {
        let value = values.get("constants").and_then(|constants| constants.get(name)?.as_number());
        value.unwrap().as_str().to_owned()
    };
    let key_length = constant("IDEMPOTENCY_KEY_MAX_LENGTH");
    let hours = constant("REPLAY_RETENTION_HOURS");
    let (deadline, attempt) = (DEADLINE.as_secs(), ATTEMPT_TIMEOUT.as_secs());
    let (threshold, cooldown) = (BREAKER_THRESHOLD, BREAKER_COOLDOWN.as_secs());
    let unused = LONGEST_UNUSED.as_secs();
    let head_start = HEAD_START.as_millis();
    for (file, statement) in [
        ("src/client.rs", format!("the URL that calls go to, `{BASE_URL}` by default")),
        ("src/client.rs", format!("how long a call can take, {deadline} seconds by default")),
        ("src/client.rs", format!("while retries are on, {attempt} seconds by default")),
        ("src/client.rs", format!("open the circuit breaker, {threshold} by default")),
        ("src/client.rs", format!("lets a trial call through, {cooldown} seconds by default")),
        ("src/client.rs", format!("repeating the call with the same key within {hours} hours")),
        ("src/execute.rs", format!("LexQ takes up to {key_length} of them")),
        ("README.md", format!("the limit of {MAX_ATTEMPTS} attempts")),
        ("README.md", format!("a {deadline}-second deadline and {attempt} seconds per attempt")),
        ("README.md", format!("after {threshold} counted calls in a row, calls go")),
        ("README.md", format!("straight to the fallback for {cooldown} seconds")),
        ("README.md", format!("a connection that no call uses for {unused} seconds")),
        ("README.md", format!("LexQ takes up to {key_length} of them")),
        ("README.md", format!("repeating the call within {hours} hours")),
        ("README.md", format!("a repeat within {hours} hours returns it")),
        ("CONTRACT.md", format!("has not answered after {head_start} ms")),
        ("CONTRACT.md", format!("at most {MOST_LOOKUPS} lookups running at once")),
        ("CONTRACT.md", format!("keeps up to {MOST_UNUSED} connections open between calls")),
        ("CONTRACT.md", format!("a connection that no call uses for {unused} seconds")),
    ] {
        assert!(words(file).contains(&statement), "{file} does not say {statement:?}");
    }

    let codes = values.get("errorCodes").and_then(Value::as_list).unwrap();
    let status = |code: &str| {
        let is_code = |known: &&Value| known.get("code").and_then(Value::as_str) == Some(code);
        Some(codes.iter().find(is_code)?.get("httpStatus")?.as_number()?.as_str())
    };
    let readme = words("README.md");
    // The README gives a code its status as in `400` (`P-015`) or a `500` with `C-004`.
    let spans: Vec<&str> = readme.split('`').collect();
    let mut stated = 0;
    for span in spans.windows(3) {
        if span[0].parse::<u16>().is_ok() && [" (", " with "].contains(&span[1]) {
            assert_eq!(Some(span[0]), status(span[2]), "the status of {} in README.md", span[2]);
            stated += 1;
        }
    }
    assert_ne!(stated, 0, "README.md gives no error code a status, so this checks none");
}

#[test]
fn the_documentation_and_ci_name_the_oldest_version_of_rust() {
    let oldest = env!("CARGO_PKG_RUST_VERSION");
    for (file, statement) in [
        ("README.md", format!("It needs Rust {oldest} or later")),
        ("README.md", format!("The tests need Rust {oldest} or later")),
        (".github/workflows/ci.yml", format!("rust: [\"{oldest}\", ")),
    ] {
        assert!(words(file).contains(&statement), "{file} does not say {statement:?}");
    }
}
