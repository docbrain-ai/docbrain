// SPDX-License-Identifier: MIT
//! `docbrain context` and `status` end to end, on real git repositories built per test, and the removed `record`.

mod common;
#[path = "common/knowledge_repo.rs"]
mod knowledge_repo;

use std::process::{Command, Stdio};
use std::time::Duration;

use knowledge_repo::Repo;

/// One command line of each `.knowledge/` command, as a user types it.
const EVERY_COMMAND: [&[&str]; 5] = [
    &["context", "charts/api/values.yaml"],
    &["context", "--brief", "charts/api/values.yaml"],
    &["context", "--json", "charts/api/values.yaml"],
    &["status"],
    &["status", "--base", "main"],
];

fn fixture() -> Repo {
    let r = Repo::new();
    r.write("charts/api/values.yaml", "replicaCount: 2\n");
    r.commit("first");
    r
}

#[test]
fn usage_errors_exit_3() {
    let r = fixture();
    for args in [
        &["status", "--bogus"][..],
        &["status", "--json", "--sarif"],
        &["status", "--base", "main", "--json", "--sarif"],
        &["--profile", "p", "status", "--bogus"],
        &["--api-key=k", "context", "--bogus"],
    ] {
        let out = r.run(args);
        assert_eq!(out.code, 3, "{args:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{args:?}: {out:?}");
    }
}

#[test]
fn help_exits_0() {
    let r = fixture();
    for args in [&["status", "--help"][..], &["help", "context"], &["context", "-h"]] {
        let out = r.run(args);
        assert_eq!(out.code, 0, "{args:?}: {out:?}");
        assert!(out.stdout.contains("Usage:"), "{args:?}: {out:?}");
    }
}

/// The usage exit of every other command is today's: read from the binary before these commands existed.
#[test]
fn other_commands_keep_their_usage_exit() {
    let r = fixture();
    for args in [&["check-claims", "--bogus"][..], &["ask", "--bogus"], &["--profile", "p", "ask", "--bogus"]] {
        assert_eq!(r.run(args).code, 2, "{args:?}");
    }
}

#[test]
fn outside_a_repository_exits_3_with_one_line() {
    let r = Repo::new();
    let elsewhere = tempfile::tempdir().unwrap();
    for args in EVERY_COMMAND {
        let out = r.run_with(elsewhere.path(), &[], None, args);
        assert_eq!(out.code, 3, "{args:?}: {out:?}");
        assert_eq!(out.stderr.lines().count(), 1, "{args:?}: {out:?}");
        assert!(out.stderr.ends_with('\n'), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{args:?}: {out:?}");
    }
}

#[test]
fn a_git_failure_is_passed_on_in_one_line() {
    let r = fixture();
    let config = r.dir().join(".git/config");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("{text}[broken\n")).unwrap();
    for args in EVERY_COMMAND {
        let out = r.run(args);
        assert_eq!(out.code, 3, "{args:?}: {out:?}");
        assert_eq!(out.stderr.lines().count(), 1, "{args:?}: {out:?}");
        assert!(out.stderr.contains("bad config line"), "git's own words: {args:?}: {out:?}");
    }
}

/// Offline in a checkout with no remote DocBrain can name (one that names a repository asks for its decisions:
/// `knowledge_context_v2`): no server is resolved, no sign-in is read, no socket is opened. A server is reachable and named, the
/// sign-in setting is one the online commands refuse, and the file the online commands tidy away is there.
#[test]
fn never_opens_a_socket() {
    let (url, requests) = common::listener("200 OK", "{}");
    let r = fixture();
    let session = r.home().join(".docbrain/session");
    std::fs::create_dir_all(session.parent().unwrap()).unwrap();
    std::fs::write(&session, "kept").unwrap();
    let env = [("DOCBRAIN_SERVER_URL", url.as_str()), ("DOCBRAIN_API_KEY", "fixture-key"), ("DOCBRAIN_PROFILE", "not a profile!")];
    for args in EVERY_COMMAND {
        let out = r.run_with(r.dir(), &env, None, args);
        assert!(matches!(out.code, 0 | 3), "{args:?}: {out:?}");
        assert!(!out.stderr.contains("profile"), "the profile was read: {args:?}: {out:?}");
    }
    assert_eq!(r.run_with(r.dir(), &env, None, &["status"]).code, 0, "status runs offline");
    assert!(requests.recv_timeout(Duration::from_millis(500)).is_err(), "a request reached the server");
    assert_eq!(std::fs::read_to_string(&session).unwrap(), "kept", "~/.docbrain was touched");
}

/// Output into a reader that has already gone (`| head -0`): no panic, and the exit the command gives anyway.
#[test]
fn emit_survives_a_closed_pipe() {
    let r = fixture();
    for args in [&["status"][..], &["context", "charts/api/values.yaml"], &["status", "--base", "main"]] {
        let want = r.run(args).code;
        let mut c = Command::new(knowledge_repo::binary());
        knowledge_repo::hermetic(&mut c, r.home());
        let mut child = c.current_dir(r.dir()).args(args).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        drop(child.stdout.take());
        let out = child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(want), "{args:?}: {stderr}");
        assert!(!stderr.contains("panicked") && !stderr.contains("Broken pipe"), "{args:?}: {stderr}");
    }
}

/// What `record` prints now that it is gone: one line on standard error, and nothing else. These are the test's own
/// words, not the binary's constant, so a change of wording is a change of this test too.
const RECORD_REMOVED: &str = "The record command was removed. Capture knowledge where you work (in your coding agent, \
                              at commit time, or in Slack), and DocBrain saves it on your server. To read what applies \
                              to a file, run docbrain context <paths>.\n";

/// Every way an old script, an agent or a person still types `record`: bare, asking for help, with the flags it took,
/// with a kind it never took, past the global flags, and with `--` before what follows.
const RECORD_FORMS: [&[&str]; 10] = [
    &["record"],
    &["record", "--help"],
    &["record", "-h"],
    &["record", "decision", "Production API runs at least two replicas", "--applies-to", "charts/api/**", "--body", "Why."],
    &["record", "fact", "Two replicas", "--must", "charts/api/values.yaml#replicaCount >= 2", "--body", "-"],
    &["record", "procedure", "Roll out", "--must-code", "charts/api/values.yaml", "replicaCount", "--folder", "charts"],
    &["record", "nonsense", "x"],
    &["record", "--bogus"],
    &["--profile", "p", "record", "question", "Who owns the chart?", "--applies-to", "charts/**"],
    &["--api-key=k", "record", "--", "decision", "x"],
];

/// Every file of the work tree with its bytes, and the index's bytes: what a command that writes nothing leaves as it
/// found it.
fn snapshot(r: &Repo) -> Vec<(String, Vec<u8>)> {
    fn walk(dir: &std::path::Path, root: &std::path::Path, out: &mut Vec<(String, Vec<u8>)>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            let rel = p.strip_prefix(root).unwrap().to_string_lossy().into_owned();
            if rel == ".git" {
                continue;
            }
            if p.is_dir() { walk(&p, root, out) } else { out.push((rel, std::fs::read(&p).unwrap())) }
        }
    }
    let mut files = Vec::new();
    walk(r.dir(), r.dir(), &mut files);
    files.push((".git/index".to_owned(), std::fs::read(r.dir().join(".git/index")).unwrap()));
    files.sort();
    files
}

/// `record` is gone: whatever is typed after it, it exits 3 (could not run) with one line that says where knowledge
/// comes from now and how to read it, prints nothing on standard output, reads no sign-in, asks no server, and leaves
/// the work tree and the index as they were. Outside a repository it says the same.
#[test]
fn record_is_retired_and_says_where_knowledge_comes_from() {
    let (url, requests) = common::listener("200 OK", "{}");
    let r = fixture();
    r.git(&["remote", "add", "origin", "https://github.com/docbrain-ai/docbrain.git"]);
    let before = snapshot(&r);
    let env = [("DOCBRAIN_SERVER_URL", url.as_str()), ("DOCBRAIN_API_KEY", "fixture-key"), ("DOCBRAIN_PROFILE", "not a profile!")];
    let elsewhere = tempfile::tempdir().unwrap();
    for args in RECORD_FORMS {
        for (cwd, env) in [(r.dir(), &[][..]), (r.dir(), &env[..]), (elsewhere.path(), &[][..])] {
            let out = r.run_with(cwd, env, None, args);
            assert_eq!((out.code, out.stdout.as_str(), out.stderr.as_str()), (3, "", RECORD_REMOVED), "{args:?} in {cwd:?}");
        }
        assert_eq!(snapshot(&r), before, "{args:?} changed the work tree or the index");
    }
    assert!(requests.recv_timeout(Duration::from_millis(500)).is_err(), "a request reached the server");
    assert_eq!(std::fs::read_dir(elsewhere.path()).unwrap().count(), 0, "a file was written outside a repository");
}

/// The top-level help lists the commands that read repository knowledge, and not the one that wrote it by hand.
#[test]
fn record_is_not_in_the_help() {
    let r = fixture();
    let out = r.run(&["--help"]);
    assert_eq!(out.code, 0, "{out:?}");
    let commands: Vec<&str> = out
        .stdout
        .lines()
        .filter_map(|l| l.strip_prefix("  "))
        .filter_map(|l| l.split_whitespace().next())
        .filter(|w| !w.starts_with('-'))
        .collect();
    assert!(commands.contains(&"context") && commands.contains(&"status"), "the scan reads the command list: {commands:?}");
    assert!(!commands.contains(&"record"), "{}", out.stdout);
}

/// `context`'s help says what it returns: the records, and the team's decisions DocBrain holds for the files, which
/// it has asked the server for since it learned to; the short line in the command list and the long help both say so.
#[test]
fn context_help_says_it_returns_the_teams_decisions() {
    let r = fixture();
    let list = r.run(&["--help"]);
    let line = list.stdout.lines().find(|l| l.trim_start().starts_with("context ")).unwrap_or_else(|| panic!("{list:?}"));
    assert!(line.contains("records") && line.contains("team's decisions DocBrain holds"), "{line}");
    let long = r.run(&["context", "--help"]);
    assert_eq!(long.code, 0, "{long:?}");
    for part in ["github.com or gitlab.com", "your DocBrain server", "DocBrain not checked:"] {
        assert!(long.stdout.contains(part), "{part}: {}", long.stdout);
    }
}

/// The lines of `text` that ask for a typed record by naming the retired command, case and spacing aside: the words
/// `docbrain record` with no letter, digit, `_` or `-` after them, so "DocBrain records the event" is prose, not the command.
fn asks_for_a_typed_record(text: &str) -> Vec<usize> {
    const COMMAND: &str = "docbrain record";
    let norm = |l: &str| l.to_lowercase().replace('`', " ").split_whitespace().collect::<Vec<_>>().join(" ");
    let names = |l: &str| {
        let l = norm(l);
        l.match_indices(COMMAND)
            .any(|(at, _)| !l[at + COMMAND.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == '-'))
    };
    text.lines().enumerate().filter(|(_, l)| names(l)).map(|(i, _)| i + 1).collect()
}

/// Every file under `dir`, recursively, as (path, text); bytes that are not UTF-8 are read lossily.
fn files_under(dir: &std::path::Path, out: &mut Vec<(std::path::PathBuf, String)>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            files_under(&p, out);
        } else {
            let text = String::from_utf8_lossy(&std::fs::read(&p).unwrap()).into_owned();
            out.push((p, text));
        }
    }
}

/// No text the CLI ships asks for a typed record: no file under `src/` (code, help, and the files it writes into a
/// repository), no file an `include_str!` or `include_bytes!` there embeds, and no help the binary prints names the
/// retired command. Not vacuous: the scan reads `main.rs` and the `context` command's source, and the matcher finds a
/// planted line in any case or spacing.
#[test]
fn no_text_the_cli_ships_asks_for_a_typed_record() {
    assert_eq!(asks_for_a_typed_record("read first\nthen run `docbrain  Record` here\n"), vec![2]);
    assert_eq!(asks_for_a_typed_record("(`docbrain record`) in the same change"), vec![1]);
    assert_eq!(asks_for_a_typed_record("DocBrain records the event, then docbrain record."), vec![1]);
    assert!(asks_for_a_typed_record("docbrain context <paths>; docbrain recorder; DocBrain records it; docbrain record_x").is_empty());

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    files_under(&root.join("src"), &mut files);
    // Each file an embedding macro names, read from beside the file that names it.
    let mut embedded = Vec::new();
    for (path, text) in &files {
        for needle in ["include_str!(\"", "include_bytes!(\""] {
            for rest in text.split(needle).skip(1) {
                let name = rest.split('"').next().unwrap();
                let target = path.parent().unwrap().join(name);
                if let Ok(bytes) = std::fs::read(&target) {
                    embedded.push((target, String::from_utf8_lossy(&bytes).into_owned()));
                }
            }
        }
    }
    assert!(!embedded.is_empty(), "the scan follows no embedding macro");
    let names: Vec<String> = files.iter().map(|(p, _)| p.strip_prefix(root).unwrap().to_string_lossy().into_owned()).collect();
    assert!(names.contains(&"src/main.rs".to_owned()) && names.contains(&"src/knowledge/context.rs".to_owned()), "{names:?}");

    let r = fixture();
    let mut helps = Vec::new();
    for args in [&["--help"][..], &["help"], &["context", "--help"], &["status", "--help"], &["help", "context"]] {
        let out = r.run(args);
        assert_eq!(out.code, 0, "{args:?}: {out:?}");
        helps.push((std::path::PathBuf::from(format!("docbrain {}", args.join(" "))), out.stdout));
    }

    let hits: Vec<String> = files
        .iter()
        .chain(&embedded)
        .chain(&helps)
        .flat_map(|(p, text)| asks_for_a_typed_record(text).into_iter().map(move |n| format!("{}:{n}", p.display())))
        .collect();
    assert!(hits.is_empty(), "{} lines ask for a typed record:\n{}", hits.len(), hits.join("\n"));
}

/// A repository the retired `record` already wrote into keeps everything it holds, since nothing a team wrote is
/// removed: its record, in the bytes `record` wrote, is read by `context`, listed by `status` and checked by
/// `status --base`, which fails a change that breaks it; its README and the lines `record` offered for `AGENTS.md`
/// stay as the team left them.
#[test]
fn a_record_a_team_already_has_stays_read_and_checked() {
    use docbrain_knowledge::record::{Draft, DraftAnchor, DraftCheck, Id, Kind, Verb, render};
    const FILE: &str = ".knowledge/records/7k2m9q4r8t1v-production-api-runs-at-least-two-replicas.md";
    const TITLE: &str = "Production API runs at least two replicas";
    let draft = Draft {
        kind: Kind::Decision,
        title: TITLE.to_owned(),
        applies_to: vec!["charts/api/values.yaml".to_owned()],
        checks: vec![DraftCheck {
            anchor: DraftAnchor::ConfigKey(vec!["charts/api/values.yaml#replicaCount".to_owned()]),
            verb: Verb::Must,
            expect: ">= 2".to_owned(),
        }],
        supersedes: None,
        body: "One replica drops traffic during a node drain.\n".to_owned(),
    };
    let r = fixture();
    r.write(FILE, render(&Id::parse("7k2m9q4r8t1v").unwrap(), &draft));
    r.write(".knowledge/README.md", "# Repository knowledge\n\n- **Write** one in the change that makes it true: `docbrain record`, or by hand as below.\n");
    r.write("AGENTS.md", "## Repository knowledge\nBefore changing files, read the records in `.knowledge/` that apply to them (`docbrain context <paths>`). When you decide something non-obvious, write a record\n(`docbrain record`) in the same change.\n");
    let main = r.commit("records a team wrote");
    r.git(&["update-ref", "refs/remotes/origin/HEAD", &main]);
    let before = snapshot(&r);

    let context = r.run(&["context", "charts/api/values.yaml"]);
    assert_eq!(context.code, 0, "{context:?}");
    assert!(context.stdout.contains(&format!("holds  decision: {TITLE}")) && context.stdout.contains(FILE), "{}", context.stdout);
    let status = r.run(&["status"]);
    assert_eq!(status.code, 0, "{status:?}");
    assert!(status.stdout.contains(TITLE) && status.stdout.contains(FILE), "{}", status.stdout);
    assert_eq!(snapshot(&r), before, "reading changed a file the team has");

    r.git(&["checkout", "-q", "-b", "fewer-replicas"]);
    r.write("charts/api/values.yaml", "replicaCount: 1\n");
    r.commit("one replica");
    let gate = r.run(&["status", "--base", "main", "--fail-on", "broken"]);
    assert_eq!(gate.code, 2, "{gate:?}");
    assert!(gate.stdout.contains("broken") && gate.stdout.contains(TITLE), "{}", gate.stdout);
    for name in [FILE, ".knowledge/README.md", "AGENTS.md"] {
        let kept = before.iter().find(|(p, _)| p == name).map(|(_, b)| b.clone());
        assert_eq!(std::fs::read(r.dir().join(name)).ok(), kept, "{name} changed");
    }
}
