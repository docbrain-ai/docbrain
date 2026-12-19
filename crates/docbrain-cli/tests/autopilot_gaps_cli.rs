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