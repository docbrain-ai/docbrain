// SPDX-License-Identifier: MIT
//! #522 slice 1a (T9, R522-13; review F1 and F4): the connector reads its checkout's remotes itself and sends them,
//! cleaned, with each capture, in T9's order: the current branch's upstream remote, `origin`, `upstream`. The server
//! names the one that is a connected repository, so a fork's `origin` never hides the `upstream` DocBrain knows.
//! Credentials in a remote never leave the process. Each test makes a scratch git repository with real remotes and
//! runs either the one reading function or the real binary, with no checkout set by hand. All values are synthetic.
//!
//! Mutants: `OriginAlone` and `BreakCheckoutRemotes` fail `checkout_remotes_reads_t9s_three_in_order`;
//! `DropWithCheckout` fails `the_connector_started_in_a_checkout_sends_its_remotes_with_a_capture`.

mod common;

use common::listener;
use docbrain_mcp::checkout_remotes;
use serde_json::{Value, json};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_docbrain-mcp");
const ME: &str = r#"{"name":"synthetic","role":"viewer"}"#;
const TOKEN: &str = "synthetic-remote-token-7f3a";

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git").arg("-C").arg(dir).args(args).stdin(Stdio::null()).output().expect("git");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

/// A checkout whose `origin` is the person's fork (with a token in its URL), whose `upstream` is the project, and
/// whose current branch tracks a third remote.
fn fork_checkout(dir: &Path) {
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["remote", "add", "origin", &format!("https://x-token:{TOKEN}@github.com/Someone/App.git")]);
    git(dir, &["remote", "add", "upstream", "git@github.com:Acme/App.git"]);
    git(dir, &["remote", "add", "mirror", "https://gitlab.com/g/sub/p.git"]);
    git(dir, &["config", "branch.main.remote", "mirror"]);
}

#[test]
fn checkout_remotes_reads_t9s_three_in_order() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    assert_eq!(checkout_remotes(dir), Vec::<String>::new(), "outside a checkout: nothing");

    fork_checkout(dir);
    assert_eq!(
        checkout_remotes(dir),
        ["gitlab:g/sub/p", "github:someone/app", "github:acme/app"],
        "the branch's upstream remote, origin, upstream"
    );

    // A remote outside T9's three is never sent; the branch's remote when it is `origin` is sent once.
    git(dir, &["remote", "add", "other", "https://github.com/Other/Thing.git"]);
    git(dir, &["config", "branch.main.remote", "origin"]);
    assert_eq!(checkout_remotes(dir), ["github:someone/app", "github:acme/app"]);

    // A remote the parser cannot name (a local path) is left out, and the rest still go.
    git(dir, &["remote", "set-url", "origin", "/srv/git/app"]);
    assert_eq!(checkout_remotes(dir), ["github:acme/app"]);

    // Two remotes naming one repository: sent once.
    git(dir, &["remote", "set-url", "origin", "https://github.com/acme/app"]);
    assert_eq!(checkout_remotes(dir), ["github:acme/app"]);

    // `upstream` alone, on a detached head (no branch, so no branch remote).
    let solo = tempfile::tempdir().expect("tempdir");
    git(solo.path(), &["init", "-q", "-b", "main"]);
    git(solo.path(), &["remote", "add", "upstream", "git@github.com:Acme/App.git"]);
    git(solo.path(), &["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false", "commit", "-q", "--allow-empty", "-m", "t"]);
    git(solo.path(), &["checkout", "-q", "--detach"]);
    assert_eq!(checkout_remotes(solo.path()), ["github:acme/app"]);
}

/// Review F4: `McpServer::new()` (the binary an editor starts) reads the checkout it is started in and sends its
/// remotes with a capture; nothing sets the checkout by hand. The token in `origin` reaches no request.
#[test]
fn the_connector_started_in_a_checkout_sends_its_remotes_with_a_capture() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tempfile::tempdir().expect("tempdir");
    fork_checkout(tmp.path());
    let (url, rx) = listener("200 OK", ME);

    let mut child = Command::new(BIN)
        .current_dir(tmp.path())
        .env_clear()
        .env("PATH", std::env::var_os("PATH").expect("PATH"))
        .env("HOME", home.path())
        .env("DOCBRAIN_SERVER_URL", &url)
        .env("DOCBRAIN_API_KEY", "db_synthetic_key")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn docbrain-mcp");
    let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "docbrain_annotate", "arguments": {"file_path": "src/a.rs", "annotation": "why"}}});
    let mut stdin = child.stdin.take().expect("stdin");
    writeln!(stdin, "{call}").expect("write the call");
    drop(stdin);
    let out = child.wait_with_output().expect("the connector exits when stdin closes");
    assert!(out.status.success(), "connector failed: {}", String::from_utf8_lossy(&out.stderr));

    let requests: Vec<String> = rx.try_iter().collect();
    assert!(requests.iter().all(|r| !r.contains(TOKEN)), "a remote's credentials reached the server");
    let capture = requests.iter().find(|r| r.starts_with("POST /api/v1/fragments ")).expect("the capture reached the server");
    let body: Value = serde_json::from_str(capture.split("\r\n\r\n").nth(1).expect("a body").trim()).expect("JSON body");
    assert_eq!(body["repositories"], json!(["gitlab:g/sub/p", "github:someone/app", "github:acme/app"]));
}
