// SPDX-License-Identifier: MIT
//! #1201 (R786-29): `docbrain sources "<question>" [--space S]... [--file PATH]... [--top-k N] [--json]` asks the
//! sources call, `POST /api/v1/sources`, with `X-DocBrain-Caller: cli`.
//! `--json` prints the server's body byte for byte: never decoded into a struct and written again, which drops a field
//! this client does not know (review §A1, the `ask --json` drop). `--file` sends the checkout's cleaned remotes in T9's
//! order and each path from the work tree's top, as `context` does. Without `--json`: one block per source (title,
//! link, edit date, check, first passage line), then the degraded and not-checked lines. A server error is an error,
//! never an empty list. Real git repositories and a fake server; all values are synthetic.
//!
//! Mutants (kit `mutants-p2a`): `CliReserialises` fails `json_prints_the_servers_body_byte_for_byte`; `CliNoCaller`
//! fails `sends_the_question_the_key_and_the_cli_caller`; `CliFileNoRemotes` fails
//! `file_sends_the_checkouts_remotes_and_paths_from_the_top`; `CliErrorAsEmpty` fails
//! `a_server_error_is_an_error_never_an_empty_list`; `CliTextNoAccess` fails
//! `the_text_form_says_a_denial_with_its_referral_unless_silent`. Kit `mutants-p2b`: `CliPartialNeedsASource` fails
//! `the_text_form_says_a_partial_denial_with_no_source_shown`; `CliRemovalUnsaid` and `CliRemovalPerMark` fail
//! `the_text_form_says_once_when_part_of_the_question_was_removed`.

mod common;
#[path = "common/knowledge_repo.rs"]
mod knowledge_repo;

use std::io::Write;
use std::net::TcpListener;
use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use knowledge_repo::{Out, Repo};
use serde_json::{Value, json};

const ROUTE: &str = "/api/v1/sources";
const KEY: &str = "db_synthetic_key";
const TOKEN: &str = "synthetic-remote-token-7f3a";

/// A version 1 reply as a server sends it, with what a re-serialisation would change: `version` before `format`, two
/// spaces and a line break between fields, a field this client does not know (added later within version 1), and no
/// trailing newline. One source in two passages, then a capture whose passage opens with blank lines.
const BODY: &str = "{\"version\":1,  \"format\":\"docbrain-sources\",\n \"zz_added_later\":{\"b\":2,\"a\":1},\
\"question\":\"how does the payment worker retry\",\"refused\":null,\"found\":\"some\",\
\"live_state\":{\"decided\":true,\"about_live_state\":false,\"note\":null},\
\"sources\":[\
{\"rank\":1,\"id\":\"ENG-1\",\"document_id\":\"ENG-1\",\"kind\":\"document\",\"title\":\"Payment worker retries\",\
\"link\":\"https://wiki.example.invalid/ENG-1\",\"space\":\"ENG\",\"source_type\":\"confluence\",\"heading\":\"Retries\",\
\"position\":0,\"content\":\"Three attempts, then the dead-letter queue.\\nThe budget resets hourly.\",\"edited\":\"2026-11-02\",\
\"copy\":\"current\",\"check\":{\"state\":\"not_checked\",\"why\":\"none_on_record\",\"label\":\"Not checked: no claim on record\"},\"stale_claims\":[]},\
{\"rank\":1,\"id\":\"ENG-1\",\"document_id\":\"ENG-1\",\"kind\":\"document\",\"title\":\"Payment worker retries\",\
\"link\":\"https://wiki.example.invalid/ENG-1\",\"space\":\"ENG\",\"source_type\":\"confluence\",\"heading\":\"Backoff\",\
\"position\":1,\"content\":\"Backoff doubles each time.\",\"edited\":\"2026-11-02\",\
\"copy\":\"current\",\"check\":{\"state\":\"not_checked\",\"why\":\"none_on_record\",\"label\":\"Not checked: no claim on record\"},\"stale_claims\":[]},\
{\"rank\":2,\"id\":\"fragment:0b9c3f5e-6a1d-4d8e-9f2a-3c4b5d6e7f80\",\"document_id\":\"fragment:0b9c3f5e-6a1d-4d8e-9f2a-3c4b5d6e7f80\",\
\"kind\":\"capture\",\"title\":\"Keep the retry budget at three\",\
\"link\":\"https://docbrain.example.invalid/captures/0b9c3f5e-6a1d-4d8e-9f2a-3c4b5d6e7f80\",\"space\":\"ENG\",\
\"source_type\":\"fragment\",\"heading\":null,\"position\":0,\
\"content\":\"\\n\\n  We keep three attempts because the provider rate-limits.\",\"edited\":\"undated\",\
\"copy\":{\"not_checked\":\"read_failed\"},\"check\":{\"state\":\"code_changed\",\"label\":\"Code changed since it was checked\"},\
\"stale_claims\":[0]}],\
\"cutoff\":{\"top_k\":5,\"below_floor\":2,\"beyond_top_k\":0},\"left_out\":{\"deleted\":0},\"more\":0,\
\"stale_claims\":[{\"expression\":\"src/retry.rs\",\"asserted\":\"3\",\"current\":\"5\",\"basis\":\"a commit\",\"note\":\"changed\"}],\
\"decisions\":{\"not_checked\":\"no_files_named\"},\"access\":null,\
\"degraded\":[{\"stage\":\"rewrite\",\"detail\":\"the rewrite model failed; the question was searched as asked\",\"severity\":\"degraded\"}],\
\"not_checked\":[{\"what\":\"conflicts between sources\",\"why\":\"no code decides one yet\"}],\"stopped_at\":null}";

/// What the text form prints for [`BODY`]: one block per source (the second passage of the first is not a block of
/// its own), each with its broken claims' notes and its first non-blank passage line, then the degraded and not-checked lines.
const TEXT: &str = "1. Payment worker retries
   https://wiki.example.invalid/ENG-1
   edited 2026-11-02 · Not checked: no claim on record
   Three attempts, then the dead-letter queue.

2. Keep the retry budget at three
   https://docbrain.example.invalid/captures/0b9c3f5e-6a1d-4d8e-9f2a-3c4b5d6e7f80
   undated · Code changed since it was checked
   changed
   We keep three attempts because the provider rate-limits.

degraded: rewrite: the rewrite model failed; the question was searched as asked
not checked: conflicts between sources: no code decides one yet
";

/// A fake DocBrain: it records every request and answers `POST /api/v1/sources` with `status` and `body`; any other
/// request is a 404. The record is sent before the answer.
fn fake(status: &'static str, body: String) -> (String, Receiver<String>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for stream in l.incoming() {
            let Ok(mut s) = stream else { break };
            s.set_read_timeout(Some(Duration::from_secs(5))).ok();
            let request = common::read_request(&mut s);
            let ours = request.lines().next().unwrap_or_default() == format!("POST {ROUTE} HTTP/1.1");
            let (status, body) = if ours { (status, body.clone()) } else { ("404 Not Found", String::new()) };
            let _ = tx.send(request);
            let answer = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = s.write_all(answer.as_bytes());
        }
    });
    (url, rx)
}

/// `docbrain sources <args>` in `cwd`, signed in to `url` by the environment.
fn sources(r: &Repo, cwd: &Path, url: &str, args: &[&str]) -> Out {
    r.run_with(cwd, &[("DOCBRAIN_SERVER_URL", url), ("DOCBRAIN_API_KEY", KEY)], None, &[&["sources"][..], args].concat())
}

fn ok(out: Out) -> Out {
    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
    out
}

fn body_of(request: &str) -> Value {
    serde_json::from_str(request.split("\r\n\r\n").nth(1).expect("a body").trim()).expect("a JSON body")
}

fn only(rx: &Receiver<String>) -> String {
    let all: Vec<String> = rx.try_iter().collect();
    assert_eq!(all.len(), 1, "one request: {all:?}");
    all.into_iter().next().unwrap_or_default()
}

/// `--json` prints the server's body exactly as sent: field order, whitespace and a field this client
/// does not know all survive, and nothing else reaches stdout.
#[test]
fn json_prints_the_servers_body_byte_for_byte() {
    let r = Repo::new();
    let (url, _rx) = fake("200 OK", BODY.to_owned());
    let out = ok(sources(&r, r.dir(), &url, &["how does the payment worker retry", "--json"]));
    assert_eq!(out.stdout, BODY, "the body, byte for byte");
}

/// The request: `POST /api/v1/sources` with the key as a bearer, `X-DocBrain-Caller: cli`, and the question, the
/// spaces and `top_k` as given; no `files` when no file is named.
#[test]
fn sends_the_question_the_key_and_the_cli_caller() {
    let r = Repo::new();
    let (url, rx) = fake("200 OK", BODY.to_owned());
    ok(sources(&r, r.dir(), &url, &["retry budget", "--space", "ENG", "--space", "OPS", "--top-k", "3", "--json"]));
    let request = only(&rx);
    assert_eq!(request.lines().next(), Some(format!("POST {ROUTE} HTTP/1.1").as_str()), "{request}");
    let head = request.split("\r\n\r\n").next().unwrap_or_default().to_ascii_lowercase();
    assert!(head.lines().any(|l| l == "x-docbrain-caller: cli"), "the CLI names its surface: {head}");
    assert!(head.lines().any(|l| l == format!("authorization: bearer {KEY}")), "{head}");
    assert_eq!(body_of(&request), json!({"question": "retry budget", "spaces": ["ENG", "OPS"], "top_k": 3}));

    let (url, rx) = fake("200 OK", BODY.to_owned());
    ok(sources(&r, r.dir(), &url, &["retry budget", "--json"]));
    assert_eq!(body_of(&only(&rx)), json!({"question": "retry budget"}), "nothing but the question");
}

/// A checkout whose `origin` is the person's fork (a token in its URL), whose `upstream` is the project, and whose
/// branch tracks a third remote.
fn checkout() -> Repo {
    let r = Repo::new();
    r.write("charts/api/values.yaml", "replicaCount: 2\n");
    r.commit("first");
    r.git(&["remote", "add", "origin", &format!("https://x-token:{TOKEN}@github.com/Someone/App.git")]);
    r.git(&["remote", "add", "upstream", "git@github.com:Acme/App.git"]);
    r.git(&["remote", "add", "mirror", "https://gitlab.com/g/sub/p.git"]);
    r.git(&["config", "branch.main.remote", "mirror"]);
    r
}

/// T9, as `context`: `--file` sends the checkout's cleaned remotes in T9's order and each path from the work tree's
/// top, whatever directory the command runs in; a remote's credentials reach no request.
#[test]
fn file_sends_the_checkouts_remotes_and_paths_from_the_top() {
    let r = checkout();
    let (url, rx) = fake("200 OK", BODY.to_owned());
    ok(sources(&r, &r.dir().join("charts"), &url, &["retry budget", "--file", "api/values.yaml", "--file", "../README.md", "--json"]));
    let request = only(&rx);
    assert!(!request.contains(TOKEN), "a remote's credentials reached the server");
    let files = body_of(&request)["files"].clone();
    assert_eq!(
        files,
        json!({"repositories": ["gitlab:g/sub/p", "github:someone/app", "github:acme/app"],
               "paths": ["charts/api/values.yaml", "README.md"]}),
        "T9's order, paths from the top"
    );
}

/// `--file` names files of a repository; where there is none to name (no checkout, or no remote DocBrain can name),
/// the command says why and sends nothing, never the question with the files dropped in silence.
#[test]
fn file_without_a_repository_to_name_is_refused_and_nothing_is_sent() {
    let bare = Repo::new();
    let (url, rx) = fake("200 OK", BODY.to_owned());
    let out = sources(&bare, bare.dir(), &url, &["retry budget", "--file", "a.rs"]);
    assert_ne!(out.code, 0, "{out:?}");
    assert!(out.stderr.contains("--file"), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "a request was sent");

    let r = checkout();
    for (path, says) in [("", "empty path"), ("/etc/hosts", "outside the repository"), ("../../x.rs", "outside the repository")] {
        let out = sources(&r, r.dir(), &url, &["retry budget", "--file", path]);
        assert_ne!(out.code, 0, "{path:?}: {out:?}");
        assert!(out.stderr.contains(says), "{path:?}: {out:?}");
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "{path:?}: a request was sent");
    }

    let outside = tempfile::tempdir().unwrap();
    let out = sources(&bare, outside.path(), &url, &["retry budget", "--file", "a.rs"]);
    assert_ne!(out.code, 0, "{out:?}");
    assert!(out.stderr.contains("--file"), "{out:?}");
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "a request was sent");
}

/// H3: a dead search (503), a refusal (400) and a missing route (an older server) each end the command with the
/// status and the server's words; stdout stays empty, in both forms, so no script reads an empty list.
#[test]
fn a_server_error_is_an_error_never_an_empty_list() {
    let r = Repo::new();
    for (status, body) in [
        ("503 Service Unavailable", "Search is temporarily unavailable, so nothing was searched. Please try again in a moment."),
        ("400 Bad Request", "top_k must be at least 1"),
    ] {
        for json in [true, false] {
            let (url, _rx) = fake(status, body.to_owned());
            let args: &[&str] = if json { &["retry budget", "--json"] } else { &["retry budget"] };
            let out = sources(&r, r.dir(), &url, args);
            assert_ne!(out.code, 0, "{status} json={json}: {out:?}");
            assert!(out.stdout.is_empty(), "{status} json={json}: {out:?}");
            assert!(out.stderr.contains(&status[..3]) && out.stderr.contains(body), "{status} json={json}: {out:?}");
        }
    }
    let r = Repo::new();
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let out = sources(&r, r.dir(), &url, &["retry budget", "--json"]);
    assert_ne!(out.code, 0, "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
}

/// No key: the command says how to sign in and sends nothing.
#[test]
fn without_a_key_it_says_how_to_sign_in() {
    let r = Repo::new();
    let (url, rx) = fake("200 OK", BODY.to_owned());
    let out = r.run_with(r.dir(), &[("DOCBRAIN_SERVER_URL", url.as_str())], None, &["sources", "retry budget"]);
    assert_ne!(out.code, 0, "{out:?}");
    assert!(out.stderr.contains("docbrain login"), "{out:?}");
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "a request was sent without a key");
}

/// M10, the text form: one block per source, the degraded and not-checked lines after them.
#[test]
fn the_text_form_shows_one_block_per_source_then_what_was_degraded_and_not_checked() {
    let r = Repo::new();
    let (url, _rx) = fake("200 OK", BODY.to_owned());
    let out = ok(sources(&r, r.dir(), &url, &["how does the payment worker retry"]));
    assert_eq!(out.stdout, TEXT);
}

/// A version 1 reply with `sources`, `found`, `refused`, `stopped_at`, `more`, `decisions` and `degraded` set as given.
fn reply(found: &str, sources: Value, more: u64, refused: Value, stopped_at: Value, decisions: Value) -> String {
    json!({"format": "docbrain-sources", "version": 1, "question": "q", "refused": refused, "found": found,
           "live_state": {"decided": true, "about_live_state": false, "note": null}, "sources": sources,
           "cutoff": {"top_k": 5, "below_floor": 3, "beyond_top_k": 0}, "left_out": {"deleted": 0}, "more": more,
           "stale_claims": [], "decisions": decisions, "access": null, "degraded": [], "not_checked": [],
           "stopped_at": stopped_at})
    .to_string()
}

fn text_of(body: String) -> String {
    let r = Repo::new();
    let (url, _rx) = fake("200 OK", body);
    ok(sources(&r, r.dir(), &url, &["q"])).stdout
}

/// The text form never reads as an empty list: nothing found says so, with how many were below the floor; a refused
/// question names the gate; a cut turn names where it stopped; passages left for the size are counted.
#[test]
fn the_text_form_says_why_there_is_nothing_and_what_was_left_out() {
    let none = text_of(reply("none", json!([]), 0, Value::Null, Value::Null, json!({"not_checked": "no_files_named"})));
    assert_eq!(none, "No source found above the floor (3 below it).\n");

    let refused = text_of(reply("not_searched", json!([]), 0, json!({"gate": "instruction", "rule": "r"}), Value::Null, json!({"not_checked": "refused"})));
    assert_eq!(refused, "Not searched: the question was refused (instruction).\n");

    let stopped = text_of(reply("not_searched", json!([]), 0, Value::Null, json!("understanding the question"), json!({"not_checked": "no_files_named"})));
    assert_eq!(stopped, "Not searched: the turn stopped at understanding the question.\n");

    let one = json!([{"rank": 1, "id": "ENG-1", "document_id": "ENG-1", "kind": "document", "title": "T", "link": "https://wiki.example.invalid/ENG-1",
        "space": "ENG", "source_type": "confluence", "heading": null, "position": 0, "content": "a line", "edited": "2026-11-02", "copy": "current",
        "check": {"state": "not_checked", "why": "stopped_at_turn_limit", "label": "Not checked: stopped at the turn limit"}, "stale_claims": []}]);
    let cut = text_of(reply("some", one.clone(), 4, Value::Null, json!("reading each source's facts"), json!({"not_checked": "read_failed"})));
    assert_eq!(
        cut,
        "1. T\n   https://wiki.example.invalid/ENG-1\n   edited 2026-11-02 · Not checked: stopped at the turn limit\n   a line\n\n\
         4 more passages left out to keep the reply within its size.\n\
         The turn stopped at reading each source's facts: what it had is shown.\n\
         Decisions tied to the files: not checked (read_failed).\n"
    );
}

/// The decisions tied to the files named, when `--file` was given: one line each, and the ones not listed counted.
#[test]
fn the_text_form_lists_the_decisions_tied_to_the_files() {
    let decision = json!({"id": "0b9c3f5e-6a1d-4d8e-9f2a-3c4b5d6e7f80", "capture_type": "decision", "summary": "Keep the retry budget at three",
        "words": "w", "author": "Ana", "date": "2026-11-02T00:00:00Z", "link": "https://docbrain.example.invalid/captures/1", "source_link": null,
        "control": "tracked", "status": "code still there", "checked_at": null, "group": "still_there", "flagged": false, "warnings": []});
    let decisions = json!({"repository": "github:acme/app", "paths": ["src/retry.rs"], "compare_version": 1, "count": 3,
        "items": [decision], "more": 2, "limited_hidden": false, "limited_line": null});
    let text = text_of(reply("none", json!([]), 0, Value::Null, Value::Null, decisions));
    assert_eq!(
        text,
        "No source found above the floor (3 below it).\n\n\
         Decisions tied to the files in github:acme/app (3):\n\
         - decision: Keep the retry budget at three (code still there) https://docbrain.example.invalid/captures/1\n\
         - and 2 more\n"
    );
}

/// One source with this check, in the text form: the line that holds its date and its check.
fn check_line(check: Value) -> String {
    let one = json!([{"rank": 1, "id": "ENG-1", "document_id": "ENG-1", "kind": "document", "title": "T", "link": "L",
        "space": "ENG", "source_type": "confluence", "heading": null, "position": 0, "content": "a line", "edited": "undated", "copy": "current",
        "check": check, "stale_claims": []}]);
    let text = text_of(reply("some", one, 0, Value::Null, Value::Null, json!({"not_checked": "no_files_named"})));
    text.lines().nth(2).and_then(|l| l.strip_prefix("   undated · ")).unwrap_or_else(|| panic!("{text}")).to_owned()
}

/// What was checked is said in the server's own words, so the CLI and an agent reading the reply see the same.
/// Mutant: the CLI's own words for a check that is not made.
#[test]
fn the_text_form_says_a_pages_check_in_the_servers_words() {
    for check in [
        json!({"state": "not_checked", "why": "none_on_record", "label": "Not checked: no claim on record"}),
        json!({"state": "not_checked", "why": "none_settled", "label": "5 claims on record, none settled by a check", "claims": {"checked": 0, "total": 5}}),
        json!({"state": "not_checked", "why": "claims_may_be_older", "label": "Not checked: the page's claims may come from an earlier version of it"}),
        json!({"state": "no_break_found", "label": "No break found: 3 of 11 claims checked against the code, the other 8 not settled", "claims": {"checked": 3, "total": 11}}),
        json!({"state": "broken", "label": "Broken"}),
    ] {
        assert_eq!(check_line(check.clone()), check["label"].as_str().expect("a label"));
    }
}

/// Version 1 may gain words. A state this CLI does not know reads as not checked, with the server's words beside
/// it, never as a finding of its own; every state the published schema names is one it knows. A `found` it does not know
/// is never "no source found". Mutants: an unknown state's label shown as a check; an unknown `found` read as none.
#[test]
fn a_word_from_a_newer_server_reads_as_not_checked() {
    let schema = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/schemas/sources.v1.json")).expect("the published schema");
    let schema: Value = serde_json::from_str(&schema).expect("JSON");
    let states = schema["$defs"]["source"]["properties"]["check"]["properties"]["state"]["examples"].as_array().expect("the states version 1 names").clone();
    assert!(states.len() > 5, "{states:?}");
    for state in states.iter().filter(|s| **s != "not_checked") {
        assert_eq!(check_line(json!({"state": state, "label": "The server's words"})), "The server's words", "{state}");
    }
    assert_eq!(
        check_line(json!({"state": "zz_a_later_word", "label": "Checked by a later rule"})),
        "not checked: this CLI does not know zz_a_later_word (Checked by a later rule)"
    );
    assert_eq!(check_line(json!({"state": "zz_a_later_word"})), "not checked: this CLI does not know zz_a_later_word");
    assert_eq!(check_line(json!({"state": "not_checked", "why": "zz_a_later_word"})), "not checked: zz_a_later_word");

    let unknown = text_of(reply("zz_a_later_word", json!([]), 0, Value::Null, Value::Null, json!({"not_checked": "no_files_named"})));
    assert_eq!(unknown, "No source is shown, and this CLI does not know why (zz_a_later_word).\n");
}

/// A note the code contradicts says so on its own line, with the claims it names, even when its check reads
/// "Not found". A claim of two code lines stays on that line. An entry with no `contradicted` prints what it did.
/// Mutants: the line left out (`CliContradictionUnsaid`); its claims left out (`CliClaimsUnsaid`).
#[test]
fn the_text_form_says_the_code_contradicts_a_note() {
    let note = |contradicted: Option<Value>| {
        let mut one = json!([{"rank": 1, "id": "fragment:1", "document_id": "fragment:1", "kind": "capture", "title": "T", "link": "L",
            "space": "ENG", "source_type": "fragment", "heading": null, "position": 0, "content": "a line", "edited": "undated",
            "copy": {"not_checked": "none_on_record"},
            "check": {"state": "not_found_where_you_can_read", "label": "Not found in any repository you can read"}, "stale_claims": []}]);
        if let Some(c) = contradicted {
            one[0]["contradicted"] = c;
        }
        text_of(reply("some", one, 0, Value::Null, Value::Null, json!({"not_checked": "no_files_named"})))
    };
    assert_eq!(note(None), "1. T\n   L\n   undated · Not found in any repository you can read\n   a line\n");
    assert_eq!(
        note(Some(json!({"state": "does_not_match", "label": "Does not match the connected repository",
                         "expressions": ["svc/retry.rs#max=3", "github:acme/app:a.rs#let a = 1;\ngithub:acme/app:a.rs#let b = 2;"]}))),
        "1. T\n   L\n   undated · Not found in any repository you can read\n   \
         Contradicted by the code: Does not match the connected repository (svc/retry.rs#max=3, github:acme/app:a.rs#let a = 1; github:acme/app:a.rs#let b = 2;)\n   a line\n"
    );
    assert_eq!(
        note(Some(json!({"state": "code_changed", "label": "Code it rests on changed", "expressions": []}))),
        "1. T\n   L\n   undated · Not found in any repository you can read\n   Contradicted by the code: Code it rests on changed\n   a line\n"
    );
}

/// #1175 N24 (review 2c M3): a decision a newer one overtook says so under its own line, one line per overtaker, worded
/// as the server's `Decision::block` words it; a decision nothing overtook has no such line. Mutant `CliOvertakenDropped`.
#[test]
fn the_text_form_says_which_newer_decision_overtook_one() {
    let decision = |n: u8, by: Value| json!({"id": format!("0b9c3f5e-6a1d-4d8e-9f2a-3c4b5d6e7f8{n}"), "capture_type": "decision", "summary": format!("Decision {n}"),
        "words": "w", "author": "Ana", "date": "2026-11-02T00:00:00Z", "link": format!("https://docbrain.example.invalid/captures/{n}"), "source_link": null,
        "control": "tracked", "status": "code still there", "checked_at": null, "group": "still_there", "flagged": by != json!([]), "warnings": [], "overtaken_by": by});
    let overtaker = |n: u8, kind: &str, date: &str| json!({"id": format!("1b9c3f5e-6a1d-4d8e-9f2a-3c4b5d6e7f8{n}"), "capture_type": kind, "date": date,
        "link": format!("https://docbrain.example.invalid/captures/1{n}")});
    let decisions = json!({"repository": "github:acme/app", "paths": ["src/retry.rs"], "compare_version": 1, "count": 2,
        "items": [
            decision(1, json!([overtaker(3, "decision", "2026-12-05T09:30:00Z"), overtaker(4, "caveat", "2026-12-06T23:59:59.123456Z")])),
            decision(2, json!([])),
        ], "more": 0, "limited_hidden": false, "limited_line": null});
    let text = text_of(reply("none", json!([]), 0, Value::Null, Value::Null, decisions));
    assert_eq!(
        text,
        "No source found above the floor (3 below it).\n\n\
         Decisions tied to the files in github:acme/app (2):\n\
         - decision: Decision 1 (code still there) https://docbrain.example.invalid/captures/1\n\
         \x20 Overtaken by decision 1b9c3f5e-6a1d-4d8e-9f2a-3c4b5d6e7f83, 2026-12-05: https://docbrain.example.invalid/captures/13\n\
         \x20 Overtaken by caveat 1b9c3f5e-6a1d-4d8e-9f2a-3c4b5d6e7f84, 2026-12-06: https://docbrain.example.invalid/captures/14\n\
         - decision: Decision 2 (code still there) https://docbrain.example.invalid/captures/2\n"
    );
}

/// A source's broken claims are told in its block, in the server's words: the unnamed one of a note whose check reads
/// "Not found" and that has no `contradicted` is told nowhere else. Each on one line, in its own source's block, for a page
/// too; an index the reply holds no words for is still said. Mutants: the notes left out (`CliStaleClaimsUnsaid`); every
/// block given every claim (`CliStaleClaimsOfAll`).
#[test]
fn the_text_form_says_which_claims_of_a_source_no_longer_hold() {
    const UNNAMED: &str = "⚠ Out of date: this answer draws on a note with a claim that no longer holds. \
        Not found in any repository you can read. Check it before relying on this.";
    let one = |rank: u64, kind: &str, label: &str, stale: Value| {
        json!({"rank": rank, "id": format!("{kind}:{rank}"), "document_id": format!("{kind}:{rank}"), "kind": kind, "title": "T", "link": "L",
               "space": "ENG", "source_type": "x", "heading": null, "position": 0, "content": "a line", "edited": "undated",
               "copy": "current", "check": {"state": "broken", "label": label}, "stale_claims": stale})
    };
    let sources = json!([
        one(1, "capture", "Not found in any repository you can read", json!([1])),
        one(2, "document", "Broken", json!([0, 2])),
        one(3, "document", "Not checked", json!([])),
        one(4, "document", "Broken", json!([9])),
    ]);
    let mut body: Value =
        serde_json::from_str(&reply("some", sources, 0, Value::Null, Value::Null, json!({"not_checked": "no_files_named"}))).expect("JSON");
    let claim = |note: &str| json!({"expression": "", "asserted": null, "current": null, "basis": "b", "note": note});
    body["stale_claims"] = json!([claim("the first,\n  on two lines"), claim(UNNAMED), claim("the second")]);
    assert_eq!(
        text_of(body.to_string()),
        format!(
            "1. T\n   L\n   undated · Not found in any repository you can read\n   {UNNAMED}\n   a line\n\n\
             2. T\n   L\n   undated · Broken\n   the first, on two lines\n   the second\n   a line\n\n\
             3. T\n   L\n   undated · Not checked\n   a line\n\n\
             4. T\n   L\n   undated · Broken\n   ⚠ Out of date: a claim that no longer holds (the server sent no words for it)\n   a line\n"
        )
    );
}

/// A first passage line longer than the cap is cut on a character, never inside one, and says it was cut.
#[test]
fn a_long_first_line_is_cut_on_a_character() {
    let long = "é".repeat(500);
    let one = json!([{"rank": 1, "id": "ENG-1", "document_id": "ENG-1", "kind": "document", "title": "T", "link": "L",
        "space": "ENG", "source_type": "confluence", "heading": null, "position": 0, "content": long, "edited": "undated", "copy": "current",
        "check": {"state": "broken", "label": "A claim in it is broken"}, "stale_claims": []}]);
    let text = text_of(reply("some", one, 0, Value::Null, Value::Null, json!({"not_checked": "no_files_named"})));
    let line = text.lines().nth(3).expect("the passage line");
    assert_eq!(line, format!("   {}…", "é".repeat(200)), "{text}");
    assert_eq!(text.lines().nth(2), Some("   undated · A claim in it is broken"));
}

/// A version 1 reply whose access filter fired, as the reply's `access` object: `fully_denied` with no source, or a
/// partial denial with one.
fn denied(mode: &str, fully: bool) -> String {
    let one = json!([{"rank": 1, "id": "ENG-1", "document_id": "ENG-1", "kind": "document", "title": "T", "link": "L",
        "space": "ENG", "source_type": "confluence", "heading": null, "position": 0, "content": "a line", "edited": "undated", "copy": "current",
        "check": {"state": "not_checked", "why": "none_on_record", "label": "Not checked: no claim on record"}, "stale_claims": []}]);
    let (found, sources) = if fully { ("none", json!([])) } else { ("some", one) };
    let mut v: Value = serde_json::from_str(&reply(found, sources, 0, Value::Null, Value::Null, json!({"not_checked": "no_files_named"})))
        .expect("a reply");
    v["cutoff"]["below_floor"] = json!(0);
    let count = if mode == "disclosed" { 4 } else { 0 };
    v["access"] = json!({"mode": mode, "filter_applied": true, "fully_denied": fully, "denied_count": count, "referral": REFERRAL});
    v.to_string()
}

const REFERRAL: &str = "the access desk at https://access.example.invalid/request";

/// As Ask says a denial (`apply_acl_answer_guard` and its default messages): when the
/// access filter hid every hit, a disclosed mode says so with the operator's referral instead of "No source found";
/// a partial denial adds Ask's footer line. Silent mode says nothing of it: there, that restricted content exists is
/// itself not disclosed, though the server still sends the referral.
#[test]
fn the_text_form_says_a_denial_with_its_referral_unless_silent() {
    assert_eq!(
        text_of(denied("disclosed", true)),
        format!("Filtered 4 related passages based on your permissions, so no source is shown. Contact {REFERRAL} if you believe you should have access.\n")
    );
    assert_eq!(
        text_of(denied("disclosed_no_count", true)),
        format!("No source is shown: related material may exist but is restricted by your team's permissions. Contact {REFERRAL} if you believe you should have access.\n")
    );
    let silent = text_of(denied("silent", true));
    assert_eq!(silent, "No source found above the floor.\n");
    assert!(!silent.contains(REFERRAL), "{silent}");

    let partial = text_of(denied("disclosed", false));
    assert!(partial.ends_with(&format!("\n\nFiltered 4 more passages based on your permissions. Contact {REFERRAL} for access.\n")), "{partial}");
    let partial = text_of(denied("disclosed_no_count", false));
    assert!(partial.ends_with("\n\nSome related content was filtered based on your permissions and isn't shown.\n"), "{partial}");
    let partial = text_of(denied("silent", false));
    assert_eq!(partial, "1. T\n   L\n   undated · Not checked: no claim on record\n   a line\n", "{partial}");
}

/// Slice B, the first Medium filed on #1201's slice A: the access filter hid some hits and the rest fell under the
/// floor, so the server sends `fully_denied: false` with no source. The text still says what the filter hid, after why
/// no source is shown, as Ask adds its footer whether or not a source is left (`apply_acl_answer_guard`). Silent mode
/// still says nothing of it. Mutant: the line said only beside a source (`CliPartialNeedsASource`).
#[test]
fn the_text_form_says_a_partial_denial_with_no_source_shown() {
    let none = |mode: &str| {
        let mut v: Value = serde_json::from_str(&denied(mode, false)).expect("a reply");
        v["found"] = json!("none");
        v["sources"] = json!([]);
        v["cutoff"]["below_floor"] = json!(2);
        text_of(v.to_string())
    };
    assert_eq!(
        none("disclosed"),
        format!("No source found above the floor (2 below it).\n\nFiltered 4 more passages based on your permissions. Contact {REFERRAL} for access.\n")
    );
    assert_eq!(
        none("disclosed_no_count"),
        "No source found above the floor (2 below it).\n\nSome related content was filtered based on your permissions and isn't shown.\n"
    );
    assert_eq!(none("silent"), "No source found above the floor (2 below it).\n");
}

/// Slice B, the second Medium filed on #1201's slice A: the screen removed part of the question before the search,
/// and the only place that shows is `question`, which the text form never printed. One line says so and shows the
/// question as searched, marks and all, however many marks it holds; a question with no mark, or none echoed (a
/// paused asker), adds nothing. Mutants: the line left out (`CliRemovalUnsaid`); one line per mark
/// (`CliRemovalPerMark`).
#[test]
fn the_text_form_says_once_when_part_of_the_question_was_removed() {
    let with_question = |q: Value| {
        let mut v: Value = serde_json::from_str(&reply("none", json!([]), 0, Value::Null, Value::Null, json!({"not_checked": "no_files_named"})))
            .expect("a reply");
        v["question"] = q;
        text_of(v.to_string())
    };
    let searched = "why does [removed: access_token] fail on the runner and [removed: password] on the worker";
    assert_eq!(
        with_question(json!(searched)),
        format!("No source found above the floor (3 below it).\n\nPart of your question was removed before the search, so it was searched as: {searched}\n")
    );
    assert_eq!(with_question(json!("why does the runner fail")), "No source found above the floor (3 below it).\n");
    assert_eq!(with_question(Value::Null), "No source found above the floor (3 below it).\n");
}
