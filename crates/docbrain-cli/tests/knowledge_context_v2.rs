// SPDX-License-Identifier: MIT
//! #522 slice 1b PR 2 (#1101): `docbrain context` shows the server's decisions tied to the files beside the
//! `.knowledge/` records (design OQ-2, T8, T9, N7, N20). It sends the checkout's cleaned remotes in T9's order (the
//! branch's upstream remote, `origin`, `upstream`) and the root-relative paths to `context` v2, over HTTPS with no
//! MCP (G-6), and prints the server's `text` unchanged after the records. A server without v2 answers 404: the CLI
//! asks v1 and prints N7's line, "DocBrain not checked: the server is older than this client". Whenever DocBrain did
//! not check, one line says so; the exit stays the records' exit. A checkout with no remote at all has no repository to
//! ask about, so `context` stays offline and silent (`knowledge_cli::never_opens_a_socket`); one whose remotes DocBrain
//! cannot name gets the edit hook's line and asks nothing (#1107). Real git repositories and a fake server; all values
//! are synthetic.
//!
//! Mutants: `CliTextReordered` and `CliTextCut` fail `shows_the_servers_text_unchanged_and_in_order_beside_the_records`;
//! `CliRemotesOutOfOrder` fails `sends_the_checkouts_remotes_in_t9s_order`; `CliNoV1Fallback` and
//! `CliNotCheckedLineMissing` fail `not_checked_line_per_case::server_older`; `CliAsksThroughMcp` fails
//! `works_with_no_mcp`.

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

const V1: &str = "/api/v1/fragments/context";
const V2: &str = "/api/v1/fragments/context/v2";
const OLDER: &str = "DocBrain not checked: the server is older than this client";
const KEY: &str = "db_synthetic_key";
const TOKEN: &str = "synthetic-remote-token-4b8d";
const ZONES: &str = ".knowledge/records/9b1c4e7f2a6d-roll-out-the-api-one-zone-at-a-time.md";

/// Three decisions in the server's order, which is not alphabetical, so any reordering shows.
const TEXT: &str = "3 team decisions tied to these files in gitlab:g/sub/p, 1 flagged.\n\n\
decision: Zones roll out one at a time\nWe drain one zone first.\nRecorded by Ana, 2026-11-02. Control: tracked. Status: code changed\n\
https://docbrain.example.invalid/captures/3\n\n\
decision: Api keeps two replicas\nA single replica took the API down.\nRecorded by Ana, 2026-11-01. Control: tracked. Status: code still there\n\
https://docbrain.example.invalid/captures/1\n\n\
caveat: Migrations run before the deploy\nThe deploy reads the new column.\nRecorded by Ana, 2026-10-30. Control: tracked. Status: not checked\n\
https://docbrain.example.invalid/captures/2";

fn v2_reply() -> String {
    json!({"repository": "gitlab:g/sub/p", "compare_version": 1, "count": 3, "decisions": [], "more": 0,
           "text": TEXT, "checked_paths": ["charts/api/values.yaml"]})
    .to_string()
}

fn v1_reply() -> String {
    json!({"blocks": [{"kind": "note", "text": "a v1 note on charts/api/values.yaml"}, {"kind": "note", "text": "a second v1 note"}],
           "captures": [], "checked_paths": ["charts/api/values.yaml"], "fragments_found": 2})
    .to_string()
}

/// A fake DocBrain: it records every request and answers `POST <path>` with that route's status and body; any other
/// request, `/mcp` included, is a 404. The record is sent before the answer.
fn fake(routes: Vec<(&'static str, &'static str, String)>) -> (String, Receiver<String>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for stream in l.incoming() {
            let Ok(mut s) = stream else { break };
            s.set_read_timeout(Some(Duration::from_secs(5))).ok();
            let request = common::read_request(&mut s);
            let line = request.lines().next().unwrap_or_default().to_owned();
            let (status, body) = routes
                .iter()
                .find(|(path, _, _)| line == format!("POST {path} HTTP/1.1"))
                .map(|(_, status, body)| (*status, body.clone()))
                .unwrap_or(("404 Not Found", String::new()));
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

/// A record for every file, committed on `main`; a checkout whose `origin` is the person's fork (with a token in
/// its URL), whose `upstream` is the project, and whose branch tracks a third remote.
fn checkout() -> Repo {
    let r = Repo::new();
    r.write("charts/api/values.yaml", "replicaCount: 2\n");
    r.write(ZONES, "---\nknowledge: 1\nid: '9b1c4e7f2a6d'\nkind: 'procedure'\ntitle: 'Roll out the API one zone at a time'\napplies_to: ['**']\n---\nDrain one zone.\n");
    let main = r.commit("first");
    r.git(&["update-ref", "refs/remotes/origin/HEAD", &main]);
    r.git(&["remote", "add", "origin", &format!("https://x-token:{TOKEN}@github.com/Someone/App.git")]);
    r.git(&["remote", "add", "upstream", "git@github.com:Acme/App.git"]);
    r.git(&["remote", "add", "mirror", "https://gitlab.com/g/sub/p.git"]);
    r.git(&["config", "branch.main.remote", "mirror"]);
    r
}

/// `docbrain context <args>` in `cwd`, signed in to `url` by the environment.
fn context(r: &Repo, cwd: &Path, url: &str, args: &[&str]) -> Out {
    let out = r.run_with(cwd, &[("DOCBRAIN_SERVER_URL", url), ("DOCBRAIN_API_KEY", KEY)], None, &[&["context"][..], args].concat());
    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{args:?}: {out:?}");
    out
}

fn body_of(request: &str) -> Value {
    serde_json::from_str(request.split("\r\n\r\n").nth(1).expect("a body").trim()).expect("a JSON body")
}

fn requests(rx: &Receiver<String>) -> Vec<String> {
    rx.try_iter().collect()
}

/// N20, N21, OQ-2: the records first, as before, then the server's text byte for byte, in the server's order; in
/// every output form.
#[test]
fn shows_the_servers_text_unchanged_and_in_order_beside_the_records() {
    let r = checkout();
    let (url, rx) = fake(vec![(V2, "200 OK", v2_reply()), (V1, "200 OK", v1_reply())]);
    let out = context(&r, r.dir(), &url, &["charts/api/values.yaml"]);
    let record = out.stdout.find("procedure: Roll out the API one zone at a time").expect("the record is shown");
    let server = out.stdout.find(TEXT).expect("the server's text, unchanged and in order");
    assert!(record < server, "the records come first: {}", out.stdout);
    assert!(out.stdout.ends_with(&format!("\n\n{TEXT}\n")), "the server's text closes the output: {}", out.stdout);

    let brief = context(&r, r.dir(), &url, &["--brief", "charts/api/values.yaml"]);
    assert!(brief.stdout.ends_with(&format!("\n\n{TEXT}\n")), "{}", brief.stdout);

    let v: Value = serde_json::from_str(&context(&r, r.dir(), &url, &["--json", "charts/api/values.yaml"]).stdout).expect("JSON");
    assert_eq!(v["server"]["text"], json!(TEXT), "v2's reply as sent: {v}");
    assert_eq!(v["server"]["repository"], json!("gitlab:g/sub/p"));
    assert_eq!(v["records"].as_array().map(Vec::len), Some(1), "the records stay: {v}");

    let asked: Vec<String> = requests(&rx).iter().map(|q| q.lines().next().unwrap_or_default().to_owned()).collect();
    assert_eq!(asked, vec![format!("POST {V2} HTTP/1.1"); 3], "one v2 call a run, never v1");
}

/// T9: the checkout's cleaned remotes, in T9's order, and the paths from the work tree's top; the key as a bearer;
/// a remote's credentials reach no request.
#[test]
fn sends_the_checkouts_remotes_in_t9s_order() {
    let r = checkout();
    let (url, rx) = fake(vec![(V2, "200 OK", v2_reply())]);
    context(&r, &r.dir().join("charts"), &url, &["api/values.yaml"]);
    let all = requests(&rx);
    assert!(all.iter().all(|q| !q.contains(TOKEN)), "a remote's credentials reached the server");
    let ask = all.iter().find(|q| q.starts_with(&format!("POST {V2} "))).expect("v2 was asked");
    let body = body_of(ask);
    assert_eq!(body["repositories"], json!(["gitlab:g/sub/p", "github:someone/app", "github:acme/app"]), "T9's order");
    assert_eq!(body["file_paths"], json!(["charts/api/values.yaml"]), "from the work tree's top");
    assert!(ask.to_ascii_lowercase().contains(&format!("authorization: bearer {KEY}")), "{ask}");
}

/// G-6: the CLI asks over HTTPS alone. No MCP connector is on the PATH and the server has no MCP door; the decisions
/// are still shown, and nothing but v2 was asked.
#[test]
fn works_with_no_mcp() {
    let r = checkout();
    let (url, rx) = fake(vec![(V2, "200 OK", v2_reply())]);
    let bin = tempfile::tempdir().unwrap();
    let git = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|d| d.join("git"))
        .find(|g| g.is_file())
        .expect("git on the PATH");
    std::os::unix::fs::symlink(git, bin.path().join("git")).unwrap();
    let path = bin.path().to_str().unwrap();
    let out = r.run_with(
        r.dir(),
        &[("DOCBRAIN_SERVER_URL", url.as_str()), ("DOCBRAIN_API_KEY", KEY), ("PATH", path)],
        None,
        &["context", "charts/api/values.yaml"],
    );
    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
    assert!(out.stdout.contains(TEXT), "the decisions, with no MCP: {}", out.stdout);
    let asked: Vec<String> = requests(&rx).iter().map(|q| q.lines().next().unwrap_or_default().to_owned()).collect();
    assert_eq!(asked, [format!("POST {V2} HTTP/1.1")], "only v2, never an MCP door");
}

mod not_checked_line_per_case {
    use super::*;

    /// N7, the server-older case: v2 answers 404, so the CLI asks v1 and prints N7's line, then v1's blocks in v1's
    /// order. The exit is the records' exit.
    #[test]
    fn server_older() {
        let r = checkout();
        let (url, rx) = fake(vec![(V1, "200 OK", v1_reply())]);
        let out = context(&r, r.dir(), &url, &["charts/api/values.yaml"]);
        let want = format!("\n\n{OLDER}\n\na v1 note on charts/api/values.yaml\n\na second v1 note\n");
        assert!(out.stdout.ends_with(&want), "N7's line, then v1's blocks: {}", out.stdout);
        assert!(out.stdout.contains("procedure: Roll out the API one zone at a time"), "the records stay: {}", out.stdout);
        let all = requests(&rx);
        let asked: Vec<&str> = all.iter().map(|q| q.lines().next().unwrap_or_default()).collect();
        assert_eq!(asked, [format!("POST {V2} HTTP/1.1"), format!("POST {V1} HTTP/1.1")], "v2, then v1");
        assert_eq!(body_of(&all[1]), json!({"file_paths": ["charts/api/values.yaml"]}));

        let v: Value = serde_json::from_str(&context(&r, r.dir(), &url, &["--json", "charts/api/values.yaml"]).stdout).expect("JSON");
        assert_eq!(v["server"]["not_checked"], json!(OLDER), "{v}");
        assert_eq!(v["server"]["v1"]["fragments_found"], json!(2), "v1's reply as sent: {v}");
    }

    /// No key to ask with: one line says so, and nothing is sent.
    #[test]
    fn not_signed_in() {
        let r = checkout();
        let (url, rx) = fake(vec![(V2, "200 OK", v2_reply())]);
        let out = r.run_with(r.dir(), &[("DOCBRAIN_SERVER_URL", url.as_str())], None, &["context", "charts/api/values.yaml"]);
        assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
        assert!(out.stdout.ends_with("\n\nDocBrain not checked: not signed in (run docbrain login)\n"), "{}", out.stdout);
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "a request was sent without a key");
    }

    /// The server cannot be reached: one line says so; never a failure.
    #[test]
    fn server_unreachable() {
        let r = checkout();
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", closed.local_addr().unwrap());
        drop(closed);
        let out = context(&r, r.dir(), &url, &["charts/api/values.yaml"]);
        assert!(out.stdout.ends_with("\n\nDocBrain not checked: the server cannot be reached\n"), "{}", out.stdout);
    }

    /// #1107: a checkout whose remotes DocBrain cannot name (another name than origin, upstream or the branch's, or a
    /// host other than github.com and gitlab.com) gets the edit hook's line, in every output form, and nothing is
    /// sent. A checkout with no remote at all stays silent (`knowledge_cli::never_opens_a_socket`).
    #[test]
    fn no_remote_docbrain_can_name() {
        const LINE: &str =
            "DocBrain not checked: this checkout has no origin, upstream or branch remote on github.com or gitlab.com";
        for (name, at) in [("mirror", "git@github.com:acme/app.git"), ("origin", "git@git.example.internal:team/app.git")] {
            let r = Repo::new();
            r.write("charts/api/values.yaml", "replicaCount: 2\n");
            r.commit("first");
            r.git(&["remote", "add", name, at]);
            let (url, rx) = fake(vec![(V2, "200 OK", v2_reply())]);
            let out = context(&r, r.dir(), &url, &["charts/api/values.yaml"]);
            assert_eq!(out.stdout, format!("No records apply.\n\n{LINE}\n"), "{name} {at}");
            let brief = context(&r, r.dir(), &url, &["--brief", "charts/api/values.yaml"]);
            assert_eq!(brief.stdout, format!("{LINE}\n"), "{name} {at}");
            let as_json = context(&r, r.dir(), &url, &["--json", "charts/api/values.yaml"]);
            let v: Value = serde_json::from_str(&as_json.stdout).expect("JSON");
            assert_eq!(v["server"], json!({"not_checked": LINE, "v1": null}), "{name} {at}: {v}");
            assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "{name} {at}: a request was sent");
        }
    }

    /// Any other refusal: the status, on one line.
    #[test]
    fn server_refused() {
        let r = checkout();
        let (url, _rx) = fake(vec![(V2, "401 Unauthorized", r#"{"error":"bad key"}"#.to_owned())]);
        let out = context(&r, r.dir(), &url, &["charts/api/values.yaml"]);
        assert!(out.stdout.ends_with("\n\nDocBrain not checked: the server answered 401 Unauthorized\n"), "{}", out.stdout);
    }
}
