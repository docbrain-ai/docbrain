// SPDX-License-Identifier: MIT
//! #522 slice 1b PR 2 (#1101): `docbrain_context` asks `context` v2 for the checkout's repository (design T8, T9,
//! N7, N20, N21; R522-6, R522-24: no new tool). It sends the checkout's cleaned remotes in T9's order (the branch's
//! upstream remote, `origin`, `upstream`) with the paths, and shows the server's `text` unchanged: the server ordered
//! and capped it (N20), so the connector never reorders or cuts it. A server without v2 answers 404: the connector asks
//! v1 and shows N7's line, "DocBrain not checked: the server is older than this client". A connector with no checkout
//! (the server's in-process door) asks v2 for the repositories the agent names (review M1), and v1 as before when it
//! names none. All values are synthetic.
//!
//! Mutants: `TextReordered` and `TextCut` fail `renders_the_servers_text_unchanged_and_in_order`; `RemotesOutOfOrder`
//! fails `sends_the_checkouts_remotes_in_t9s_order` and `the_connector_started_in_a_checkout_asks_v2_with_its_remotes`;
//! `NoV1Fallback` and `NotCheckedLineMissing` fail `not_checked_line_per_case::server_older`.

mod common;

use common::listener;
use docbrain_mcp::backend::{ApiRequest, ApiResponse, Backend, Method};
use docbrain_mcp::{JsonRpcRequest, McpServer};
use serde_json::{Value, json};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

const V1: &str = "/api/v1/fragments/context";
const V2: &str = "/api/v1/fragments/context/v2";
const OLDER: &str = "DocBrain not checked: the server is older than this client";

/// The remotes in T9's order: the branch's upstream remote, `origin`, `upstream`. Sorted or reversed, they differ.
fn t9() -> Vec<String> {
    ["gitlab:g/sub/p", "github:someone/app", "github:acme/app"].map(String::from).to_vec()
}

/// Three decisions in the server's order, which is not alphabetical, so any reordering shows.
const TEXT: &str = "3 team decisions tied to these files in gitlab:g/sub/p, 1 flagged.\n\n\
decision: Zones roll out one at a time\nWe drain one zone first.\nRecorded by Ana, 2026-11-02. Control: tracked. Status: code changed\n\
https://docbrain.example.invalid/captures/3\n\n\
decision: Api keeps two replicas\nA single replica took the API down.\nRecorded by Ana, 2026-11-01. Control: tracked. Status: code still there\n\
https://docbrain.example.invalid/captures/1\n\n\
caveat: Migrations run before the deploy\nThe deploy reads the new column.\nRecorded by Ana, 2026-10-30. Control: tracked. Status: not checked\n\
https://docbrain.example.invalid/captures/2";

fn v2_reply(text: &str) -> Value {
    json!({"repository": "gitlab:g/sub/p", "compare_version": 1, "count": 3, "decisions": [], "more": 0,
           "text": text, "checked_paths": ["src/a.rs"]})
}

fn v1_reply() -> Value {
    json!({"blocks": [{"kind": "note", "text": "a v1 note on src/a.rs"}], "captures": [], "checked_paths": ["src/a.rs"],
           "fragments_found": 1})
}

type Responder = dyn Fn(&ApiRequest) -> Result<ApiResponse, String> + Send + Sync;

/// A backend that records every request and answers by path.
#[derive(Clone)]
struct Recording {
    sent: Arc<Mutex<Vec<ApiRequest>>>,
    respond: Arc<Responder>,
}

impl Recording {
    fn by_path(v2: (u16, String), v1: Value) -> Self {
        let respond = move |r: &ApiRequest| {
            Ok(match r.path.as_str() {
                V2 => ApiResponse { status: v2.0, body: v2.1.clone() },
                V1 => ApiResponse { status: 200, body: v1.to_string() },
                _ => ApiResponse { status: 404, body: String::new() },
            })
        };
        Self { sent: Arc::default(), respond: Arc::new(respond) }
    }
    fn sent(&self) -> Vec<ApiRequest> {
        self.sent.lock().expect("recording lock").clone()
    }
}

impl Backend for Recording {
    async fn send(&self, request: ApiRequest) -> Result<ApiResponse, String> {
        let answer = (self.respond)(&request);
        self.sent.lock().expect("recording lock").push(request);
        answer
    }
}

async fn context(server: &McpServer<Recording>, paths: Value) -> Value {
    let request: JsonRpcRequest = serde_json::from_value(json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": "docbrain_context", "arguments": { "file_paths": paths } }
    }))
    .expect("request");
    let response = server.handle_request(request).await;
    assert!(response.error.is_none(), "a protocol error: {:?}", response.error);
    response.result.expect("a result")
}

async fn context_with(server: &McpServer<Recording>, arguments: Value) -> Value {
    let request: JsonRpcRequest = serde_json::from_value(json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": "docbrain_context", "arguments": arguments }
    }))
    .expect("request");
    let response = server.handle_request(request).await;
    assert!(response.error.is_none(), "a protocol error: {:?}", response.error);
    response.result.expect("a result")
}

fn text(result: &Value) -> &str {
    result["content"][0]["text"].as_str().unwrap_or_default()
}

/// N20, N21: what the agent reads is the server's text, byte for byte, in the server's order; v1 is not asked.
#[tokio::test]
async fn renders_the_servers_text_unchanged_and_in_order() {
    let backend = Recording::by_path((200, v2_reply(TEXT).to_string()), json!({"blocks": [{"kind": "note", "text": "v1 must not be asked"}]}));
    let server = McpServer::with_backend(backend.clone()).with_checkout(t9());
    let result = context(&server, json!(["src/a.rs"])).await;
    assert_ne!(result["isError"], json!(true), "{result}");
    assert_eq!(text(&result), TEXT, "the server's text, unchanged and in order");
    let sent: Vec<String> = backend.sent().iter().map(|r| r.path.as_str().to_string()).collect();
    assert_eq!(sent, [V2], "one v2 call, no v1");
}

/// T9: the checkout's cleaned remotes go in T9's order, with the paths as given, to v2 by POST.
#[tokio::test]
async fn sends_the_checkouts_remotes_in_t9s_order() {
    let backend = Recording::by_path((200, v2_reply(TEXT).to_string()), v1_reply());
    let server = McpServer::with_backend(backend.clone()).with_checkout(t9());
    context(&server, json!(["src/a.rs", "docs/b.md"])).await;
    let sent = backend.sent();
    assert_eq!((sent[0].method.clone(), sent[0].path.as_str()), (Method::POST, V2));
    let body = sent[0].body.as_ref().expect("a body");
    assert_eq!(body["repositories"], json!(t9()), "T9's order: the branch's upstream remote, origin, upstream");
    assert_eq!(body["file_paths"], json!(["src/a.rs", "docs/b.md"]));
}

/// Review M1 (R522-96 names MCP among v2's surfaces): the server's in-process door has no checkout, so the agent names
/// its repositories; the door asks v2 for them and shows v2's text, where an overtaken decision is flagged and the newer
/// one named. In a checkout, the checkout's remotes are sent, not the agent's. Mutant `DoorIgnoresSentRepositories`.
#[tokio::test]
async fn a_connector_with_no_checkout_asks_v2_for_the_repositories_it_is_sent() {
    let backend = Recording::by_path((200, v2_reply(TEXT).to_string()), json!({"blocks": [{"kind": "note", "text": "v1 must not be asked"}]}));
    let server = McpServer::with_backend(backend.clone());
    let named = json!(["github:acme/app"]);
    let result = context_with(&server, json!({"file_paths": ["src/a.rs"], "repositories": named})).await;
    assert_eq!(text(&result), TEXT, "v2's text, unchanged: {result}");
    let sent = backend.sent();
    let paths: Vec<&str> = sent.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(paths, [V2], "one v2 call, no v1");
    assert_eq!(sent[0].body.as_ref().expect("a body")["repositories"], named);

    let backend = Recording::by_path((200, v2_reply(TEXT).to_string()), v1_reply());
    let server = McpServer::with_backend(backend.clone()).with_checkout(t9());
    context_with(&server, json!({"file_paths": ["src/a.rs"], "repositories": named})).await;
    assert_eq!(backend.sent()[0].body.as_ref().expect("a body")["repositories"], json!(t9()), "the checkout's own remotes");
}

/// The server's in-process door, when the agent names no repository: there is none to ask v2 for, so v1 as before
/// (R522-86), and no line.
#[tokio::test]
async fn a_connector_with_no_checkout_asks_v1_as_before() {
    let backend = Recording::by_path((200, v2_reply(TEXT).to_string()), v1_reply());
    let server = McpServer::with_backend(backend.clone());
    let result = context(&server, json!(["src/a.rs"])).await;
    let sent: Vec<String> = backend.sent().iter().map(|r| r.path.as_str().to_string()).collect();
    assert_eq!(sent, [V1]);
    assert!(text(&result).starts_with("a v1 note on src/a.rs"), "{result}");
    assert!(!text(&result).contains("not checked"), "{result}");
}

mod not_checked_line_per_case {
    use super::*;

    /// N7, the server-older case: v2 answers 404, so the connector asks v1 and shows N7's line first, then v1's
    /// blocks in v1's order. Never an error.
    #[tokio::test]
    async fn server_older() {
        let backend = Recording::by_path((404, String::new()), v1_reply());
        let server = McpServer::with_backend(backend.clone()).with_checkout(t9());
        let result = context(&server, json!(["src/a.rs"])).await;
        assert_ne!(result["isError"], json!(true), "never an error: {result}");
        let shown = text(&result);
        assert_eq!(shown.lines().next(), Some(OLDER), "N7's line comes first: {shown}");
        assert!(shown.contains("a v1 note on src/a.rs"), "v1's blocks follow: {shown}");
        let sent = backend.sent();
        let paths: Vec<&str> = sent.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(paths, [V2, V1], "v2, then v1");
        assert_eq!(sent[1].body.as_ref().expect("a body"), &json!({"file_paths": ["src/a.rs"]}), "v1's request, as before");
    }
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git").arg("-C").arg(dir).args(args).stdin(Stdio::null()).output().expect("git");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

const TOKEN: &str = "synthetic-remote-token-9c2e";

/// The binary an editor starts reads its checkout and asks v2 with the remotes in T9's order; a remote's
/// credentials reach no request.
#[test]
fn the_connector_started_in_a_checkout_asks_v2_with_its_remotes() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["remote", "add", "origin", &format!("https://x-token:{TOKEN}@github.com/Someone/App.git")]);
    git(dir, &["remote", "add", "upstream", "git@github.com:Acme/App.git"]);
    git(dir, &["remote", "add", "mirror", "https://gitlab.com/g/sub/p.git"]);
    git(dir, &["config", "branch.main.remote", "mirror"]);
    let (url, rx) = listener("200 OK", r#"{"name":"synthetic","role":"viewer","text":"0 team decisions tied to these files in gitlab:g/sub/p, 0 flagged."}"#);

    let mut child = Command::new(env!("CARGO_BIN_EXE_docbrain-mcp"))
        .current_dir(dir)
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
        "params": {"name": "docbrain_context", "arguments": {"file_paths": ["src/a.rs"]}}});
    let mut stdin = child.stdin.take().expect("stdin");
    writeln!(stdin, "{call}").expect("write the call");
    drop(stdin);
    let out = child.wait_with_output().expect("the connector exits when stdin closes");
    assert!(out.status.success(), "connector failed: {}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains("0 team decisions tied to these files in gitlab:g/sub/p"));

    let requests: Vec<String> = rx.try_iter().collect();
    assert!(requests.iter().all(|r| !r.contains(TOKEN)), "a remote's credentials reached the server");
    let ask = requests.iter().find(|r| r.starts_with(&format!("POST {V2} "))).expect("v2 was asked");
    let body: Value = serde_json::from_str(ask.split("\r\n\r\n").nth(1).expect("a body").trim()).expect("JSON body");
    assert_eq!(body["repositories"], json!(t9()));
    assert_eq!(body["file_paths"], json!(["src/a.rs"]));
}
