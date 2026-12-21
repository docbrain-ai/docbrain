// SPDX-License-Identifier: MIT
//! The tools reach DocBrain only through a `Backend` (#601): the stdio binary's network backend
//! and the server's in-process one run the same tool code, so both doors send the same requests.
//! These tests drive `McpServer` with a recording backend and pin what each tool sends.

use docbrain_mcp::backend::{ApiRequest, ApiResponse, Backend, Method};
use docbrain_mcp::{JsonRpcRequest, McpServer};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

type Responder = dyn Fn(&ApiRequest) -> Result<ApiResponse, String> + Send + Sync;

#[derive(Clone)]
struct Recording {
    sent: Arc<Mutex<Vec<ApiRequest>>>,
    respond: Arc<Responder>,
}

impl Recording {
    fn answering(respond: impl Fn(&ApiRequest) -> Result<ApiResponse, String> + Send + Sync + 'static) -> Self {
        Self { sent: Arc::default(), respond: Arc::new(respond) }
    }
    fn ok(body: Value) -> Self {
        let body = body.to_string();
        Self::answering(move |_| Ok(ApiResponse { status: 200, body: body.clone() }))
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

async fn call(server: &McpServer<Recording>, tool: &str, arguments: Value) -> (Option<Value>, Option<i32>) {
    let request: JsonRpcRequest = serde_json::from_value(json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": tool, "arguments": arguments }
    }))
    .expect("request");
    let response = server.handle_request(request).await;
    (response.result, response.error.map(|e| e.code))
}

fn text(result: &Value) -> String {
    result["content"][0]["text"].as_str().unwrap_or_default().to_string()
}

const ID: &str = "0b9c3f5e-6a1d-4d8e-9f2a-3c4b5d6e7f80";

#[tokio::test]
async fn every_tool_sends_its_request_through_the_backend() {
    // One canned body that every tool can read without failing.
    let backend = Recording::ok(json!({
        "answer": "a", "sources": [], "summary": {}, "documents": [], "checked_paths": ["a.rs"], "blocks": [],
        "id": ID, "draft_id": "", "title": "t", "total_gaps": 0
    }));
    let server = McpServer::with_backend(backend.clone());
    let cases: Vec<(&str, Value, Method, &str)> = vec![
        ("docbrain_ask", json!({"question": "q"}), Method::POST, "/api/v1/ask"),
        ("docbrain_incident", json!({"description": "d"}), Method::POST, "/api/v1/incident"),
        ("docbrain_freshness", json!({"space": "ops docs"}), Method::GET, "/api/v1/freshness"),
        ("docbrain_autopilot_summary", json!({}), Method::GET, "/api/v1/autopilot/summary"),
        ("docbrain_annotate", json!({"file_path": "a.rs", "annotation": "why"}), Method::POST, "/api/v1/fragments"),
        ("docbrain_context", json!({"file_paths": ["a.rs"]}), Method::POST, "/api/v1/fragments/context"),
        ("docbrain_commit_capture", json!({"intent": "why"}), Method::POST, "/api/v1/fragments"),
        ("docbrain_feedback", json!({"episode_id": "e", "thumbs_up": true}), Method::POST, "/api/v1/feedback"),
        ("docbrain_revise", json!({"id": ID, "withdraw_reason": "gone"}), Method::POST, "/api/v1/fragments/0b9c3f5e-6a1d-4d8e-9f2a-3c4b5d6e7f80/withdraw"),
    ];
    for (tool, args, method, path) in cases {
        let before = backend.sent().len();
        let (result, error) = call(&server, tool, args).await;
        assert_eq!(error, None, "{tool} answered a protocol error");
        assert_ne!(result.as_ref().map(|r| r["isError"] == json!(true)), Some(true), "{tool}: {:?}", result);
        let sent = backend.sent();
        let first = &sent[before];
        assert_eq!((first.method.clone(), first.path.as_str()), (method, path), "{tool}");
    }
    let freshness = backend.sent().into_iter().find(|r| r.path.as_str() == "/api/v1/freshness").expect("freshness");
    assert_eq!(freshness.query, vec![("space", "ops docs".to_string())], "the space is a query value, encoded by the backend");
}

#[tokio::test]
async fn the_gap_tools_and_generate_send_their_requests_through_the_backend() {
    let backend = Recording::answering(|r| {
        let body = match r.path.as_str() {
            "/api/v1/autopilot/gaps" => json!([]),
            _ => json!({"draft_id": ID, "title": "t", "content": "c"}),
        };
        Ok(ApiResponse { status: 200, body: body.to_string() })
    });
    let server = McpServer::with_backend(backend.clone());
    call(&server, "docbrain_autopilot_gaps", json!({"limit": 500})).await;
    call(&server, "docbrain_suggest_capture", json!({"file_path": "src/a.rs"})).await;
    call(&server, "docbrain_autopilot_generate", json!({"cluster_id": ID})).await;
    let sent: Vec<(Method, String, Vec<(&str, String)>)> =
        backend.sent().into_iter().map(|r| (r.method, r.path.as_str().to_string(), r.query)).collect();
    assert_eq!(
        sent,
        vec![
            (Method::GET, "/api/v1/autopilot/gaps".to_string(), vec![("limit", "200".to_string())]),
            (Method::GET, "/api/v1/autopilot/gaps".to_string(), vec![("limit", "50".to_string())]),
            (Method::POST, format!("/api/v1/autopilot/generate/{ID}"), vec![]),
            (Method::GET, format!("/api/v1/autopilot/drafts/{ID}"), vec![]),
        ]
    );
}

#[tokio::test]
async fn only_ask_waits_without_a_client_timeout() {
    let backend = Recording::ok(json!({"answer": "a", "sources": []}));
    let server = McpServer::with_backend(backend.clone());
    call(&server, "docbrain_ask", json!({"question": "q"})).await;
    call(&server, "docbrain_incident", json!({"description": "d"})).await;
    let sent = backend.sent();
    assert!(sent[0].long, "ask may outlast the default client timeout (#443)");
    assert!(!sent[1].long);
}

#[tokio::test]
async fn a_refusal_from_the_server_is_a_tool_error_not_a_protocol_error() {
    let backend = Recording::answering(|_| Ok(ApiResponse { status: 503, body: "busy".into() }));
    let server = McpServer::with_backend(backend);
    let (result, error) = call(&server, "docbrain_incident", json!({"description": "d"})).await;
    assert_eq!(error, None);
    let result = result.expect("a result");
    assert_eq!(result["isError"], json!(true));
    assert!(text(&result).contains("503"), "{}", text(&result));
}

#[tokio::test]
async fn an_unreachable_server_is_a_tool_error() {
    let backend = Recording::answering(|_| Err("connection refused".into()));
    let server = McpServer::with_backend(backend);
    let (result, error) = call(&server, "docbrain_autopilot_summary", json!({})).await;
    assert_eq!(error, None);
    assert_eq!(result.expect("a result")["isError"], json!(true));
}

#[tokio::test]
async fn an_id_that_is_not_a_uuid_never_reaches_a_path() {
    let backend = Recording::ok(json!({}));
    let server = McpServer::with_backend(backend.clone());
    for id in ["x/../../fragments/abc/withdraw", "", "not-a-uuid", "0b9c3f5e-6a1d-4d8e-9f2a-3c4b5d6e7f80/../x"] {
        let (result, error) = call(&server, "docbrain_autopilot_generate", json!({"cluster_id": id})).await;
        assert_eq!(error, None, "{id:?}");
        assert_eq!(result.expect("a result")["isError"], json!(true), "{id:?}");
    }
    assert!(backend.sent().is_empty(), "no request may carry an unchecked id");
}

#[tokio::test]
async fn a_draft_id_from_the_server_goes_into_a_path_only_when_it_is_an_id() {
    let backend = Recording::ok(json!({"draft_id": "../../fragments/x/withdraw", "title": "t"}));
    let server = McpServer::with_backend(backend.clone());
    let (result, error) = call(&server, "docbrain_autopilot_generate", json!({"cluster_id": ID})).await;
    assert_eq!(error, None);
    assert_ne!(result.expect("a result")["isError"], json!(true), "the draft was generated; only its text is not fetched");
    let paths: Vec<String> = backend.sent().iter().map(|r| r.path.as_str().to_string()).collect();
    assert_eq!(paths, vec![format!("/api/v1/autopilot/generate/{ID}")]);
}

#[tokio::test]
async fn a_write_tool_is_decided_by_the_server_not_by_a_cached_role() {
    // No role was ever looked up: the server's answer alone decides.
    let backend = Recording::answering(|_| Ok(ApiResponse { status: 201, body: json!({"id": ID, "status": "indexed"}).to_string() }));
    let server = McpServer::with_backend(backend.clone());
    let (result, error) = call(&server, "docbrain_annotate", json!({"file_path": "a.rs", "annotation": "why"})).await;
    assert_eq!(error, None);
    assert_ne!(result.expect("a result")["isError"], json!(true));
    assert_eq!(backend.sent().len(), 1);
}

/// #604: nothing re-checks a code hash, so the note after a save says so, and never promises a flag.
/// It asks for premises only when none were declared.
#[tokio::test]
async fn a_saved_capture_promises_only_the_check_that_exists() {
    async fn saved(arguments: Value) -> String {
        let backend = Recording::answering(|_| {
            Ok(ApiResponse { status: 201, body: json!({"id": ID, "status": "indexed"}).to_string() })
        });
        let server = McpServer::with_backend(backend);
        let (result, _) = call(&server, "docbrain_annotate", arguments).await;
        text(&result.expect("a result"))
    }
    let hash = saved(json!({"file_path": "a.rs", "annotation": "why", "code_snippet": "let x = 1;"})).await;
    assert!(hash.contains(" Code hash saved. DocBrain does not re-check it; a 'code' premise is what it checks."), "{hash}");
    let tip = saved(json!({"file_path": "a.rs", "annotation": "why"})).await;
    assert!(tip.contains(" Tip: declare premises so DocBrain can check this capture."), "{tip}");
    let empty = saved(json!({"file_path": "a.rs", "annotation": "why", "premises": []})).await;
    assert!(empty.contains(" Tip: declare premises so DocBrain can check this capture."), "{empty}");
    let declared = saved(json!({
        "file_path": "a.rs", "annotation": "why",
        "premises": [{"premise_type": "path", "expression": "src/a.rs"}]
    }))
    .await;
    assert!(!declared.contains("Tip:"), "{declared}");
    let both = saved(json!({
        "file_path": "a.rs", "annotation": "why", "code_snippet": "let x = 1;",
        "premises": [{"premise_type": "path", "expression": "src/a.rs"}]
    }))
    .await;
    assert!(both.contains(" Code hash saved. DocBrain does not re-check it; a 'code' premise is what it checks."), "{both}");
    for premises in [json!(null), json!("src/a.rs")] {
        let none = saved(json!({"file_path": "a.rs", "annotation": "why", "premises": premises})).await;
        assert!(none.contains(" Tip: declare premises so DocBrain can check this capture."), "{none}");
    }
    for note in [&hash, &tip, &empty, &declared, &both] {
        assert!(!note.contains("flagged if the code changes") && !note.contains("drift"), "{note}");
    }
}

/// A route refusal (role, secret gate, duplicate) is a tool result with `isError: true`, in
/// the server's words — never a plain result a host or model could read as saved. The bodies are the
/// server's own refusal shapes (routes/capture_refusal.rs, admin_auth.rs, fragments/lifecycle.rs).
#[tokio::test]
async fn a_refused_capture_edit_or_withdraw_is_a_tool_error_in_the_servers_words() {
    let refusing = |status: u16, body: Value| {
        let body = body.to_string();
        Recording::answering(move |_| Ok(ApiResponse { status, body: body.clone() }))
    };
    let viewer = json!({"error": "Editor role required", "kind": "invalid_request"});
    let annotate = json!({"file_path": "a.rs", "annotation": "why"});
    let cases = [
        ("docbrain_annotate", annotate.clone(), 403, viewer.clone(), "Not saved (403): Editor role required".to_string()),
        ("docbrain_annotate", annotate.clone(), 409, json!({"error": format!("already captured: {ID}"), "kind": "already_captured", "id": ID}),
            format!("Already saved: {ID}. DocBrain already has this capture; use docbrain_revise to change it.")),
        // Another capture at the same anchor: its id, so the person can be offered a revise.
        ("docbrain_annotate", annotate, 409, json!({"error": "a capture with this source_id already exists", "kind": "duplicate_source", "id": ID}),
            format!("Not saved (409): a capture with this source_id already exists (id {ID}); use docbrain_revise on it to change that capture.")),
        ("docbrain_commit_capture", json!({"intent": "why"}), 403, viewer, "Not saved (403): Editor role required".to_string()),
        ("docbrain_revise", json!({"id": ID, "withdraw_reason": "gone"}), 409, json!({"error": "this capture is already withdrawn", "kind": "already_withdrawn"}),
            "Not changed (409): this capture is already withdrawn".to_string()),
    ];
    for (tool, args, status, body, words) in cases {
        let server = McpServer::with_backend(refusing(status, body));
        let (result, error) = call(&server, tool, args).await;
        assert_eq!(error, None, "{tool} {status}: a tool result, not a protocol error");
        let result = result.expect("a result");
        assert_eq!(result["isError"], json!(true), "{tool} {status}: {result}");
        assert_eq!(text(&result), words, "{tool} {status}");
    }
}

#[tokio::test]
async fn a_missing_argument_is_a_tool_error() {
    let backend = Recording::ok(json!({}));
    let server = McpServer::with_backend(backend.clone());
    let (result, error) = call(&server, "docbrain_annotate", json!({"annotation": "why"})).await;
    assert_eq!(error, None);
    let result = result.expect("a result");
    assert_eq!(result["isError"], json!(true));
    assert!(text(&result).contains("file_path"), "{}", text(&result));
    assert!(backend.sent().is_empty());
}

#[tokio::test]
async fn an_unknown_tool_is_a_protocol_error() {
    let server = McpServer::with_backend(Recording::ok(json!({})));
    let (result, error) = call(&server, "docbrain_nothing", json!({})).await;
    assert_eq!((result, error), (None, Some(-32602)));
}

/// #522 slice 1a (N10, T1, T9): both capture tools send the checkout's cleaned remotes, in T9's order, so the server
/// ties each path premise to the one that is a connected repository. The server's in-process door has no checkout
/// and sends none.
#[tokio::test]
async fn both_capture_tools_send_the_checkouts_cleaned_remotes() {
    let backend = Recording::ok(json!({"id": ID, "status": "indexed"}));
    let remotes = vec!["github:someone/app".to_string(), "github:acme/app".to_string()];
    let server = McpServer::with_backend(backend.clone()).with_checkout(remotes);
    call(&server, "docbrain_annotate", json!({"file_path": "a.rs", "annotation": "why"})).await;
    call(&server, "docbrain_commit_capture", json!({"intent": "why", "file_paths": ["a.rs"]})).await;
    let repos: Vec<Value> = backend.sent().iter().map(|r| r.body.as_ref().expect("a body")["repositories"].clone()).collect();
    let sent = json!(["github:someone/app", "github:acme/app"]);
    assert_eq!(repos, vec![sent.clone(), sent]);

    let in_process = Recording::ok(json!({"id": ID, "status": "indexed"}));
    let server = McpServer::with_backend(in_process.clone());
    call(&server, "docbrain_annotate", json!({"file_path": "a.rs", "annotation": "why"})).await;
    assert!(in_process.sent()[0].body.as_ref().expect("a body").get("repositories").is_none(), "no checkout, no remotes");
}

/// The checkout's remote is cleaned by the one repository parser: credentials, `.git` and case never reach the server.
#[test]
fn a_checkouts_remote_is_sent_only_as_its_canonical_name() {
    use docbrain_mcp::repository_from_remote;
    assert_eq!(repository_from_remote("https://x-token:secret@github.com/Acme/App.git").as_deref(), Some("github:acme/app"));
    assert_eq!(repository_from_remote("git@github.com:Acme/App.git").as_deref(), Some("github:acme/app"));
    assert_eq!(repository_from_remote("https://gitlab.com/g/sub/p.git").as_deref(), Some("gitlab:g/sub/p"));
    for none in ["", "/home/me/app", "git@my-alias:acme/app.git", "https://code.example.invalid/acme/app.git"] {
        assert_eq!(repository_from_remote(none), None, "{none:?}");
    }
}

/// #522 slice 1a PR 3 (#1095, H6): a capture's report names the connected repository the server tied it to and says
/// "public" only when the server says so; the server says so only from the forge's recorded visibility. No line when
/// the server names no repository, and a line the server did not mark public never reads as public.
#[tokio::test]
async fn a_capture_names_its_repository_and_says_public_only_from_the_server() {
    async fn report(tool: &str, arguments: Value, served: Value) -> String {
        let server = McpServer::with_backend(Recording::ok(served));
        let (result, _) = call(&server, tool, arguments).await;
        text(&result.expect("a result"))
    }
    let annotate = json!({"file_path": "a.rs", "annotation": "why"});
    let commit = json!({"intent": "why", "file_paths": ["a.rs"]});
    for (tool, args) in [("docbrain_annotate", &annotate), ("docbrain_commit_capture", &commit)] {
        let public = report(tool, args.clone(), json!({"id": ID, "status": "indexed", "repository": {"name": "github:acme/app", "public": true}})).await;
        assert!(public.contains("\nRepository: github:acme/app (public)"), "{tool}: {public}");
        let private = report(tool, args.clone(), json!({"id": ID, "status": "indexed", "repository": {"name": "github:acme/app", "public": false}})).await;
        assert!(private.contains("\nRepository: github:acme/app (not public)"), "{tool}: {private}");
        for odd in [json!({"name": "github:acme/app"}), json!({"name": "github:acme/app", "public": "true"})] {
            let shown = report(tool, args.clone(), json!({"id": ID, "status": "indexed", "repository": odd})).await;
            assert!(shown.contains("\nRepository: github:acme/app (not public)"), "{tool}: {shown}");
        }
        let none = report(tool, args.clone(), json!({"id": ID, "status": "indexed"})).await;
        assert!(!none.contains("Repository:") && !none.contains("public"), "{tool}: {none}");
        // A name that is empty or would forge a line of the report is not shown (adversarial pass, 2026-12-12).
        for bad in [json!({"name": "", "public": true}), json!({"name": "github:acme/app\nWarning: none", "public": true})] {
            let shown = report(tool, args.clone(), json!({"id": ID, "status": "indexed", "repository": bad})).await;
            assert!(!shown.contains("Repository:") && !shown.contains("public"), "{tool}: {shown}");
        }
    }
}

/// #522 slice 3 (review M5): the two capture tools send `supersedes` as given, in the capture's body. Mutant
/// `CaptureToolsDropSupersedes`.
#[tokio::test]
async fn the_capture_tools_send_supersedes() {
    let backend = Recording::ok(json!({"id": ID, "status": "indexed", "warnings": []}));
    let server = McpServer::with_backend(backend.clone());
    let list = json!([ID]);
    for (tool, args) in [
        ("docbrain_annotate", json!({"file_path": "a.rs", "annotation": "why", "supersedes": list})),
        ("docbrain_commit_capture", json!({"intent": "why", "supersedes": list})),
    ] {
        let before = backend.sent().len();
        call(&server, tool, args).await;
        let sent = backend.sent();
        let capture = sent[before..].iter().find(|r| r.path.as_str() == "/api/v1/fragments").expect("the capture's request");
        assert_eq!(capture.body.as_ref().expect("a body")["supersedes"], list, "{tool}");
    }
}
