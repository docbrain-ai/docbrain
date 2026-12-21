// SPDX-License-Identifier: MIT
//! The shim must carry the claim-verification verdict to the MCP host.
//!
//! `tool_ask` built its text from `answer`, `sources` and `episode_id` only, so
//! the verdict the server computed was discarded before Claude or Cursor ever
//! saw it. On those surfaces an answer asserting a path that exists nowhere
//! arrived with no warning at all — while the web UI and the CLI both showed
//! one. This is the producer half of that contract; the wording itself comes
//! from the server's `notes`, never re-derived here, so all three surfaces say
//! the same thing.

use axum::{routing::post, Json, Router};
use docbrain_mcp::{JsonRpcRequest, McpServer};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

/// The canned `/api/v1/ask` and `/api/v1/incident` body this mock returns.
type Canned = Arc<Mutex<Value>>;

async fn handler(axum::extract::State(body): axum::extract::State<Canned>) -> Json<Value> {
    Json(body.lock().expect("canned body").clone())
}

async fn spawn_mock(canned: Value) -> (Canned, String) {
    let state: Canned = Arc::new(Mutex::new(canned));
    let app = Router::new()
        .route("/api/v1/ask", post(handler))
        .route("/api/v1/incident", post(handler))
        .route("/api/v1/fragments/context", post(handler))
        .with_state(state.clone());
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("axum serve");
    });
    (state, format!("http://{}", addr))
}

/// Drive a tool through the public JSON-RPC entry and return `content[0].text`.
async fn call_tool(base_url: &str, tool: &str, args: Value) -> String {
    let server = McpServer::from_parts(base_url.to_string(), Some("test-key".to_string()));
    let resp = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: Some(json!(1)),
            method: "tools/call".into(),
            params: json!({ "name": tool, "arguments": args }),
        })
        .await;
    assert!(resp.error.is_none(), "tool errored: {:?}", resp.error);
    resp.result.expect("result")["content"][0]["text"]
        .as_str()
        .expect("text content")
        .to_string()
}

fn failed_body(answer: &str) -> Value {
    json!({
        "answer": answer,
        "sources": [],
        "verification": {
            "status": "failed",
            "checked": 1,
            "failures": [{
                "text": "clusters/dev/apps/kustomization.yaml",
                "verdict": { "verdict": "missing" }
            }],
            "notes": ["⚠ Unverified: the documentation says `clusters/dev/apps/kustomization.yaml`, which does not exist in the connected sources."]
        }
    })
}

#[tokio::test]
async fn ask_carries_a_failed_verdict_above_the_answer() {
    let (_c, url) = spawn_mock(failed_body("Reconciles from clusters/dev/apps.")).await;
    let text = call_tool(&url, "docbrain_ask", json!({"question": "where?"})).await;

    assert!(text.contains("⚠ Unverified"), "verdict absent: {text}");
    assert!(
        text.contains("clusters/dev/apps/kustomization.yaml"),
        "the claim was not named: {text}"
    );
    // Above the answer, mirroring the web banner, which sits above the
    // confidence line deliberately: burying a failed check under the answer
    // inverts which signal is stronger, and a host reading top-down is least
    // able to paraphrase away what it reads first.
    let warn_at = text.find("⚠ Unverified").expect("warning present");
    let answer_at = text.find("Reconciles from").expect("answer present");
    assert!(warn_at < answer_at, "warning sits below the answer: {text}");
}

#[tokio::test]
async fn ask_reports_a_passed_verdict_once_and_quietly() {
    let (_c, url) = spawn_mock(json!({
        "answer": "All good.",
        "sources": [],
        "verification": { "status": "passed", "checked": 2, "failures": [], "notes": [] }
    }))
    .await;
    let text = call_tool(&url, "docbrain_ask", json!({"question": "where?"})).await;

    assert!(text.contains("2"), "checked count absent: {text}");
    assert!(!text.contains("⚠"), "a pass must not carry a warning glyph: {text}");
}

/// `nothing_checkable` is the outcome for EVERY answer on a deployment whose
/// sources record no file listings. A line on each one would be indistinguishable
/// from a broken feature — the same reason the web banner renders nothing here.
#[tokio::test]
async fn ask_says_nothing_when_nothing_was_checkable() {
    let (_c, url) = spawn_mock(json!({
        "answer": "Conceptual answer.",
        "sources": [],
        "verification": { "status": "nothing_checkable", "checked": 0, "failures": [], "notes": [] }
    }))
    .await;
    let text = call_tool(&url, "docbrain_ask", json!({"question": "why?"})).await;

    assert_eq!(text.trim(), "Conceptual answer.", "added noise: {text}");
}

/// An absent `verification` means the pass never ran (no oracle configured).
/// Reporting a verdict that was never computed is the failure mode
/// `Answer::verification` being an Option exists to prevent.
#[tokio::test]
async fn ask_invents_no_verdict_when_the_pass_did_not_run() {
    let (_c, url) = spawn_mock(json!({ "answer": "Plain answer.", "sources": [] })).await;
    let text = call_tool(&url, "docbrain_ask", json!({"question": "why?"})).await;

    assert_eq!(text.trim(), "Plain answer.", "synthesised a verdict: {text}");
}

/// Incident answers are the highest-stakes place for a fabricated path: someone
/// is mid-incident following what this returns.
#[tokio::test]
async fn incident_carries_a_failed_verdict_too() {
    let (_c, url) = spawn_mock(failed_body("Follow clusters/dev/apps.")).await;
    let text = call_tool(&url, "docbrain_incident", json!({"description": "pods crashlooping"})).await;

    assert!(text.contains("⚠ Unverified"), "verdict absent on incident: {text}");
    let warn_at = text.find("⚠ Unverified").expect("warning present");
    let answer_at = text.find("Follow clusters").expect("answer present");
    assert!(warn_at < answer_at, "warning sits below the answer: {text}");
}

/// A stale claim must reach the MCP host, above the answer. The shim owns no
/// pixels — whatever the host reads first is what it is least able to
/// paraphrase away.
#[tokio::test]
async fn ask_carries_a_stale_claim_above_the_answer() {
    let (_c, url) = spawn_mock(json!({
        "answer": "The chart is pinned to 1.4.0.",
        "sources": [],
        "stale_claims": [{
            "fragment_id": "00000000-0000-0000-0000-000000000001",
            "expression": "acme/Chart.yaml#version=1.4.0",
            "asserted": "1.4.0",
            "current": "9.9.9",
            "basis": "local:acme (captured 2026-09-05)",
            "note": "⚠ Out of date: this answer draws on a note asserting `acme/Chart.yaml#version=1.4.0`; the source now says `9.9.9` (local:acme (captured 2026-09-05))."
        }]
    })).await;
    let text = call_tool(&url, "docbrain_ask", json!({"question": "which version?"})).await;

    assert!(text.contains("⚠ Out of date"), "stale claim absent: {text}");
    assert!(text.contains("9.9.9"), "the current value must be named: {text}");
    let warn = text.find("⚠ Out of date").expect("warning present");
    let answer = text.find("The chart is pinned").expect("answer present");
    assert!(warn < answer, "warning sits below the answer: {text}");
}

/// A stale claim in an incident response must also land above the header —
/// mirroring `ask_carries_a_stale_claim_above_the_answer` and
/// `incident_carries_a_failed_verdict_too`, which cover the verdict half of
/// this same surface. `tool_incident` builds `stale` (`lib.rs`) but a prior
/// gap meant nothing asserted it was ever interpolated: deleting `{stale}`
/// from that format string left the whole suite green.
#[tokio::test]
async fn incident_carries_a_stale_claim_above_the_header() {
    let (_c, url) = spawn_mock(json!({
        "answer": "Roll back the chart to 1.4.0.",
        "sources": [],
        "stale_claims": [{
            "fragment_id": "00000000-0000-0000-0000-000000000002",
            "expression": "acme/Chart.yaml#version=1.4.0",
            "asserted": "1.4.0",
            "current": "9.9.9",
            "basis": "local:acme (captured 2026-09-05)",
            "note": "⚠ Out of date: this answer draws on a note asserting `acme/Chart.yaml#version=1.4.0`; the source now says `9.9.9` (local:acme (captured 2026-09-05))."
        }]
    })).await;
    let text = call_tool(&url, "docbrain_incident", json!({"description": "chart rollback"})).await;

    assert!(text.contains("⚠ Out of date"), "stale claim absent from incident: {text}");
    let warn = text.find("⚠ Out of date").expect("warning present");
    let header = text.find("**INCIDENT RESPONSE**").expect("header present");
    assert!(warn < header, "the stale claim must sit above the incident header: {text}");
}

/// No stale claims must add nothing at all — a line on every response is
/// indistinguishable from a broken feature.
#[tokio::test]
async fn ask_adds_nothing_when_no_claim_is_stale() {
    let (_c, url) = spawn_mock(json!({ "answer": "All current.", "sources": [] })).await;
    let text = call_tool(&url, "docbrain_ask", json!({"question": "q"})).await;
    assert_eq!(text.trim(), "All current.", "added noise: {text}");
}

/// The server decides what the reader needs — the shim must not gate on a
/// closed set of known `kind`s. A `kind` this build has never seen must still
/// reach the host, in the server's order, above the answer.
#[tokio::test]
async fn an_unknown_block_kind_still_reaches_the_host() {
    let (_c, url) = spawn_mock(json!({
        "answer": "the answer",
        "blocks": [
            { "kind": "something-new", "text": "a future warning" },
            { "kind": "answer", "text": "the answer" }
        ]
    }))
    .await;
    let text = call_tool(&url, "docbrain_ask", json!({"question": "q"})).await;

    let warn = text.find("a future warning").expect("unknown kind must still render");
    let answer = text.find("the answer").expect("answer present");
    assert!(warn < answer, "warning sits below the answer: {text}");
}

/// The answer block must NOT be echoed above the answer the host already gets.
///
/// The fixture above contains an `answer` block, which implies this is covered
/// — it is not: `find` returns the FIRST occurrence, so a second copy further
/// down changes nothing it asserts. Deleting the `kind == "answer"` filter left
/// the whole suite green while every host saw the answer twice.
#[tokio::test]
async fn the_answer_block_is_not_repeated_above_the_answer() {
    let (_c, url) = spawn_mock(json!({
        "answer": "the answer",
        "blocks": [
            { "kind": "warning", "text": "a stale note" },
            { "kind": "answer", "text": "the answer" }
        ]
    }))
    .await;
    let text = call_tool(&url, "docbrain_ask", json!({"question": "q"})).await;
    assert_eq!(text.matches("the answer").count(), 1, "the answer was repeated: {text}");
}

/// Order is the server's. The unknown-kind fixture has a single non-answer
/// block, so reversing or sorting the list produces byte-identical output and
/// cannot fail it. Two warnings can.
#[tokio::test]
async fn leading_lines_keep_the_servers_order() {
    let (_c, url) = spawn_mock(json!({
        "answer": "the answer",
        "blocks": [
            { "kind": "warning", "text": "zebra first" },
            { "kind": "warning", "text": "alpha second" },
            { "kind": "answer", "text": "the answer" }
        ]
    }))
    .await;
    let text = call_tool(&url, "docbrain_ask", json!({"question": "q"})).await;
    let z = text.find("zebra first").expect("first warning present");
    let a = text.find("alpha second").expect("second warning present");
    assert!(z < a, "the shim re-ordered the server's blocks: {text}");
}

/// A text-less block must vanish rather than become a blank line, and a blocks
/// array carrying nothing but the answer must add nothing at all.
#[tokio::test]
async fn empty_blocks_add_no_blank_lines() {
    let (_c, url) = spawn_mock(json!({
        "answer": "All current.",
        "blocks": [
            { "kind": "note", "text": "" },
            { "kind": "answer", "text": "All current." }
        ]
    }))
    .await;
    let text = call_tool(&url, "docbrain_ask", json!({"question": "q"})).await;
    assert_eq!(text.trim(), "All current.", "a text-less block leaked whitespace: {text:?}");
    assert!(!text.starts_with('\n'), "leading blank line before the answer: {text:?}");
}

/// The incident path had a stale-claim test but no blocks test, so reverting
/// `tool_incident` to a `stale_claims`-only reader left the suite green — the
/// server still sends both fields.
#[tokio::test]
async fn incident_renders_blocks_above_the_header() {
    let (_c, url) = spawn_mock(json!({
        "answer": "Restart the pod.",
        "blocks": [
            { "kind": "something-new", "text": "a future warning" },
            { "kind": "answer", "text": "Restart the pod." }
        ]
    }))
    .await;
    let text = call_tool(&url, "docbrain_incident", json!({"description": "pods crashlooping"})).await;
    let warn = text.find("a future warning").expect("blocks must reach the incident path");
    let header = text.find("**INCIDENT RESPONSE**").expect("header present");
    assert!(warn < header, "warning sits below the header: {text}");
}

/// The whole point of the tool: a note bound to a file reaches the agent, with
/// any stale-premise warning above it, in the server's order.
#[tokio::test]
async fn context_returns_warnings_above_notes() {
    let (_c, url) = spawn_mock(json!({
        "blocks": [
            { "kind": "warning", "text": "⚠ Out of date: acme", "severity": "stale" },
            { "kind": "note", "text": "we cannot upgrade this chart yet" }
        ],
        "checked_paths": ["acme/svc/main.rs"],
        "fragments_found": 1
    })).await;
    let text = call_tool(&url, "docbrain_context", json!({"file_paths": ["acme/svc/main.rs"]})).await;
    let warn = text.find("⚠ Out of date").expect("warning present");
    let note = text.find("we cannot upgrade").expect("note present");
    assert!(warn < note, "warning sits below the note: {text}");
}

/// Nothing captured is NOT silence. A tool that returns an empty string lets
/// the agent conclude the organisation has no opinion, which is the same
/// failure as an over-filtered query reading as "all is well".
#[tokio::test]
async fn context_says_it_checked_when_it_found_nothing() {
    let (_c, url) = spawn_mock(json!({
        "blocks": [], "checked_paths": ["acme/svc/main.rs"], "fragments_found": 0
    })).await;
    let text = call_tool(&url, "docbrain_context", json!({"file_paths": ["acme/svc/main.rs"]})).await;
    assert!(text.contains("acme/svc/main.rs"), "must name what it checked: {text}");
    assert!(!text.trim().is_empty(), "an empty string reads as 'no opinion'");
}

/// A kind this build has never seen must still reach the host.
#[tokio::test]
async fn context_renders_an_unknown_block_kind() {
    let (_c, url) = spawn_mock(json!({
        "blocks": [{ "kind": "something-new", "text": "a future signal" }],
        "checked_paths": ["acme/svc/main.rs"], "fragments_found": 1
    })).await;
    let text = call_tool(&url, "docbrain_context", json!({"file_paths": ["acme/svc/main.rs"]})).await;
    assert!(text.contains("a future signal"), "unknown kinds must render: {text}");
}

/// Every other fixture above echoes `checked_paths` identical to the
/// request's `file_paths`, so none of them could catch code that ignores the
/// server's response and just re-joins its own input instead. This one
/// diverges on purpose: the request names two paths the mock never echoes
/// back, and the assertion is exact — it only holds if the tool renders
/// what the server actually said it checked.
#[tokio::test]
async fn context_names_the_servers_checked_paths_not_the_requests() {
    let (_c, url) = spawn_mock(json!({
        "blocks": [], "checked_paths": ["normalised/only.rs"], "fragments_found": 0
    })).await;
    let text = call_tool(&url, "docbrain_context", json!({"file_paths": ["a.rs", "b.rs"]})).await;
    assert_eq!(
        text.trim(),
        "No captured knowledge for: normalised/only.rs",
        "must echo the server's checked_paths, not the request's file_paths: {text}"
    );
}

// ── #836 / #790: every warning reaches every reader, from one list ──────────
//
// R786-10 (5): every warning DocBrain returns appears in what the person finally reads. The
// fixtures are shared: docbrain-core pins `answer_blocks.json` to what its `blocks_of` sends and
// `verification_lines.json` to its `claim_verifier::reader_lines`, since this crate cannot depend
// on docbrain-core.

fn shared_fixture(name: &str) -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The server's blocks for one answer that drives every producer once, with a kind and a severity
/// this build has never heard of on each side of the answer. Returns the body, the answer, and the
/// texts the server placed before and after the answer block, in its order. The fixture's array is
/// not in kind order (a warning follows the answer), so a renderer that sorts by kind fails.
fn every_warning_body() -> (Value, String, Vec<String>, Vec<String>) {
    let fixture = shared_fixture("answer_blocks.json");
    let mut blocks = fixture["blocks"].as_array().expect("blocks").clone();
    let at = blocks.iter().position(|b| b["kind"] == "answer").expect("an answer block");
    let invented = |text: &str| json!({ "kind": "invented-kind", "text": text, "severity": "invented-severity" });
    blocks.insert(at + 1, invented("an invented line after the answer"));
    blocks.insert(0, invented("an invented line before the answer"));
    let at = at + 1;
    let text_of = |b: &Value| b["text"].as_str().expect("text").to_string();
    let before: Vec<String> = blocks[..at].iter().map(text_of).collect();
    let after: Vec<String> = blocks[at + 1..].iter().map(text_of).collect();
    assert!(!after.is_empty() && !before.is_empty(), "the fixture has lines on both sides");
    let answer = fixture["answer"].as_str().expect("answer").to_string();
    (json!({ "answer": answer, "sources": [], "blocks": blocks }), answer, before, after)
}

/// Each line once; `before` above `answer_at` and `after` below it, each in the server's order.
fn assert_placed(text: &str, answer_at: usize, before: &[String], after: &[String]) {
    let mut prev: Option<usize> = None;
    for line in before.iter().chain(after) {
        assert_eq!(text.matches(line.as_str()).count(), 1, "said once: {line}\n---\n{text}");
        let at = text.find(line.as_str()).expect("present");
        assert!(prev.is_none_or(|p| at > p), "the server's order: {line}\n---\n{text}");
        prev = Some(at);
    }
    for line in before {
        assert!(text.find(line.as_str()).expect("present") < answer_at, "above the answer: {line}\n---\n{text}");
    }
    for line in after {
        assert!(text.find(line.as_str()).expect("present") > answer_at, "below the answer: {line}\n---\n{text}");
    }
}

/// Every warning the server sends reaches the host once, in the server's order: what it placed
/// before the answer above it, what it placed after the answer (an `info` note, a kind this build
/// does not know) below it.
#[tokio::test]
async fn every_warning_in_the_shared_fixture_reaches_the_host_in_the_servers_order() {
    let (body, answer, before, after) = every_warning_body();
    let (_c, url) = spawn_mock(body).await;
    let text = call_tool(&url, "docbrain_ask", json!({"question": "q"})).await;
    let answer_at = text.find(answer.as_str()).expect("answer present");
    assert_eq!(text.matches(answer.as_str()).count(), 1, "the answer once: {text}");
    assert_placed(&text, answer_at, &before, &after);
}

/// A text-less block after the answer adds no blank line, as one before it adds none
/// (`empty_blocks_add_no_blank_lines`): the line after the answer is printed only when there is one.
#[tokio::test]
async fn an_empty_block_after_the_answer_adds_nothing() {
    let (_c, url) = spawn_mock(json!({
        "answer": "All current.",
        "blocks": [
            { "kind": "answer", "text": "All current." },
            { "kind": "warning", "text": "", "severity": "info" }
        ]
    }))
    .await;
    let text = call_tool(&url, "docbrain_ask", json!({"question": "q"})).await;
    assert_eq!(text, "All current.", "a text-less block leaked whitespace: {text:?}");
}

/// The incident message says the same, around its header and answer.
#[tokio::test]
async fn every_warning_in_the_shared_fixture_reaches_the_incident_message() {
    let (body, answer, before, after) = every_warning_body();
    let (_c, url) = spawn_mock(body).await;
    let text = call_tool(&url, "docbrain_incident", json!({"description": "pods crashlooping"})).await;
    let header = text.find("**INCIDENT RESPONSE**").expect("header present");
    let answer_at = text.find(answer.as_str()).expect("answer present");
    assert!(header < answer_at, "{text}");
    assert_placed(&text, answer_at, &before, &after);
    for line in &before {
        assert!(text.find(line.as_str()).expect("present") < header, "above the header: {line}\n---\n{text}");
    }
}

/// #836 decision 4: the claim check says the shared sentences for every verdict, and nothing when
/// it is off; `claim_verifier::reader_lines` in docbrain-core is tested on the same file.
#[tokio::test]
async fn the_claim_check_says_the_shared_sentences() {
    let fixture = shared_fixture("verification_lines.json");
    let cases = fixture["cases"].as_array().expect("cases");
    assert!(cases.len() >= 8, "every verdict, both nouns, and off: {}", cases.len());
    for case in cases {
        let name = case["case"].as_str().expect("case name");
        let mut body = json!({ "answer": "THE ANSWER", "sources": [] });
        if !case["verification"].is_null() {
            body["verification"] = case["verification"].clone();
        }
        let (_c, url) = spawn_mock(body).await;
        let text = call_tool(&url, "docbrain_ask", json!({"question": "q"})).await;
        let lines = |key: &str| -> Vec<String> {
            case[key]
                .as_array()
                .expect("a list of sentences")
                .iter()
                .map(|s| s.as_str().expect("a sentence").to_string())
                .collect()
        };
        let (before, after) = (lines("before"), lines("after"));
        let want = format!(
            "{}THE ANSWER{}",
            if before.is_empty() { String::new() } else { format!("{}\n\n", before.join("\n")) },
            if after.is_empty() { String::new() } else { format!("\n\n{}", after.join("\n")) },
        );
        assert_eq!(text, want, "{name}");
    }
}
