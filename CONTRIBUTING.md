# Contributing

These rules cover every change to this repository. What the crate must do is in the LexQ SDK
specification, copied into [spec/SPEC.md](spec/SPEC.md), and how it does that in Rust is in
[CONTRACT.md](CONTRACT.md). The repository holds the client, its contract tests, and
`src/contract.rs`, which a test writes from `spec/values.json`.
`.github/workflows/release.yml` uploads a tagged version to crates.io.

- No test calls LexQ, and a test that needs a server uses a fake one. A change to how a call
  is sent or read also gets one real call against a live tenant before it lands. Outputs
  pasted into the README or comments come from a real run, and the pull request says which
  run.
- Sanitize pasted output. API keys, tenant IDs, user IDs, and personal data become
  placeholders. Apart from those, decision payloads stay exactly as they came back.
- Each method of `Decision` except `data` and `into_data` returns one field LexQ sends, taken
  from the Execution API reference and a real response. What the client's own result adds is in
  [Returning a decision](spec/SPEC.md#returning-a-decision).
- `spec/` holds `SPEC.md` and `values.json`, unchanged copies of one version of the
  specification, and `spec.lock`, which records that version and the SHA-256 of each copy.
  Never edit these files by hand. To report a problem in the specification, open an issue in
  this repository. Maintainers replace the three files together when the crate moves to
  another version of the specification, in one pull request that also names that version in
  `CONTRACT.md` and either changes the code and the tests to match or lists in `CONTRACT.md`
  what the code does not do yet. The tests fail when `spec/` does not hold exactly the three
  files, when one of them is not a regular file, when a copy's SHA-256 differs from the lock,
  or when `CONTRACT.md` names a version other than the lock's, names the lock's more than
  once, or leaves it out. Any string written like `v1.2.3` counts as a version, even one
  meant as a tag of this crate.
- `spec/values.json` holds the LexQ enums and constants the specification uses, the error
  codes it names, and the defaults. From it, `tests/unit/contract.rs` writes every default
  and the LexQ constants the test lists into `src/contract.rs`, as the README says, and fails
  when that file is not what it would write. Never edit `src/contract.rs` by hand. When a new
  version of the specification adds a default, the test fails until it lists that default.
- The crate uses four others, because Rust's standard library has no HTTP client, no TLS, and
  no asynchronous runtime. `hyper` reads and writes HTTP/1.1. `tokio` has the sockets and the
  clock. `tokio-rustls` secures a connection, and `rustls-native-certs` finds the root
  certificates that the operating system trusts. Add another only with a reason in the pull
  request. Every dependency ships into every customer's server, and the `Cargo.lock` of the
  customer's program picks its version, which can differ from the one this crate was tested
  with. `Cargo.toml` names the oldest version of each that the crate supports.
- The crate has no unsafe code of its own, and the compiler refuses any.
- Errors and logging follow [Errors](spec/SPEC.md#errors) in the specification.
- Publish only from a tag. Raise `version` in `Cargo.toml` inside the pull request, where a
  reviewer sees it beside the change that justifies it, and run `cargo build`, which raises it
  in `Cargo.lock`. Point the README's links to this repository's files at the new tag too,
  because crates.io shows each version's README on that version's page. A test fails when one
  names another tag. After the merge, once CI has passed on the commit that the merge adds to
  main, push the matching `v<version>` tag on that commit. The release workflow checks that
  CI passed on the tagged commit, that main holds it, and that the tag names the version in
  `Cargo.toml`. It then tests and packs that version, and uploads it to crates.io once a
  maintainer approves the run in the `crates-io` environment. Approve a run only for a tag you
  pushed, and only after its build job shows that the three checks passed. Never upload a
  package by hand. A version on crates.io can never be overwritten, and `cargo yank` does not
  delete it, so a mistake is fixed only by releasing another version.
- Pick the version number by what breaks. A change is breaking when a call that used to work
  now fails or does something else, or when code that used to compile no longer does. That
  includes removing or renaming a public item, changing a type or the parameters of a
  function, narrowing the values an argument accepts, and changing a safeguard in a way a
  caller notices. Adding a variant to an enum is breaking too, except to `Reason` and
  `Outcome`, which are `#[non_exhaustive]`. So is raising the oldest supported Rust version.
  Before `1.0.0`, a breaking change raises the minor number. From `1.0.0` on, it raises the
  major.
- Link only to lexq.io, docs.lexq.io, and public repositories. Links to the docs.rs pages of
  public crates are allowed too.
- Commit messages take the form `type: description`.

Run commands belong in the README, and the oldest supported Rust version in the README and
`Cargo.toml`.
