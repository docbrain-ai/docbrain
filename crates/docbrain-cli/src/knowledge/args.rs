// SPDX-License-Identifier: MIT
//! The command lines of `context` and `status`.

use clap::{Args, ValueEnum};

#[derive(Debug, Args)]
pub(crate) struct ContextArgs {
    /// The files, relative to the current directory
    #[arg(required_unless_present = "hook", value_name = "PATH")]
    pub paths: Vec<String>,
    /// Answer an agent's hook on standard input instead: the team's decisions tied to the file it is about to edit
    #[arg(long, value_enum, value_name = "AGENT", conflicts_with_all = ["paths", "all", "brief", "json", "base"])]
    pub hook: Option<HookFormat>,
    /// Every record that applies, not only the first 20
    #[arg(long)]
    pub all: bool,
    /// One line per record
    #[arg(long, conflicts_with = "json")]
    pub brief: bool,
    /// JSON on standard output
    #[arg(long)]
    pub json: bool,
    /// The branch a record must be on to count as reviewed (default: origin's default branch)
    #[arg(long, value_name = "BASE")]
    pub base: Option<String>,
}

/// The agent whose hook `context --hook` answers, in that agent's own input and output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum HookFormat {
    /// Claude Code's PreToolUse hook
    ClaudeCode,
}

/// What `--fail-on` fails on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum FailOn {
    /// A `must` that does not hold
    Broken,
}

#[derive(Debug, Args)]
pub(crate) struct StatusArgs {
    /// A commit to read instead of the working tree
    #[arg(value_name = "REV")]
    pub rev: Option<String>,
    /// Judge the change from the merge base with BASE to the working tree (or REV)
    #[arg(long, value_name = "BASE")]
    pub base: Option<String>,
    /// JSON on standard output
    #[arg(long, conflicts_with = "sarif")]
    pub json: bool,
    /// SARIF 2.1.0 on standard output
    #[arg(long, requires = "base")]
    pub sarif: bool,
    /// Exit 2 when a finding is of this kind
    #[arg(long = "fail-on", value_enum, value_name = "KIND")]
    pub fail_on: Option<FailOn>,
    /// Only findings on these paths fail (after --)
    #[arg(last = true, value_name = "PATHSPEC")]
    pub pathspec: Vec<String>,
}
