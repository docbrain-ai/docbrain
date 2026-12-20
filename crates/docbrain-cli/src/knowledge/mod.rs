// SPDX-License-Identifier: MIT
//! The `.knowledge/` commands: `context` and `status`. Offline: no config, no sign-in, no server, no socket; one
//! exception, `context` in a checkout that names a repository also asks DocBrain for the team's decisions tied to
//! the files (`decisions`, #522). What a record means is the `docbrain-knowledge` crate's (`SEMANTICS.md`); this module owns the path
//! arguments, the trees judged, the output and the exit codes. `record`, which wrote a record from what was typed, is
//! removed: knowledge is captured where people work and saved on the DocBrain server, and records a team already has
//! stay read and checked.

mod args;
mod context;
mod decisions;
mod exit;
mod hook;
mod paths;
mod frame;
mod gate;
mod sarif;
mod show;
mod trees;
mod status;
mod worktree;

#[cfg(test)]
#[path = "../../tests/common/knowledge_repo.rs"]
mod testrepo;

pub(crate) use args::{ContextArgs, StatusArgs};
pub(crate) use exit::usage_exit;
pub(crate) use paths::Session;
pub(crate) use context::run_context;
pub(crate) use decisions::Target;
pub(crate) use status::run_status;

/// What the removed `record` prints on standard error in place of running: how knowledge is captured now, and how
/// to read it. One line, so a script that reads the first line of the error reads all of it.
pub(crate) const RECORD_REMOVED: &str = "The record command was removed. Capture knowledge where you work (in your \
                                         coding agent, at commit time, or in Slack), and DocBrain saves it on your \
                                         server. To read what applies to a file, run docbrain context <paths>.";

/// The removed `record`, whatever was typed after it: reads nothing (no git, no config, no sign-in), writes nothing,
/// prints `RECORD_REMOVED` and gives the exit code of a command that could not run (3).
pub(crate) fn run_record_removed() -> i32 {
    eprintln!("{RECORD_REMOVED}");
    exit::Exit::Usage.code()
}
