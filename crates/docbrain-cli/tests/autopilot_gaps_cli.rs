// SPDX-License-Identifier: MIT
//! `docbrain autopilot gaps` through the real binary, against a local stub that answers with the
//! gap list the server sends (#1207): a key below admin gets each gap without `sample_queries`,
//! and the command must list its gaps, not fail to decode them. All values are synthetic.

mod common;

use common::{listener, seen};
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_docbrain-cli");

/// One gap as the server sends it to a viewer or editor: no `sample_queries`, no `top_feedback_notes`.
const NON_ADMIN: &str = r#"[{"id":"6f1c9c4e-0000-4000-8000-0000000000a1","label":"Rotating the signing key","description":"Questions about rotating the release signing key.","query_count":4,"avg_confidence":0.31,"severity":"high","status":"open","gap_type":"missing_doc","unique_users":3,"negative_ratio":0.5,"created_at":"2026-12-01T10:00:00Z","updated_at":"2026-12-18T10:00:00Z","trend":"recurring","category":"Security","parent_category":"Operations","target_needs_human_pick":false,"owner_state":"attribution_off","owner_gate_open":false}]"#;

/// The same gap as an admin gets it, with the askers' questions.
const ADMIN: &str = r#"[{"id":"6f1c9c4e-0000-4000-8000-0000000000a1","label":"Rotating the signing key","description":"Questions about rotating the release signing key.","query_count":4,"avg_confidence":0.31,"severity":"high","status":"open","gap_type":"missing_doc","unique_users":3,"negative_ratio":0.5,"created_at":"2026-12-01T10:00:00Z","updated_at":"2026-12-18T10:00:00Z","trend":"recurring","category":"Security","parent_category":"Operations","target_needs_human_pick":false,"owner_state":"attribution_off","owner_gate_open":false,"sample_queries":["how do I rotate the signing key"]}]"#;

/// `docbrain autopilot gaps` with a scratch HOME (no saved sign-in), the server and key from the shell.
fn gaps(url: &str) -> Output {
    let home = tempfile::tempdir().unwrap();
    Command::new(BIN)
        .args(["autopilot", "gaps"])
        .current_dir(home.path())
        .env_clear()
        .env("HOME", home.path())
        .env("DOCBRAIN_SERVER_URL", url)
        .env("DOCBRAIN_API_KEY", "SYNTH_VIEWER_KEY")
        .stdin(Stdio::null())
        .output()
        .expect("spawn docbrain-cli")
}

#[test]
fn a_viewer_gets_its_gaps_without_the_askers_questions() {
    let (url, rx) = listener("200 OK", NON_ADMIN);
    let out = gaps(&url);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "exit {:?}\nstdout:\n{stdout}\nstderr:\n{stderr}", out.status.code());
    assert!(stdout.contains("Rotating the signing key"), "the gap is listed:\n{stdout}");
    assert!(!stdout.contains("Samples:"), "no Samples line for a gap without the askers' questions:\n{stdout}");
    assert!(seen(&rx).contains("/api/v1/autopilot/gaps"), "the request went to the gaps route");
}

#[test]
fn an_admin_still_sees_the_askers_questions() {
    let (url, _rx) = listener("200 OK", ADMIN);
    let out = gaps(&url);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "stderr:\n{}", String::from_utf8_lossy(&out.stderr));
    assert!(stdout.contains("Samples: \"how do I rotate the signing key\""), "{stdout}");
}
/// Four gaps a viewer gets: one described, then a description that is null, missing and empty (#1209: the server
/// sends null for a gap with none).
const DESCRIPTIONS: &str = r#"[{"id":"6f1c9c4e-0000-4000-8000-0000000000b1","label":"Described gap","description":"Questions about rotating the release signing key.","query_count":4,"avg_confidence":0.31,"severity":"low","status":"open","gap_type":"missing_doc","unique_users":3,"negative_ratio":0.5,"created_at":"2026-12-01T10:00:00Z","updated_at":"2026-12-18T10:00:00Z"},{"id":"6f1c9c4e-0000-4000-8000-0000000000b2","label":"Null description gap","description":null,"query_count":2,"avg_confidence":0.4,"severity":"low","status":"open","gap_type":"missing_doc","unique_users":1,"negative_ratio":0.0,"created_at":"2026-12-01T10:00:00Z","updated_at":"2026-12-18T10:00:00Z"},{"id":"6f1c9c4e-0000-4000-8000-0000000000b3","label":"Missing description gap","query_count":2,"avg_confidence":0.4,"severity":"low","status":"open","gap_type":"missing_doc","unique_users":1,"negative_ratio":0.0,"created_at":"2026-12-01T10:00:00Z","updated_at":"2026-12-18T10:00:00Z"},{"id":"6f1c9c4e-0000-4000-8000-0000000000b4","label":"Empty description gap","description":"","query_count":2,"avg_confidence":0.4,"severity":"low","status":"open","gap_type":"missing_doc","unique_users":1,"negative_ratio":0.0,"created_at":"2026-12-01T10:00:00Z","updated_at":"2026-12-18T10:00:00Z"}]"#;

/// The line right after a gap's heading line (the one naming its label).
fn line_after(stdout: &str, label: &str) -> String {
    let lines: Vec<&str> = stdout.lines().collect();
    let at = lines.iter().position(|l| l.contains(label)).unwrap_or_else(|| panic!("no heading for {label}:\n{stdout}"));
    lines.get(at + 1).map(|l| l.to_string()).unwrap_or_default()
}

#[test]
fn a_gaps_description_is_printed_only_when_it_has_one() {
    let (url, _rx) = listener("200 OK", DESCRIPTIONS);
    let out = gaps(&url);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "stderr:\n{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(line_after(&stdout, "Described gap"), "     Questions about rotating the release signing key.", "{stdout}");
    for label in ["Null description gap", "Missing description gap", "Empty description gap"] {
        let next = line_after(&stdout, label);
        assert!(next.starts_with("     ID: "), "{label}: no description line, the ID comes next; got {next:?}:\n{stdout}");
    }
}
