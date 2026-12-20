// SPDX-License-Identifier: MIT
//! The team's decisions tied to the files, which `docbrain context` shows after the records (#522 design OQ-2, T9,
//! N7, N20). It asks `context` v2 over HTTPS alone (G-6: no MCP) with the checkout's cleaned remotes in T9's order
//! and the paths from the work tree's top, and shows the server's `text` unchanged: the server ordered and capped it.
//! When DocBrain did not check, one line says why (N7), never "none"; a server without v2 gets v1 after N7's line.
//! Which repository a checkout names, and the line when it names none DocBrain can read, is one rule for `context` and
//! its edit hook (`repository`). Nothing here changes the exit code: that stays the records'.

use std::path::Path;
use std::time::Duration;

use docbrain_evidence::checkout::{self, NOT_CHECKED_SERVER_OLDER};
use serde_json::{Value, json};

use super::paths;

/// The server and key the CLI resolves for every online command, as one pair.
pub(crate) struct Target {
    pub(crate) url: String,
    pub(crate) key: Option<String>,
}

/// How long `context` waits for each answer. `context` runs at the moment of change (an editor hook, a person at a
/// terminal), so a server that has not answered in 5 s is reported as not checked rather than holding the records.
const ANSWER_WAIT: Duration = Duration::from_secs(5);

const V2: &str = "/api/v1/fragments/context/v2";
const V1: &str = "/api/v1/fragments/context";

/// What DocBrain said about the files.
pub(crate) enum Server {
    /// v2's reply as sent; its `text` is shown unchanged.
    Decisions(Value),
    /// N7: DocBrain did not check, and `line` says why. `v1` is v1's reply when the server is older than this client.
    NotChecked { line: String, v1: Option<Value> },
}

impl Server {
    /// What the text forms show after the records: the server's text, or N7's line then v1's blocks in v1's order.
    pub(crate) fn text(&self) -> String {
        match self {
            Server::Decisions(reply) => reply["text"].as_str().unwrap_or_default().to_owned(),
            Server::NotChecked { line, v1 } => {
                let blocks: Vec<&str> = v1
                    .as_ref()
                    .and_then(|v| v["blocks"].as_array())
                    .map(|bs| bs.iter().filter_map(|b| b["text"].as_str()).filter(|t| !t.is_empty()).collect())
                    .unwrap_or_default();
                if blocks.is_empty() { line.clone() } else { format!("{line}\n\n{}", blocks.join("\n\n")) }
            }
        }
    }

    /// What `--json` carries under `server`: v2's reply as sent, or the line and v1's reply.
    pub(crate) fn json(&self) -> Value {
        match self {
            Server::Decisions(reply) => reply.clone(),
            Server::NotChecked { line, v1 } => json!({ "not_checked": line, "v1": v1 }),
        }
    }
}

pub(super) fn not_checked(reason: &str) -> Server {
    Server::NotChecked { line: format!("DocBrain not checked: {reason}"), v1: None }
}

/// Why a checkout that has remotes gives DocBrain no repository to ask about (N7). `context` and its edit hook say the
/// same line (#1107, quality standard 7).
#[derive(Debug)]
pub(crate) enum Unasked {
    /// git could not run or failed: git's one line.
    Git(String),
    /// Remotes, none of which DocBrain can name: none is `origin`, `upstream` or the branch's, or each is on a host
    /// other than github.com and gitlab.com, an SSH host alias included (`checkout::remotes` reads the URL as written).
    Unnamed,
}

impl Unasked {
    /// N7's reason, the text after "DocBrain not checked: ".
    pub(crate) fn reason(&self) -> String {
        match self {
            Unasked::Git(e) => format!("git failed ({e})"),
            Unasked::Unnamed => {
                "this checkout has no origin, upstream or branch remote on github.com or gitlab.com".to_owned()
            }
        }
    }
}

/// The repository the checkout at `dir` names to DocBrain (#522 T9): its cleaned remotes in T9's order, at least one;
/// `Ok(None)` when it has no remote at all, so there is nothing to ask about and nothing is said; or why DocBrain cannot
/// ask. One rule for `context` and its edit hook (#1107).
pub(crate) fn repository(dir: &Path) -> Result<Option<Vec<String>>, Unasked> {
    let remotes = checkout::remotes(dir);
    if !remotes.is_empty() {
        return Ok(Some(remotes));
    }
    match paths::has_remote(dir) {
        Ok(true) => Err(Unasked::Unnamed),
        Ok(false) => Ok(None),
        Err(e) => Err(Unasked::Git(e)),
    }
}

/// Asks DocBrain for the decisions tied to `paths` in the repository `remotes` name (T9's order, at least one). No
/// key: nothing is sent.
pub(crate) fn ask(target: Result<Target, String>, remotes: &[String], paths: &[String]) -> Server {
    let target = match target {
        Ok(t) => t,
        Err(line) => return not_checked(&line),
    };
    let Some(key) = target.key.filter(|k| !k.is_empty()) else {
        return not_checked("not signed in (run docbrain login)");
    };
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => return not_checked(&format!("cannot start the request ({e})")),
    };
    let base = target.url.trim_end_matches('/').to_owned();
    runtime.block_on(async move {
        let client = match reqwest::Client::builder().timeout(ANSWER_WAIT).build() {
            Ok(c) => c,
            Err(e) => return not_checked(&format!("cannot start the request ({e})")),
        };
        let post = |route: &str, body: Value| client.post(format!("{base}{route}")).bearer_auth(&key).json(&body).send();
        let reply = match post(V2, json!({ "repositories": remotes, "file_paths": paths })).await {
            Ok(r) => r,
            Err(e) if e.is_timeout() => return not_checked(&format!("no answer within {} s", ANSWER_WAIT.as_secs())),
            Err(_) => return not_checked("the server cannot be reached"),
        };
        let status = reply.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            let v1 = match post(V1, json!({ "file_paths": paths })).await {
                Ok(r) if r.status().is_success() => r.json::<Value>().await.ok(),
                _ => None,
            };
            return Server::NotChecked { line: NOT_CHECKED_SERVER_OLDER.to_owned(), v1 };
        }
        if !status.is_success() {
            return not_checked(&format!("the server answered {status}"));
        }
        match reply.json::<Value>().await {
            Ok(v) if v["text"].is_string() => Server::Decisions(v),
            _ => not_checked("the server's answer had no decisions text"),
        }
    })
}
