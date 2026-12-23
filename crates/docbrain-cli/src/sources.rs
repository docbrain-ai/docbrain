// SPDX-License-Identifier: MIT
//! `docbrain sources`: what DocBrain holds on a question, for an agent or a person who checks the sources themselves
//! (#1201, R786-29). It asks `POST /api/v1/sources` and shows the reply (`docs/schemas/sources.v1.json`): the ranked
//! sources and the facts the server's code decides about each, with no written answer. `--json` writes the server's
//! body byte for byte, never decoded into a struct and written again, which would drop a field this client does not
//! know (the `ask --json` drop, review §A1).

use std::io::Write;

use anyhow::{Context, Result};
use serde_json::{Value, json};

/// The most characters of a passage's first line the text form shows: one terminal line or two, enough to tell one
/// passage from another; the passage itself is behind the link.
const FIRST_LINE_CHARS: usize = 200;

/// `--file`: the checkout's cleaned remotes in T9's order and each path from the work tree's top, as `context` sends
/// them (#522 T9). A path names a file of a repository, so with no checkout, or no remote DocBrain can name, the
/// command stops here and sends nothing; the files are never dropped in silence.
pub(crate) fn files(paths: &[String]) -> Result<Value> {
    if paths.iter().any(String::is_empty) {
        anyhow::bail!("--file: an empty path names no file");
    }
    let cwd = std::env::current_dir().context("read the current directory")?;
    let session = crate::knowledge::Session::open(&cwd).map_err(|line| anyhow::anyhow!("--file: {line}"))?;
    let rooted = paths
        .iter()
        .map(|p| session.to_root(p).map_err(|r| anyhow::anyhow!("--file: {}", r.line(p))))
        .collect::<Result<Vec<_>>>()?;
    let remotes = docbrain_evidence::checkout::remotes(&cwd);
    if remotes.is_empty() {
        anyhow::bail!(
            "--file: this checkout has no remote DocBrain can name (the branch's upstream remote, origin or upstream), \
             so there is no repository to look the files up in; run it without --file"
        );
    }
    Ok(json!({ "repositories": remotes, "paths": rooted }))
}

/// Asks the sources call and prints its reply: the body as sent with `json`, else the text form. A status other
/// than success is an error with the server's words, so nothing reads it as an empty list.
pub(crate) async fn run(
    server_url: &str,
    api_key: &str,
    question: &str,
    spaces: &[String],
    files: Option<Value>,
    top_k: Option<usize>,
    json: bool,
) -> Result<()> {
    let mut body = json!({ "question": question });
    if !spaces.is_empty() {
        body["spaces"] = json!(spaces);
    }
    if let Some(n) = top_k {
        body["top_k"] = json!(n);
    }
    if let Some(files) = files {
        body["files"] = files;
    }
    // No client timeout, as `ask`'s: the server's turn clock bounds the call and returns what it had when it runs out.
    let response = reqwest::Client::new()
        .post(format!("{server_url}/api/v1/sources"))
        .header("Accept", "application/json")
        .header("X-DocBrain-Caller", "cli")
        .header("Authorization", format!("Bearer {api_key}"))
        .json(&body)
        .send()
        .await
        .with_context(|| format!("send the question to {server_url}"))?;
    let status = response.status();
    let bytes = response.bytes().await.context("read the server's reply")?;
    if !status.is_success() {
        anyhow::bail!("Server error ({status}) from {server_url}: {}", String::from_utf8_lossy(&bytes));
    }
    if json {
        let mut out = std::io::stdout().lock();
        out.write_all(&bytes).context("write the reply")?;
        out.flush().context("write the reply")?;
        return Ok(());
    }
    let reply: Value = serde_json::from_slice(&bytes).context("the server's reply is not JSON")?;
    print!("{}", render(&reply));
    Ok(())
}

/// The text form: one block per source (title, link, edit date, check, what contradicts it, its broken claims, first passage
/// line), the decisions tied to the files, then one line each for a removed part of the question and for what was left out, hidden, degraded or not
/// checked. Never an empty output: nothing found says why.
fn render(reply: &Value) -> String {
    let mut sections = Vec::new();
    let sources = reply["sources"].as_array().map(Vec::as_slice).unwrap_or_default();
    if sources.is_empty() {
        sections.push(nothing_found(reply));
    } else {
        sections.push(blocks(sources, &reply["stale_claims"]));
    }
    if let Some(d) = decisions_block(&reply["decisions"]) {
        sections.push(d);
    }
    let mut notes = Vec::new();
    if let Some(line) = removal_line(&reply["question"]) {
        notes.push(line);
    }
    if let Some(more) = reply["more"].as_u64().filter(|n| *n > 0) {
        notes.push(format!("{more} more passages left out to keep the reply within its size."));
    }
    // With no source shown too: some hits were hidden and the rest fell under the floor. Ask adds its footer there
    // as well (`apply_acl_answer_guard`).
    if let Some(line) = partial_denial(&reply["access"]) {
        notes.push(line);
    }
    if let Some(stage) = reply["stopped_at"].as_str().filter(|_| !sources.is_empty()) {
        notes.push(format!("The turn stopped at {stage}: what it had is shown."));
    }
    if let Some(why) = reply["decisions"]["not_checked"].as_str().filter(|w| !matches!(*w, "no_files_named" | "refused")) {
        notes.push(format!("Decisions tied to the files: not checked ({why})."));
    }
    for d in reply["degraded"].as_array().into_iter().flatten() {
        notes.push(format!("degraded: {}: {}", text(&d["stage"]), text(&d["detail"])));
    }
    for n in reply["not_checked"].as_array().into_iter().flatten() {
        notes.push(format!("not checked: {}: {}", text(&n["what"]), text(&n["why"])));
    }
    if !notes.is_empty() {
        sections.push(notes.join("\n"));
    }
    format!("{}\n", sections.join("\n\n"))
}

/// The screen's mark for a removed value (`[removed: <kind>]`): every removal leaves one in the question as searched.
const REMOVED_MARK: &str = "[removed: ";

/// One line when the screen removed part of the question before the search, with the question as searched, so a
/// person sees what was searched for, as Ask's removal line tells the asker. One line however many marks it holds.
fn removal_line(question: &Value) -> Option<String> {
    let searched = question.as_str().filter(|q| q.contains(REMOVED_MARK))?.replace(['\r', '\n'], " ");
    Some(format!("Part of your question was removed before the search, so it was searched as: {searched}"))
}

/// Why there is no source: nothing above the floor, a refused question, or a turn that stopped first.
fn nothing_found(reply: &Value) -> String {
    match reply["found"].as_str() {
        Some("not_searched") => match (reply["refused"]["gate"].as_str(), reply["stopped_at"].as_str()) {
            (Some(gate), _) => format!("Not searched: the question was refused ({gate})."),
            (None, Some(stage)) => format!("Not searched: the turn stopped at {stage}."),
            (None, None) => "Not searched.".to_owned(),
        },
        Some(word) if !matches!(word, "none" | "some") => format!("No source is shown, and this CLI does not know why ({word})."),
        _ => match (full_denial(&reply["access"]), reply["cutoff"]["below_floor"].as_u64().filter(|n| *n > 0)) {
            (Some(line), _) => line,
            (None, Some(n)) => format!("No source found above the floor ({n} below it)."),
            (None, None) => "No source found above the floor.".to_owned(),
        },
    }
}

/// The reply's `access` object, said as Ask says it (`apply_acl_answer_guard` and its default messages): when the access filter
/// hid every hit, a disclosed mode says so, with the count in `disclosed` and the operator's referral. `silent`, and a
/// mode this client does not know, say nothing: there, that restricted content exists is itself not disclosed.
fn full_denial(access: &Value) -> Option<String> {
    if access["fully_denied"].as_bool() != Some(true) {
        return None;
    }
    let said = match access["mode"].as_str() {
        Some("disclosed") => match access["denied_count"].as_u64().filter(|n| *n > 0) {
            Some(n) => format!("Filtered {n} related passages based on your permissions, so no source is shown."),
            None => "Filtered related passages based on your permissions, so no source is shown.".to_owned(),
        },
        Some("disclosed_no_count") => {
            "No source is shown: related material may exist but is restricted by your team's permissions.".to_owned()
        }
        _ => return None,
    };
    Some(match referral(access) {
        Some(who) => format!("{said} Contact {who} if you believe you should have access."),
        None => said,
    })
}

/// Ask's footer when the access filter hid some hits and kept others: the count and referral in `disclosed`, a line
/// with neither in `disclosed_no_count`, nothing in `silent` or a mode this client does not know.
fn partial_denial(access: &Value) -> Option<String> {
    if access["filter_applied"].as_bool() != Some(true) || access["fully_denied"].as_bool() == Some(true) {
        return None;
    }
    match access["mode"].as_str() {
        Some("disclosed") => {
            let said = match access["denied_count"].as_u64().filter(|n| *n > 0) {
                Some(n) => format!("Filtered {n} more passages based on your permissions."),
                None => "Filtered more passages based on your permissions.".to_owned(),
            };
            Some(match referral(access) {
                Some(who) => format!("{said} Contact {who} for access."),
                None => said,
            })
        }
        Some("disclosed_no_count") => {
            Some("Some related content was filtered based on your permissions and isn't shown.".to_owned())
        }
        _ => None,
    }
}

/// The operator's referral, when the server sent one with text on it.
fn referral(access: &Value) -> Option<&str> {
    access["referral"].as_str().map(str::trim).filter(|r| !r.is_empty())
}

/// One block per source: its passages share a rank, so the first passage of each rank speaks for the source.
/// `claims` is the reply's `stale_claims`, which each source points into.
fn blocks(sources: &[Value], claims: &Value) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut last_rank = None;
    for s in sources {
        let rank = s["rank"].as_u64();
        if rank.is_some() && rank == last_rank {
            continue;
        }
        last_rank = rank;
        let edited = match s["edited"].as_str() {
            Some("undated") | None => "undated".to_owned(),
            Some(date) => format!("edited {date}"),
        };
        let mut block = format!(
            "{}. {}\n   {}\n   {edited} · {}",
            rank.map_or_else(|| "-".to_owned(), |r| r.to_string()),
            text(&s["title"]),
            text(&s["link"]),
            check(&s["check"]),
        );
        if let Some(line) = contradicted(&s["contradicted"]) {
            block.push_str("\n   ");
            block.push_str(&line);
        }
        for line in stale(&s["stale_claims"], claims) {
            block.push_str("\n   ");
            block.push_str(&line);
        }
        if let Some(line) = first_line(s["content"].as_str().unwrap_or_default()) {
            block.push_str("\n   ");
            block.push_str(&line);
        }
        out.push(block);
    }
    out.join("\n\n")
}

/// The states of a check version 1 names (`docs/schemas/sources.v1.json`), `not_checked` apart.
const CHECK_STATES: [&str; 10] = [
    "checked_against_code",
    "code_changed",
    "not_checked_against_code",
    "cannot_be_checked_now",
    "not_found",
    "not_found_where_you_can_read",
    "does_not_match",
    "broken",
    "line_gone",
    "no_break_found",
];

/// A source's check: the server's own words for it, or why it was not checked. A state this client does not know, from a
/// newer server, is said as not checked with the server's words beside it, as the schema tells every consumer.
fn check(c: &Value) -> String {
    let label = c["label"].as_str();
    match c["state"].as_str() {
        Some(state) if state != "not_checked" && !CHECK_STATES.contains(&state) => {
            let said = label.map(|l| format!(" ({l})")).unwrap_or_default();
            return format!("not checked: this CLI does not know {state}{said}");
        }
        _ => {}
    }
    if let Some(label) = label {
        return label.to_owned();
    }
    match c["state"].as_str() {
        // Version 1 always sends the label, so this is a reply that breaks its own schema: the server's word is enough.
        Some("not_checked") => format!("not checked: {}", c["why"].as_str().unwrap_or("no reason given")),
        Some(state) => state.to_owned(),
        None => "not checked: no reason given".to_owned(),
    }
}

/// What the code contradicts a note by, on one line: the server's words, then the claims it names. The check above it is
/// one word for all the note's claims and may not say so.
fn contradicted(c: &Value) -> Option<String> {
    // An object with no words, which version 1 never sends, is still a contradiction: never dropped.
    let said = c.as_object().map(|_| c["label"].as_str().or(c["state"].as_str()).unwrap_or("no reason given"))?;
    let claims: Vec<String> = c["expressions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|e| e.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    let named = if claims.is_empty() { String::new() } else { format!(" ({})", claims.join(", ")) };
    Some(format!("Contradicted by the code: {said}{named}"))
}

/// The claims of a source that no longer hold, one line each in the server's words. A claim about a repository the caller
/// can't read is told here alone, unnamed: neither the check nor `contradicted` says it.
fn stale(indexes: &Value, claims: &Value) -> Vec<String> {
    indexes
        .as_array()
        .into_iter()
        .flatten()
        .map(|i| {
            let claim = i.as_u64().and_then(|i| usize::try_from(i).ok()).and_then(|i| claims.get(i));
            // An index with no claim behind it, which version 1 never sends, is still a broken claim: never dropped.
            let note = claim.and_then(|c| c["note"].as_str()).unwrap_or("⚠ Out of date: a claim that no longer holds (the server sent no words for it)");
            note.split_whitespace().collect::<Vec<_>>().join(" ")
        })
        .collect()
}

/// The first line of a passage with text on it, trimmed, cut on a character past [`FIRST_LINE_CHARS`].
fn first_line(content: &str) -> Option<String> {
    let line = content.lines().map(str::trim).find(|l| !l.is_empty())?;
    match line.char_indices().nth(FIRST_LINE_CHARS) {
        Some((at, _)) => Some(format!("{}…", &line[..at])),
        None => Some(line.to_owned()),
    }
}

/// The decisions tied to the files named: one line each, then one line per newer decision that overtook it (#1175 N24;
/// a server without the field sends none), the ones not listed counted, and the server's line when
/// ties it would not show were left out.
fn decisions_block(d: &Value) -> Option<String> {
    let items = d["items"].as_array()?;
    let mut lines = vec![match d["repository"].as_str() {
        Some(repo) => format!("Decisions tied to the files in {repo} ({}):", d["count"].as_u64().unwrap_or(items.len() as u64)),
        None => format!("Decisions tied to the files ({}):", d["count"].as_u64().unwrap_or(items.len() as u64)),
    }];
    for i in items {
        lines.push(format!("- {}: {} ({}) {}", text(&i["capture_type"]), text(&i["summary"]), text(&i["status"]), text(&i["link"])));
        // N24: worded as the server's `Decision::block` words it; the date is its day (the reply's dates are UTC).
        for o in i["overtaken_by"].as_array().into_iter().flatten() {
            let date = text(&o["date"]);
            let day = date.split_once('T').map_or(date, |(day, _)| day);
            lines.push(format!("  Overtaken by {} {}, {}: {}", text(&o["capture_type"]), text(&o["id"]), day, text(&o["link"])));
        }
    }
    if let Some(more) = d["more"].as_u64().filter(|n| *n > 0) {
        lines.push(format!("- and {more} more"));
    }
    if d["limited_hidden"].as_bool() == Some(true)
        && let Some(line) = d["limited_line"].as_str()
    {
        lines.push(line.to_owned());
    }
    Some(lines.join("\n"))
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
