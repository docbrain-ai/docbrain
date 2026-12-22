// SPDX-License-Identifier: MIT
//! #1201 (R786-29): `docbrain_sources` carries the sources call's reply, `POST /api/v1/sources`, whole.
//! `structuredContent` is the body's object; `content` is one text block holding the body
//! as the server sent it, the spec's fallback for a host older than 2025-06-18, never prose. `outputSchema` is listed
//! only when 2025-06-18 or later is negotiated. A refusal or a failure reaches the agent as the tool's error, never as
//! an empty list. All values are synthetic.
//!
//! Mutants (kit `mutants-p2a`): `McpNoStructured` fails `structured_content_is_the_bodys_object_and_the_text_block_is_the_body`;
//! `McpProseText` fails the same test; `McpSchemaAlways` and `McpSchemaNever` fail
//! `output_schema_is_listed_only_from_2025_06_18`; `McpErrorAsEmptyList` fails
//! `a_server_error_is_the_tools_error_never_an_empty_list`; `McpFilesWithoutCheckout` fails
//! `file_paths_send_the_checkouts_remotes_and_need_a_checkout`; `McpEmptySpacesSent` fails
//! `an_empty_spaces_list_sends_no_spaces_key`; `McpDoorListsFilePaths` fails
//! `the_servers_door_lists_no_file_paths_without_a_checkout`; `McpSummaryTextOlderHost` fails
//! `at_2024_11_05_the_text_block_is_the_routes_whole_body`.

use docbrain_mcp::backend::{ApiRequest, ApiResponse, Backend, Method};
use docbrain_mcp::{JsonRpcRequest, McpServer};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

const ROUTE: &str = "/api/v1/sources";
const OLDER: &str = "DocBrain not checked: the server is older than this client";

/// A version 1 reply as a server sends it, with what a re-serialisation would change: `version` before `format`, two
/// spaces and a line break between fields, and a field this connector does not know (added later within version 1).
const BODY: &str = "{\"version\":1,  \"format\":\"docbrain-sources\",\n \"zz_added_later\":{\"b\":2,\"a\":1},\
\"question\":\"how does the payment worker retry\",\"refused\":null,\"found\":\"some\",\
\"live_state\":{\"decided\":true,\"about_live_state\":false,\"note\":null},\
\"sources\":[{\"rank\":1,\"id\":\"ENG-1\",\"document_id\":\"ENG-1\",\"kind\":\"document\",\"title\":\"Payment worker retries\",\
\"link\":\"https://wiki.example.invalid/ENG-1\",\"space\":\"ENG\",\"source_type\":\"confluence\",\"heading\":\"Retries\",\
\"position\":0,\"content\":\"Three attempts, then the dead-letter queue.\",\"edited\":\"2026-11-02\",\"copy\":\"current\",\
\"check\":{\"state\":\"not_checked\",\"why\":\"none_on_record\",\"label\":\"Not checked: no claim on record\"},\"stale_claims\":[]}],\
\"cutoff\":{\"top_k\":5,\"below_floor\":2,\"beyond_top_k\":0},\"left_out\":{\"deleted\":0},\"more\":0,\"stale_claims\":[],\
\"decisions\":{\"not_checked\":\"no_files_named\"},\"access\":null,\"degraded\":[],\
\"not_checked\":[{\"what\":\"conflicts between sources\",\"why\":\"no code decides one yet\"}],\"stopped_at\":null}";

/// The remotes in T9's order, as a connector started in a checkout holds them.
fn t9() -> Vec<String> {
    ["gitlab:g/sub/p", "github:someone/app", "github:acme/app"].map(String::from).to_vec()
}

type Responder = dyn Fn(&ApiRequest) -> Result<ApiResponse, String> + Send + Sync;

/// A backend that records every request and answers each with the same status and body.
#[derive(Clone)]
struct Recording {
    sent: Arc<Mutex<Vec<ApiRequest>>>,
    respond: Arc<Responder>,
}

impl Recording {
    fn answering(status: u16, body: &str) -> Self {
        let body = body.to_string();
        Self { sent: Arc::default(), respond: Arc::new(move |_| Ok(ApiResponse { status, body: body.clone() })) }
    }
    fn unreachable() -> Self {
        Self { sent: Arc::default(), respond: Arc::new(|_| Err("Cannot connect: connection refused".into())) }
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

async fn rpc(server: &McpServer<Recording>, method: &str, params: Value) -> Value {
    let request: JsonRpcRequest =
        serde_json::from_value(json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})).expect("request");
    let response = server.handle_request(request).await;
    assert!(response.error.is_none(), "{method}: a protocol error: {:?}", response.error.map(|e| e.message));
    response.result.expect("a result")
}

async fn sources(server: &McpServer<Recording>, arguments: Value) -> Value {
    rpc(server, "tools/call", json!({"name": "docbrain_sources", "arguments": arguments})).await
}

fn listed<'a>(list: &'a Value, name: &str) -> &'a Value {
    list["tools"].as_array().and_then(|t| t.iter().find(|t| t["name"] == name)).unwrap_or_else(|| panic!("{name} is not listed: {list}"))
}

/// `structuredContent` is the body's object, field for field, the unknown one included; `content` is one text
/// block holding the body as sent, byte for byte, which parses to the same object. Never prose.
#[tokio::test]
async fn structured_content_is_the_bodys_object_and_the_text_block_is_the_body() {
    let backend = Recording::answering(200, BODY);
    let server = McpServer::with_backend(backend.clone());
    let result = sources(&server, json!({"question": "how does the payment worker retry"})).await;
    assert_ne!(result["isError"], json!(true), "{result}");
    let body: Value = serde_json::from_str(BODY).expect("the fixture is JSON");
    assert_eq!(result["structuredContent"], body, "structuredContent is the body's object: {result:#}");
    assert_eq!(result["structuredContent"]["zz_added_later"], json!({"b": 2, "a": 1}), "a field this connector does not know is kept");
    let content = result["content"].as_array().expect("content");
    assert_eq!(content.len(), 1, "one text block: {result:#}");
    assert_eq!(content[0]["type"], "text");
    let text = content[0]["text"].as_str().expect("a text block");
    assert_eq!(text, BODY, "the text block is the body as the server sent it");
    assert_eq!(serde_json::from_str::<Value>(text).expect("the text block is JSON"), result["structuredContent"]);
    let sent = backend.sent();
    assert_eq!(sent.len(), 1, "one request");
    assert_eq!((sent[0].method.clone(), sent[0].path.as_str()), (Method::POST, ROUTE));
    assert_eq!(sent[0].body.as_ref().expect("a body"), &json!({"question": "how does the payment worker retry"}));
}

/// The arguments as the route takes them: `spaces` and `top_k` as given.
#[tokio::test]
async fn sends_the_question_its_spaces_and_top_k() {
    let backend = Recording::answering(200, BODY);
    let server = McpServer::with_backend(backend.clone());
    sources(&server, json!({"question": "retry budget", "spaces": ["ENG", "OPS"], "top_k": 3})).await;
    let sent = backend.sent();
    assert_eq!(sent[0].body.as_ref().expect("a body"), &json!({"question": "retry budget", "spaces": ["ENG", "OPS"], "top_k": 3}));
}

/// Fix round 1, item 1: an empty `spaces` list narrows nothing, so the body carries no `spaces` key. The route reads
/// `spaces: []` as a scope that names no space, and the agent would read `found: "none"` for what DocBrain holds.
#[tokio::test]
async fn an_empty_spaces_list_sends_no_spaces_key() {
    let backend = Recording::answering(200, BODY);
    let server = McpServer::with_backend(backend.clone());
    let result = sources(&server, json!({"question": "retry budget", "spaces": []})).await;
    assert_ne!(result["isError"], json!(true), "{result}");
    let sent = backend.sent();
    assert_eq!(sent.len(), 1, "one request");
    assert_eq!(sent[0].body.as_ref().expect("a body"), &json!({"question": "retry budget"}), "no spaces key for an empty list");
}

/// T9, as `docbrain_context`: in a checkout, `file_paths` go with the checkout's cleaned remotes in T9's order. A
/// connector with no checkout (the server's own door) has no repository to name: the tool says so and sends nothing,
/// never dropping the files in silence.
#[tokio::test]
async fn file_paths_send_the_checkouts_remotes_and_need_a_checkout() {
    let backend = Recording::answering(200, BODY);
    let server = McpServer::with_backend(backend.clone()).with_checkout(t9());
    sources(&server, json!({"question": "retry budget", "file_paths": ["src/retry.rs", "docs/b.md"]})).await;
    let body = backend.sent()[0].body.clone().expect("a body");
    assert_eq!(body["files"], json!({"repositories": t9(), "paths": ["src/retry.rs", "docs/b.md"]}), "{body}");

    let backend = Recording::answering(200, BODY);
    let server = McpServer::with_backend(backend.clone());
    let result = sources(&server, json!({"question": "retry budget", "file_paths": ["src/retry.rs"]})).await;
    assert_eq!(result["isError"], json!(true), "{result}");
    assert!(result["content"][0]["text"].as_str().is_some_and(|t| t.contains("file_paths")), "{result}");
    assert!(backend.sent().is_empty(), "nothing is sent without a repository to name");
}

/// H3: a server error (503: the search is down), a refusal (400) and an unreachable server each reach the agent as
/// the tool's error with the server's words, never as a reply with an empty list. A server older than this connector
/// (404) says so.
#[tokio::test]
async fn a_server_error_is_the_tools_error_never_an_empty_list() {
    for (status, body) in [
        (503, "Search is temporarily unavailable, so nothing was searched. Please try again in a moment."),
        (400, "top_k must be at least 1"),
    ] {
        let server = McpServer::with_backend(Recording::answering(status, body));
        let result = sources(&server, json!({"question": "retry budget"})).await;
        assert_eq!(result["isError"], json!(true), "{status}: {result}");
        assert!(result.get("structuredContent").is_none(), "{status}: no object for a failure: {result}");
        let text = result["content"][0]["text"].as_str().unwrap_or_default();
        assert!(text.contains(&status.to_string()) && text.contains(body), "{status}: the server's words: {text}");
    }
    let server = McpServer::with_backend(Recording::answering(404, ""));
    let result = sources(&server, json!({"question": "retry budget"})).await;
    assert_eq!(result["isError"], json!(true), "{result}");
    assert!(result["content"][0]["text"].as_str().is_some_and(|t| t.starts_with(OLDER)), "{result}");

    let server = McpServer::with_backend(Recording::unreachable());
    let result = sources(&server, json!({"question": "retry budget"})).await;
    assert_eq!(result["isError"], json!(true), "{result}");
    assert!(result.get("structuredContent").is_none(), "{result}");

    for body in ["not json", "[]", "null"] {
        let server = McpServer::with_backend(Recording::answering(200, body));
        let result = sources(&server, json!({"question": "retry budget"})).await;
        assert_eq!(result["isError"], json!(true), "{body}: a body that is not the object is an error: {result}");
        assert!(result.get("structuredContent").is_none(), "{body}: {result}");
    }
}

/// Arguments of the wrong shape are the tool's error and send nothing; the route decides every value it can read
/// (a `top_k` of 0 is its 400).
#[tokio::test]
async fn arguments_of_the_wrong_shape_are_the_tools_error() {
    let backend = Recording::answering(200, BODY);
    let server = McpServer::with_backend(backend.clone()).with_checkout(t9());
    for arguments in [
        json!({"question": "q", "spaces": "ENG"}),
        json!({"question": "q", "spaces": ["ENG", 3]}),
        json!({"question": "q", "top_k": "five"}),
        json!({"question": "q", "top_k": -1}),
        json!({"question": "q", "file_paths": "src/a.rs"}),
        json!({"question": "q", "file_paths": ["src/a.rs", 7]}),
    ] {
        let result = sources(&server, arguments.clone()).await;
        assert_eq!(result["isError"], json!(true), "{arguments}: {result}");
    }
    assert!(backend.sent().is_empty(), "nothing is sent for arguments of the wrong shape");
    sources(&server, json!({"question": "q", "top_k": 0, "file_paths": []})).await;
    assert_eq!(backend.sent()[0].body.as_ref().expect("a body"), &json!({"question": "q", "top_k": 0}), "the route decides 0; no files for an empty list");
}

/// A question is required; nothing is sent without one.
#[tokio::test]
async fn a_missing_question_is_the_tools_error() {
    let backend = Recording::answering(200, BODY);
    let server = McpServer::with_backend(backend.clone());
    for arguments in [json!({}), json!({"question": "   "})] {
        let result = sources(&server, arguments.clone()).await;
        assert_eq!(result["isError"], json!(true), "{arguments}: {result}");
    }
    assert!(backend.sent().is_empty());
}

/// `outputSchema` (MCP 2025-06-18) only when 2025-06-18 or later is negotiated over stdio; a 2024-11-05 host
/// gets the tool without it. The HTTP door serves 2025-06-18 and later only, so its list (`tools_list`) carries it.
#[tokio::test]
async fn output_schema_is_listed_only_from_2025_06_18() {
    for (version, carried) in [("2024-11-05", false), ("2025-06-18", true), ("2025-11-25", true)] {
        let server = McpServer::with_backend(Recording::answering(200, BODY));
        let init = rpc(&server, "initialize", json!({"protocolVersion": version, "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}})).await;
        assert_eq!(init["protocolVersion"], version);
        let list = rpc(&server, "tools/list", json!({})).await;
        let tool = listed(&list, "docbrain_sources");
        assert_eq!(tool.get("outputSchema").is_some(), carried, "{version}: {tool:#}");
        if carried {
            let schema = &tool["outputSchema"];
            assert_eq!(schema["type"], "object", "{schema}");
            assert_eq!(schema["properties"]["format"]["const"], "docbrain-sources", "{schema}");
            assert_ne!(schema["additionalProperties"], json!(false), "version 1 is additive: a closed schema fails a newer server's reply");
        }
    }
    let http = McpServer::with_backend(Recording::answering(200, BODY)).tools_list();
    assert!(listed(&http, "docbrain_sources").get("outputSchema").is_some(), "the HTTP door's list carries it");
}

/// Version 1 may gain fields and words. A reply that holds some this connector does not know is carried whole;
/// the listed `outputSchema` closes no object and no list of words, and tells the host how to read one it does not know.
/// Mutant: a word list closed in the listed schema.
#[tokio::test]
async fn a_newer_servers_fields_and_words_are_carried_and_the_schema_says_how_to_read_them() {
    let mut newer: Value = serde_json::from_str(BODY).expect("the fixture is JSON");
    newer["found"] = json!("zz_a_later_word");
    newer["sources"][0]["check"] = json!({"state": "zz_a_later_word", "label": "Checked by a later rule", "zz_added_later": 1});
    let server = McpServer::with_backend(Recording::answering(200, &newer.to_string()));
    let result = sources(&server, json!({"question": "q"})).await;
    assert_ne!(result["isError"], json!(true), "{result}");
    assert_eq!(result["structuredContent"], newer);

    let list = McpServer::with_backend(Recording::answering(200, BODY)).tools_list();
    let schema = &listed(&list, "docbrain_sources")["outputSchema"];
    let text = schema.to_string();
    assert!(!text.contains("\"enum\"") && !text.contains("additionalProperties"), "{schema:#}");
    let how = schema["description"].as_str().expect("a description");
    assert!(how.contains("Ignore a field you do not know") && how.contains("read a word you do not know as not checked"), "{how}");
    // The one exception (#1357): read as not checked, a new word there would drop a contradiction.
    assert!(how.contains("except in contradicted, where any state is a contradiction"), "{how}");
}

/// Piece 1's L4 and M11: the two descriptions say which tool is for a written answer and which for an agent that
/// checks sources itself, and `docbrain_sources`, in a checkout, asks for the files about to change.
#[tokio::test]
async fn the_descriptions_say_which_tool_is_for_what() {
    let list = McpServer::with_backend(Recording::answering(200, BODY)).with_checkout(t9()).tools_list();
    let ask = listed(&list, "docbrain_ask")["description"].as_str().expect("ask's description");
    let src = listed(&list, "docbrain_sources");
    let described = src["description"].as_str().expect("sources' description");
    assert!(ask.contains("For a written answer") && ask.contains("docbrain_sources"), "{ask}");
    assert!(described.contains("For an agent that reads and checks the sources itself") && described.contains("docbrain_ask"), "{described}");
    assert!(described.contains("pass the files you are about to change as file_paths"), "M11: {described}");
    assert!(described.contains("No written answer"), "{described}");
    assert!(described.contains("A page's claim is a file path it names"), "a check that does not say what it checks: {described}");
    assert!(described.contains("contradicted") && described.contains("don't rely on that note"), "{described}");
    let inputs = src["inputSchema"]["properties"].as_object().expect("properties");
    let names: Vec<&str> = inputs.keys().map(String::as_str).collect();
    for name in ["question", "spaces", "file_paths", "top_k"] {
        assert!(names.contains(&name), "{name}: {names:?}");
    }
    assert_eq!(src["inputSchema"]["required"], json!(["question"]));
}

/// Fix round 1, item 3: the server's own door never runs in a checkout, so a `file_paths` call could only fail there.
/// Its list (`tools_list` with no checkout) leaves `file_paths` out of `docbrain_sources`' inputs and description; the
/// rest of the tool is listed as before. The stdio list is unchanged: it still lists `file_paths`, and a call with them
/// outside a checkout still says why and sends nothing (`file_paths_send_the_checkouts_remotes_and_need_a_checkout`).
#[tokio::test]
async fn the_servers_door_lists_no_file_paths_without_a_checkout() {
    let door = McpServer::with_backend(Recording::answering(200, BODY)).tools_list();
    let src = listed(&door, "docbrain_sources");
    let inputs = src["inputSchema"]["properties"].as_object().expect("properties");
    let names: Vec<&str> = inputs.keys().map(String::as_str).collect();
    assert_eq!(names.len(), 3, "{names:?}");
    for name in ["question", "spaces", "top_k"] {
        assert!(names.contains(&name), "{name}: {names:?}");
    }
    assert_eq!(src["inputSchema"]["required"], json!(["question"]));
    let described = src["description"].as_str().expect("sources' description");
    assert!(!described.contains("file_paths"), "the door's description asks for no file_paths: {described}");
    assert!(described.contains("For an agent that reads and checks the sources itself") && described.ends_with("For a written answer, call docbrain_ask."), "{described}");
    assert!(src.get("outputSchema").is_some(), "{src:#}");

    let server = McpServer::with_backend(Recording::answering(200, BODY));
    let stdio = rpc(&server, "tools/list", json!({})).await;
    let src = listed(&stdio, "docbrain_sources");
    assert!(src["inputSchema"]["properties"].get("file_paths").is_some(), "stdio lists file_paths as before: {src:#}");
    assert!(src["description"].as_str().is_some_and(|d| d.contains("as file_paths")), "{src:#}");
}

/// Fix round 1, item 4 (the lead's decision under G-49): a host on 2024-11-05 reads only `content`, so the one text
/// block stays the body's whole JSON. At that version it parses to the route's body, every source in it, never a
/// short summary of it.
#[tokio::test]
async fn at_2024_11_05_the_text_block_is_the_routes_whole_body() {
    let mut body: Value = serde_json::from_str(BODY).expect("the fixture is JSON");
    let mut second = body["sources"][0].clone();
    second["rank"] = json!(2);
    second["id"] = json!("OPS-7");
    second["document_id"] = json!("OPS-7");
    second["title"] = json!("Dead-letter queue drain");
    second["link"] = json!("https://wiki.example.invalid/OPS-7");
    second["content"] = json!("Drain the queue by hand after an outage.");
    body["sources"].as_array_mut().expect("sources").push(second);
    let sent = body.to_string();
    let server = McpServer::with_backend(Recording::answering(200, &sent));
    let init = rpc(&server, "initialize", json!({"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}})).await;
    assert_eq!(init["protocolVersion"], "2024-11-05");
    let result = sources(&server, json!({"question": "how does the payment worker retry"})).await;
    assert_ne!(result["isError"], json!(true), "{result}");
    let content = result["content"].as_array().expect("content");
    assert_eq!(content.len(), 1, "one text block: {result:#}");
    let text = content[0]["text"].as_str().expect("a text block");
    let read: Value = serde_json::from_str(text).expect("the text block is JSON");
    assert_eq!(read, body, "the text block is the route's whole body");
    let listed_sources = read["sources"].as_array().expect("the text block holds the sources");
    assert_eq!(listed_sources.len(), 2, "{text}");
    for source in body["sources"].as_array().expect("sources") {
        assert!(listed_sources.contains(source), "{} is in the text block: {text}", source["id"]);
    }
}
