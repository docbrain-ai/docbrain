// SPDX-License-Identifier: MIT
//! A checkout as the clients name it to the server (#522 design T9, R522-13), and N7's line for a server older than
//! the client. One implementation for every client that sends a checkout: the MCP connector and the CLI each call
//! [`remotes`], so the order T9 fixes cannot drift between them.

use std::path::Path;
use std::process::{Command, Stdio};

use crate::repo::{name, Form};

/// N7's line when the server has no `context` v2 (it answers 404): the client asks v1 and shows this line first, so
/// the reader knows DocBrain's decisions were not checked, never that there are none.
pub const NOT_CHECKED_SERVER_OLDER: &str = "DocBrain not checked: the server is older than this client";

/// The checkout at `dir` as T9 sends it: the cleaned remotes of the current branch's upstream remote, `origin` and
/// `upstream`, in that order, each once, so at most three. A remote that is missing or that the one repository parser
/// cannot name is left out, and credentials, a query, `.git` and case never leave this process. Outside a checkout,
/// or without git, the list is empty. The server picks the one that is a connected repository, so a fork's `origin`
/// never hides the `upstream` DocBrain knows.
pub fn remotes(dir: &Path) -> Vec<String> {
    let git = |args: &[&str]| -> Option<String> {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (out.status.success() && !text.is_empty()).then_some(text)
    };
    // The branch's upstream remote (`branch.<name>.remote`); none on a detached head or an untracked branch, and a
    // value git would read as an option is never passed on.
    let branch_remote = git(&["branch", "--show-current"])
        .and_then(|b| git(&["config", "--get", &format!("branch.{b}.remote")]))
        .filter(|r| !r.starts_with('-'));
    let candidates = branch_remote.iter().map(String::as_str).chain(["origin", "upstream"]);
    let mut names: Vec<String> = Vec::new();
    for remote in candidates {
        let named = git(&["remote", "get-url", remote])
            .and_then(|url| name(&url, &[], Form::Remote).ok())
            .map(|n| n.to_string())
            .filter(|n| !names.contains(n));
        if let Some(named) = named {
            names.push(named);
        }
    }
    names
}
