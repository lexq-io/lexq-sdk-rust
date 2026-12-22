//! The example of README.md does what README.md says, and the links of the documents lead somewhere.

#[allow(dead_code)]
#[path = "../examples/checkout.rs"]
mod checkout;
mod support;

use std::fs;
use std::path::Path;

use lexq::{Client, Decimal};

use support::{API_KEY, Fake, Reply, fails, raw};

/// Where GitHub shows the files of this version. README.md has to name the version, because
/// crates.io shows each version's README, and a file on main belongs to the newest one.
const FILES: &str =
    concat!("https://github.com/lexq-io/lexq-sdk-rust/blob/v", env!("CARGO_PKG_VERSION"), "/");

fn read(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(name);
    fs::read_to_string(path).unwrap_or_else(|error| panic!("{name}: {error}"))
}

#[test]
fn the_example_of_the_readme_is_the_one_that_these_tests_run() {
    let readme = read("README.md");
    let examples: Vec<&str> = readme.split("```rust\n").skip(1).collect();
    assert_eq!(examples.len(), 1);
    let example = examples[0].split("```").next().unwrap();
    assert!(example == read("examples/checkout.rs"), "README.md differs from examples/checkout.rs");
}

/// Runs the example against a stand-in for LexQ that gives this reply.
async fn charge(reply: Reply) -> (String, bool) {
    let fake = Fake::new(vec![reply]);
    let client = Client::builder(API_KEY).base_url(fake.listen().await).build().unwrap();
    let amount: Decimal = "150000".parse().unwrap();
    let (amount, blocked) =
        checkout::charge(&client, "group-1", "42", "customer-1", amount).await.unwrap();
    let requests = fake.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path(), "/api/v1/execution/groups/group-1");
    assert_eq!(requests[0].header("idempotency-key"), "checkout-42");
    assert_eq!(
        requests[0].body,
        r#"{"facts":{"customerTier":"VIP","paymentAmount":150000},"contexts":{"trafficKey":"customer-1"}}"#
    );
    (amount.to_string(), blocked)
}

/// Answers with a decision whose layer of this name holds these facts.
fn decides(layer: &str, facts: &str) -> Reply {
    let data =
        format!(r#""traceId":"t","executedAt":"now","totalProcessingTimeMs":3,"{layer}":{facts}"#);
    raw(200, "", &format!(r#"{{"result":"SUCCESS","data":{{{data}}}}}"#))
}

#[tokio::test]
async fn the_example() {
    let changed = decides("mutatedFacts", r#"{"paymentAmount":135000.50}"#);
    assert_eq!(charge(changed).await, ("135000.50".to_owned(), false));
    for layer in ["inputFacts", "mutatedFacts", "generatedVariables"] {
        for blocks in [true, false] {
            let decided = decides(layer, &format!(r#"{{"isBlocked":{blocks}}}"#));
            assert_eq!(charge(decided).await, ("150000".to_owned(), blocks), "{layer}");
        }
    }
    // It charges the full amount when the call fails.
    assert_eq!(charge(fails(400, "P-015")).await, ("150000".to_owned(), false));
}

/// Returns the targets of the links in a document. Code can look like a link, so it is left out.
fn links(markdown: &str) -> Vec<String> {
    let outside_blocks = markdown.split("\n```").step_by(2).collect::<Vec<_>>().join("\n");
    let prose = outside_blocks.split('`').step_by(2).collect::<Vec<_>>().join("code");
    prose.split("](").skip(1).map(|rest| rest.split(')').next().unwrap().to_owned()).collect()
}

/// Fails the test unless the target is a file of the repository, or a heading in one. A target
/// without a file is a heading of the document itself.
fn assert_leads_somewhere(document: &str, target: &str) {
    let (file, heading) = target.split_once('#').unwrap_or((target, ""));
    let text = read(if file.is_empty() { document } else { file });
    let anchors = text.lines().filter(|line| line.starts_with('#')).map(|line| {
        let heading = line.trim_start_matches('#').trim().to_lowercase().replace(' ', "-");
        heading.replace(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_'), "")
    });
    let found = heading.is_empty() || anchors.into_iter().any(|anchor| anchor == heading);
    assert!(found, "{document} links to {target}, which has no such heading");
}

#[test]
fn the_links_of_the_documents() {
    for document in ["AGENTS.md", "CONTRACT.md", "CONTRIBUTING.md", "SECURITY.md"] {
        for target in links(&read(document)) {
            if !target.starts_with("https://") {
                assert_leads_somewhere(document, &target);
            }
        }
    }
    for import in read("CLAUDE.md").lines() {
        assert_leads_somewhere("CLAUDE.md", import.strip_prefix('@').unwrap());
    }

    let targets = links(&read("README.md"));
    let files: Vec<&str> = targets.iter().filter_map(|target| target.strip_prefix(FILES)).collect();
    assert!(files.len() > 5, "README.md links to {files:?}");
    for file in files {
        assert_leads_somewhere("README.md", file);
    }
    for target in targets {
        // crates.io points a relative link at the default branch, whose files belong to the newest
        // version.
        let outside = target.starts_with("https://") && !target.contains("lexq-sdk-rust");
        assert!(outside || target.starts_with(FILES), "README.md links to {target}");
    }
}
