// SPDX-License-Identifier: MIT
//! `docbrain ci analyze` and `docbrain ci deploy-capture` name the space they write into. The server's CI routes
//! refuse a key limited to some spaces unless the call names one of them, so both commands take `--space <KEY>` and
//! send it as the request's `space`. Without the flag the request is the one the CLI always sent, with no `space`
//! key at all, so a key with no space limit is served exactly as before.
//!
//! Every test runs the real binary with a cleared environment, a scratch HOME with no saved sign-in, and
//! DOCBRAIN_SERVER_URL and DOCBRAIN_API_KEY pointed at a local recorder, then reads the request the recorder got.
//! All values are synthetic.

mod common;

use common::listener;
use serde_json::{Value, json};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc::Receiver;

const BIN: &str = env!("CARGO_BIN_EXE_docbrain-cli");

/// The server's answer to a pull request with nothing to extract.
const ANALYZED: &str = r#"{"fragments_created":0,"fragments":[],"already_analyzed":false}"#;
/// The server's answer to a deploy it recorded.
const CAPTURED: &str = r#"{"fragment_id":null,"summary":"SYNTH deploy recorded"}"#;
/// The server's plain-text refusal of a key limited to some spaces that names none of them.
const REFUSED: &str = "This API key cannot write to space GENERAL";

const ANALYZE: &[&str] =
    &["ci", "analyze", "--pr-number", "42", "--repo", "acme/platform", "--pr-title", "Raise the replica floor"];
const DEPLOY: &[&str] =
    &["ci", "deploy-capture", "--service", "payment-gateway", "--version", "2.4.1", "--environment", "production"];
const ANALYZE_PATH: &str = "/api/v1/ci/analyze";
const DEPLOY_PATH: &str = "/api/v1/ci/deploy-capture";

/// The request each command sends without `--space`: the fields above and nothing else.
fn analyze_body() -> Value {
    json!({"pr_number": 42, "repo": "acme/platform", "pr_title": "Raise the replica floor"})
}

fn deploy_body() -> Value {
    json!({"service": "payment-gateway", "version": "2.4.1", "environment": "production"})
}

fn with<'a>(base: &[&'a str], more: &[&'a str]) -> Vec<&'a str> {
    base.iter().chain(more).copied().collect()
}

/// Runs the binary with `args` against `server`, from a scratch HOME with no saved sign-in.
fn run(server: &str, args: &[&str]) -> Output {
    let home = tempfile::tempdir().unwrap();
    Command::new(BIN)
        .args(args)
        .current_dir(home.path())
        .env_clear()
        .env("HOME", home.path())
        .env("DOCBRAIN_SERVER_URL", server)
        .env("DOCBRAIN_API_KEY", "SYNTH_CI_KEY")
        .stdin(Stdio::null())
        .output()
        .expect("spawn docbrain-cli")
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

/// The JSON body of the one request the recorder received, which must be a POST to `path`.
fn body_sent(rx: &Receiver<String>, path: &str, out: &Output) -> Value {
    let requests: Vec<String> = rx.try_iter().collect();
    assert_eq!(requests.len(), 1, "one request to {path} expected:\n{}\n---\n{}", requests.join("\n"), text(out));
    let request = &requests[0];
    assert!(request.starts_with(&format!("POST {path} ")), "{request}");
    let (_, body) = request.split_once("\r\n\r\n").expect("a request with a body");
    serde_json::from_str(body).unwrap_or_else(|e| panic!("{e}: {body}"))
}

/// `--space` is sent as the request's `space`, exactly as typed: the server matches it in any letter case and stores
/// it as named, so the CLI never changes it. Every other field is what the command sends without the flag.
#[test]
fn analyze_sends_the_space_it_is_given() {
    for space in ["PLATFORM", "team-a"] {
        let (url, rx) = listener("200 OK", ANALYZED);
        let out = run(&url, &with(ANALYZE, &["--space", space]));
        assert!(out.status.success(), "--space {space}: {}", text(&out));
        let mut want = analyze_body();
        want["space"] = json!(space);
        assert_eq!(body_sent(&rx, ANALYZE_PATH, &out), want, "--space {space}");
    }
}

/// The same for a deploy.
#[test]
fn deploy_capture_sends_the_space_it_is_given() {
    for space in ["PLATFORM", "team-a"] {
        let (url, rx) = listener("200 OK", CAPTURED);
        let out = run(&url, &with(DEPLOY, &["--space", space]));
        assert!(out.status.success(), "--space {space}: {}", text(&out));
        let mut want = deploy_body();
        want["space"] = json!(space);
        assert_eq!(body_sent(&rx, DEPLOY_PATH, &out), want, "--space {space}");
    }
}

/// Without `--space` neither request has a `space` key, not even `null`: each is the request the CLI always sent, so
/// a key with no space limit is served as before.
#[test]
fn without_space_neither_request_names_a_space() {
    for (args, path, answer, want) in
        [(ANALYZE, ANALYZE_PATH, ANALYZED, analyze_body()), (DEPLOY, DEPLOY_PATH, CAPTURED, deploy_body())]
    {
        let (url, rx) = listener("200 OK", answer);
        let out = run(&url, args);
        assert!(out.status.success(), "{args:?}: {}", text(&out));
        let got = body_sent(&rx, path, &out);
        assert!(got.get("space").is_none(), "{args:?} sent a space key: {got}");
        assert_eq!(got, want, "{args:?}");
    }
}

/// A refusal reaches whoever runs the command: the status and the server's own text on stderr, nothing on stdout,
/// and a non-zero exit, so a CI step fails instead of passing quietly. The CLI already did this; it is pinned here
/// because a limited key that names none of its spaces now gets exactly this answer.
#[test]
fn a_refusal_is_printed_with_its_status_and_text_and_exits_non_zero() {
    for (args, path) in [(ANALYZE, ANALYZE_PATH), (DEPLOY, DEPLOY_PATH)] {
        let (url, rx) = listener("403 Forbidden", REFUSED);
        let out = run(&url, args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{args:?} exited 0 on a 403: {}", text(&out));
        assert!(stderr.contains("403") && stderr.contains(REFUSED), "{args:?}: {stderr}");
        assert!(out.stdout.is_empty(), "{args:?} wrote to stdout on a refusal: {}", text(&out));
        assert!(body_sent(&rx, path, &out).get("space").is_none(), "{args:?}");
    }
}

/// `--space` given twice is refused before any request is sent, so a call never goes out with a space its author did
/// not mean.
#[test]
fn a_second_space_is_refused_before_any_request() {
    for args in [ANALYZE, DEPLOY] {
        let (url, rx) = listener("200 OK", "{}");
        let out = run(&url, &with(args, &["--space", "PLATFORM", "--space", "ENG"]));
        assert!(!out.status.success(), "{args:?}: {}", text(&out));
        assert!(rx.try_iter().next().is_none(), "{args:?}: a request was sent");
    }
}
