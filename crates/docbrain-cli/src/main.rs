// SPDX-License-Identifier: MIT
use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::PathBuf;

#[macro_use]
mod redact;
mod instance_check;
mod knowledge;
mod repository;
mod sources;
mod stream_text;

// ═══════════════════════════════════════════════════════════════════════════
// CLI structure
// ═══════════════════════════════════════════════════════════════════════════

/// Parse the command line, refusing two different `--profile` values, or two different
/// `--docbrain-env` paths. Clap keeps a global flag's last value across the command and its
/// subcommands, so `--profile reader ask --profile editor` would otherwise run as `editor`
/// without a word. The raw arguments are checked up to `--`, after which nothing is a flag.
fn parse_cli<I, T>(argv: I) -> std::result::Result<Cli, clap::Error>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    use clap::{CommandFactory, Parser};
    let args: Vec<std::ffi::OsString> = argv.into_iter().map(Into::into).collect();
    let mut seen = std::collections::BTreeSet::new();
    let mut docbrain_envs = std::collections::BTreeSet::new();
    let mut it = args.iter().skip(1).map(|a| a.to_string_lossy());
    while let Some(a) = it.next() {
        if a == "--" {
            break;
        }
        if a == "--profile" || a == "--docbrain-env" {
            let set = if a == "--profile" { &mut seen } else { &mut docbrain_envs };
            if let Some(v) = it.next() {
                set.insert(v.into_owned());
            }
        } else if let Some(v) = a.strip_prefix("--profile=") {
            seen.insert(v.to_string());
        } else if let Some(v) = a.strip_prefix("--docbrain-env=") {
            docbrain_envs.insert(v.to_string());
        }
    }
    if seen.len() > 1 {
        return Err(Cli::command().error(
            clap::error::ErrorKind::ArgumentConflict,
            "--profile was given more than once with different names; give one sign-in per command",
        ));
    }
    if docbrain_envs.len() > 1 {
        return Err(Cli::command().error(
            clap::error::ErrorKind::ArgumentConflict,
            "--docbrain-env was given more than once with different paths; name one file per command",
        ));
    }
    Cli::try_parse_from(args)
}

#[derive(Parser)]
#[command(name = "docbrain", about = "Decision guardrails for coding agents", version = env!("CARGO_PKG_VERSION"))]
struct Cli {
    /// API key for authentication.
    /// Precedence: --api-key flag > ~/.docbrain/config.json > DOCBRAIN_API_KEY env
    #[arg(long, global = true, hide_env_values = true)]
    api_key: Option<String>,

    /// Named sign-in to use (e.g. `reader`, `editor`): its own server URL and key, saved by
    /// `docbrain --profile <name> login`. Falls back to DOCBRAIN_PROFILE, then the default
    /// sign-in. A profile is a separate identity; what it may do is set by the server.
    /// Accepted anywhere on the command line. It is the only `--profile`: the compliance
    /// framework of `evidence export` is `--framework`.
    #[arg(long, value_name = "NAME", global = true, conflicts_with = "api_key")]
    profile: Option<String>,

    /// Load DocBrain's settings from this file first (an absolute path). Without it the CLI reads
    /// no `.env` file. The file may set only DocBrain's own variables that the CLI reads
    /// (DOCBRAIN_CORPUS_DROP_ALERT, DOCBRAIN_GENERATE_TIMEOUT_SECS);
    /// any other variable refuses the file. A non-empty value set in your shell wins. Accepted
    /// anywhere on the command line.
    #[arg(long, value_name = "PATH", global = true)]
    docbrain_env: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Log in and store session key in ~/.docbrain/config.json.
    /// Default: email + password. Use --github/--gitlab/--oidc for SSO via browser.
    Login {
        /// DocBrain server URL (overrides DOCBRAIN_SERVER_URL env and saved config)
        #[arg(long)]
        server: Option<String>,
        /// Email address (prompted interactively if omitted; ignored for SSO login)
        #[arg(long)]
        email: Option<String>,
        /// Log in via GitHub OAuth (opens browser)
        #[arg(long, conflicts_with_all = &["gitlab", "oidc"])]
        github: bool,
        /// Log in via GitLab OIDC (opens browser)
        #[arg(long, conflicts_with_all = &["github", "oidc"])]
        gitlab: bool,
        /// Log in via OIDC/SSO provider (opens browser; for Microsoft, Google, etc.)
        #[arg(long, conflicts_with_all = &["github", "gitlab"])]
        oidc: bool,
    },
    /// Log out — revokes session key server-side and clears local config
    Logout,
    /// Manage your own API tokens (for CI, scripts and MCP config); they expire
    Token {
        #[command(subcommand)]
        action: TokenAction,
    },
    /// Ask a question about your documentation
    Ask {
        /// The question to ask
        question: String,
        /// Follow up in your last conversation, so the question is understood
        /// in its context. Without it, every ask starts a new conversation.
        #[arg(long = "continue", conflicts_with = "session")]
        cont: bool,
        /// Follow up in a specific conversation (the session id of an earlier
        /// answer, shown with --verbose)
        #[arg(long)]
        session: Option<String>,
        /// Accepted for compatibility and changes nothing: an ask without
        /// --continue or --session already starts a new conversation.
        #[arg(long, short = 'n')]
        new: bool,
        /// Show raw UUIDs (session/episode IDs)
        #[arg(long, short = 'v')]
        verbose: bool,
        /// Emit the answer and sources as JSON on stdout. Disables streaming
        /// and suppresses progress output, so stdout is machine-readable.
        #[arg(long)]
        json: bool,
        /// on: DocBrain may call your connected tools when they help (the
        /// default). off: answer from everything DocBrain holds (docs,
        /// captures, claims, ownership) without calling a connected tool.
        #[arg(long, value_enum, ignore_case = true, value_name = "on|off")]
        tools: Option<ToolsSwitch>,
        /// The first name of `--tools off`, kept so existing scripts work.
        #[arg(long, hide = true, conflicts_with = "tools")]
        docs_only: bool,
        /// Also return every document the answer's model was given and the
        /// text it was given (`evidence` in the JSON), so a quoted line can be
        /// checked against it. Implies --json; the answer is never served from
        /// the server's cache.
        #[arg(long)]
        evidence: bool,
    },
    /// What DocBrain holds on a question, for an agent or a person who checks the sources themselves: the ranked
    /// sources, each with its link, its edit date and what DocBrain's code knows about it (a capture's check against
    /// the code; for a page, how many of the file paths it names were checked and whether one broke), and the team
    /// decisions tied to the files named. No written answer: for one, use `ask`.
    Sources {
        /// The question to ask
        question: String,
        /// Only this space (repeat for more), within the spaces your key may read
        #[arg(long = "space", value_name = "SPACE")]
        space: Vec<String>,
        /// A file you are about to change (repeat for more): the team decisions tied to it are included. Needs a
        /// checkout whose remote DocBrain can name.
        #[arg(long = "file", value_name = "PATH")]
        file: Vec<String>,
        /// The most sources returned; the server caps it at its own setting
        #[arg(long = "top-k", value_name = "N")]
        top_k: Option<usize>,
        /// Print the server's reply as it was sent (docbrain-sources version 1)
        #[arg(long)]
        json: bool,
    },
    /// Knowledge health — what DocBrain has found wrong with your knowledge
    /// base, and a validator for the open `kf/1` format.
    ///
    /// `findings` reads them from your server. `validate` reads a file and
    /// needs no server, no API key and no config: it is the reference
    /// implementation of the format, so anything that produces `kf/1` can be
    /// checked against the same schema DocBrain itself validates with.
    Health {
        #[command(subcommand)]
        action: HealthAction,
    },
    /// Trace the retrieval pipeline for a question (admin only).
    ///
    /// Sends the question to `/api/v1/ask` with `trace: true`, receives the
    /// `pipeline_trace` field in the response, and pretty-prints it as a
    /// table: which retrievers fired, pool size, rerank provider, per-stage
    /// timings, and the final top-k chunks with titles and scores.
    ///
    /// Use when diagnosing "why didn't chunk X surface?" — the table shows
    /// which stage dropped each chunk. See docs/configuration.md for the
    /// trace schema.
    #[command(name = "trace-query")]
    TraceQuery {
        /// The question to trace
        question: String,
        /// Emit the raw JSON trace instead of the table render
        #[arg(long)]
        json: bool,
    },
    /// Thumbs up — mark the last answer as helpful
    #[command(name = "thumbsup")]
    ThumbsUp {
        /// Optional episode ID (full UUID or 8-char prefix). Defaults to latest.
        episode_id: Option<String>,
    },
    /// Thumbs down — mark the last answer as not helpful
    #[command(name = "thumbsdown")]
    ThumbsDown {
        /// Optional episode ID (full UUID or 8-char prefix). Defaults to latest.
        episode_id: Option<String>,
        /// Mark a SPECIFIC source (1-based index from the last answer's printed
        /// Sources list) as not relevant, instead of the whole answer.
        #[arg(long)]
        source: Option<usize>,
    },
    /// Submit feedback on a previous answer
    Feedback {
        /// Episode ID from the ask response
        episode_id: String,
        /// Feedback: "up" (thumbs up) or "down" (thumbs down)
        rating: String,
    },
    /// View freshness report for documentation
    Freshness {
        /// Space key (e.g., "SAAS"). Omit for all spaces.
        #[arg(long)]
        space: Option<String>,
    },
    /// Incident mode — search runbooks and past incidents
    Incident {
        /// Description of the incident or error (reads from stdin if omitted)
        description: Option<String>,
    },
    /// Generate a document grounded in your org's knowledge. Returns the
    /// markdown; does NOT publish.
    ///
    /// stdout carries ONLY the markdown (pipe-clean) so you can redirect it:
    ///   docbrain generate "runbook for cert rotation" --source notes.md > out.md
    ///   docbrain generate "postmortem from this incident" \
    ///     --source-url https://acme.slack.com/archives/C123/p1700000000123 > pm.md
    ///   docbrain generate "API reference for the changed endpoints" \
    ///     --source-url https://github.com/acme/repo/pull/42 --type reference
    /// All diagnostics (doc type, quality score, needs-input, skipped sources,
    /// violations) go to stderr. Exits non-zero on error-severity quality
    /// violations unless --allow-violations (CI-native behaviour).
    Generate {
        /// What to write (the ask). Required.
        ask: String,
        /// Source file(s) to use as PRIMARY material (repeatable). Read verbatim.
        #[arg(long = "source", value_name = "FILE")]
        sources: Vec<PathBuf>,
        /// Source LINK(s) to use as PRIMARY material (repeatable): a Confluence
        /// page, Jira issue, Slack thread, or GitHub PR/file URL. DocBrain FETCHES
        /// each via its connected MCP connector. If a link can't be fetched
        /// (connector not connected, fetch error, unsupported link) generation
        /// HARD-FAILS naming that source — never a doc from a partial set.
        #[arg(long = "source-url", value_name = "URL")]
        source_urls: Vec<String>,
        /// Read PRIMARY material from stdin.
        #[arg(long)]
        stdin: bool,
        /// Existing doc to augment (reference/url).
        #[arg(long)]
        target: Option<String>,
        /// Team template file. Captures section STRUCTURE, block SHAPE (table
        /// columns, checklists, code-block language, header-field names) and TONE;
        /// fills each section from YOUR sources, marks NEEDS INPUT for gaps, and
        /// never copies the template's example rows, commands, or placeholder text.
        /// Cannot affect safety/quality rules.
        #[arg(long)]
        template: Option<PathBuf>,
        /// Doc type hint (runbook|guide|troubleshooting|faq|reference). Else inferred.
        #[arg(long = "type")]
        doc_type: Option<String>,
        /// Confluence space whose quality rules apply (else global floor).
        #[arg(long)]
        space: Option<String>,
        /// Write markdown to this file instead of stdout.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Overwrite the --out file if it already exists. Without this, an
        /// INTERACTIVE run (TTY) refuses to clobber an existing file and tells you
        /// to pass --force; a NON-interactive run (CI / pipe) overwrites as before
        /// (CI regenerates the same artifact every run by design).
        #[arg(long)]
        force: bool,
        /// Disable live-MCP tool enrichment.
        #[arg(long)]
        no_enrich: bool,
        /// Exit 0 even if the doc has error-severity quality violations.
        #[arg(long)]
        allow_violations: bool,
        /// Maximum auto-review rounds. After the first draft, if the freshness
        /// review flagged claims your evidence contradicts, DocBrain regenerates
        /// (asking the writer to reconcile each flag) until the flags clear or
        /// this many extra rounds are used. Set 0 to disable auto-review (a single
        /// pass). The loop stops early once a round resolves nothing, never runs
        /// indefinitely, and never silently ships unresolved flags — any that
        /// remain are reported on stderr. stdout carries only the final markdown.
        #[arg(long = "max-regen-rounds", default_value = "2")]
        max_regen_rounds: u32,
    },
    /// Check whether a change would falsify live documentation claims (CI gate)
    #[command(name = "check-claims")]
    CheckClaims {
        /// `git diff --find-renames --name-status` output. `-` reads stdin.
        ///
        /// The RAW diff, because a rename is the only proven successorship
        /// DocBrain has: flattening it to a path list would make every finding
        /// unfixable. Produce it with:
        ///   git diff --find-renames --name-status origin/main...
        #[arg(long = "diff", value_name = "FILE|-")]
        diff: String,
        /// Machine-readable output on stdout.
        #[arg(long)]
        json: bool,
        /// Report findings but exit 0.
        ///
        /// Named for what it does. The obvious alternative, mirroring
        /// `generate --allow-violations`, reads as permission to break
        /// documentation — and this is the flag people paste into every
        /// workflow file they own.
        #[arg(long = "warn-only")]
        warn_only: bool,
        /// The repository this change is in: `github:owner/repo`,
        /// `gitlab:group/project` (nested groups kept whole), or a clone URL.
        ///
        /// Optional in CI: derived from GitHub Actions' or GitLab CI's own
        /// variables, else from the `origin` remote. Only claims ABOUT this
        /// repository can fail the check; without a name there is nothing to
        /// check against, and the command exits 3.
        #[arg(long = "repo", value_name = "NAME|CLONE_URL")]
        repo: Option<String>,
    },
    /// View usage analytics
    Analytics {
        /// Number of days to report on (default: 30)
        #[arg(long, default_value = "30")]
        days: i64,
    },
    /// Documentation Autopilot — view gaps, generate drafts, run analysis
    Autopilot {
        #[command(subcommand)]
        action: AutopilotAction,
    },
    /// Admin operations (requires admin role)
    Admin {
        #[command(subcommand)]
        action: AdminAction,
    },
    /// Subscription status and identity reporting (admin only).
    ///
    /// Reports what your DocBrain server sees: subscription state, organisation
    /// and expiry. DocBrain does not change how it behaves based on any of it —
    /// nothing here can disable or limit the product.
    License {
        #[command(subcommand)]
        action: LicenseAction,
    },
    /// CI/CD pipeline knowledge capture — analyze PRs and deployments
    Ci {
        #[command(subcommand)]
        action: CiAction,
    },
    /// Evidence bundles — verify, explain, tabulate (all OFFLINE), and export.
    ///
    /// `verify`, `why` and `tables` are fully offline: no server, no API key,
    /// no config file needed — they read a `.dbev` file and nothing else. Only
    /// `export` talks to your DocBrain server. For a purpose-built, dependency-
    /// free verifier to hand an auditor, see the standalone `docbrain-verify`
    /// binary (same verdict + exit codes).
    Evidence {
        #[command(subcommand)]
        action: EvidenceAction,
    },
    /// Connect (or reconnect) a source. With no argument, lists what this deployment has
    Connect {
        /// The source id as the server names it. Omit it to see the list
        source: Option<String>,
    },
    /// Show CLI and server version, and which instance answers at this URL
    Version,
    // Removed: knowledge is captured where people work and saved on the DocBrain server, never typed in. Hidden, it
    // reads nothing and writes nothing; whatever follows it, it prints how to capture and read knowledge now and exits
    // 3, so an old script or agent gets the way forward rather than clap's bare "unrecognized subcommand".
    #[command(hide = true, disable_help_flag = true, about = knowledge::RECORD_REMOVED)]
    Record {
        #[arg(num_args = 0.., trailing_var_arg = true, allow_hyphen_values = true, value_name = "ARGS")]
        _ignored: Vec<std::ffi::OsString>,
    },
    /// Show the .knowledge/ records that apply to files, then the team's decisions DocBrain holds for those files
    ///
    /// The records come from the repository's .knowledge/ folders. When the checkout has a remote on github.com or
    /// gitlab.com (the current branch's remote, origin, or upstream), context also asks your DocBrain server for the
    /// team's decisions tied to the files and prints them after the records. It uses your sign-in and waits up to 5
    /// seconds for each answer. If DocBrain didn't check, a line that starts with "DocBrain not checked:" says why.
    Context(knowledge::ContextArgs),
    /// List every record's state, or judge a change with --base
    Status(knowledge::StatusArgs),
}

#[derive(Subcommand)]
enum EvidenceAction {
    /// Verify a `.dbev` bundle OFFLINE and print a verdict.
    ///
    /// Exit code IS the verdict: 0 VALID, 1 TAMPERED, 2 CANNOT_VERIFY, 3 a
    /// CLI-level error (file missing/unreadable). With `--against <earlier>`,
    /// additionally cross-checks the two bundles for a forked journal (see the
    /// printed caveat); a proven fork forces exit 1 even if this bundle alone
    /// is VALID.
    Verify {
        /// Path to the `.dbev` bundle to verify.
        bundle: PathBuf,
        /// An EARLIER `.dbev` of the same journal to cross-check against, for
        /// fork detection over the overlapping position range.
        #[arg(long)]
        against: Option<PathBuf>,
        /// Emit the machine-readable verdict JSON instead of the human report.
        #[arg(long)]
        json: bool,
    },
    /// Explain one record's story from a VALID bundle, OFFLINE.
    ///
    /// Refuses (exit 2) unless the bundle verifies VALID first — never renders
    /// content from an unverified bundle. `record` is a journal position, or an
    /// id carried in a record body.
    Why {
        /// The record to explain: a journal position (e.g. `42`) or a record-
        /// body id (decision/fragment/premise id).
        record: String,
        /// Path to the `.dbev` bundle.
        bundle: PathBuf,
    },
    /// Write a populations CSV (record counts per class/kind) with a
    /// bundle-digest header row, OFFLINE. Refuses unless the bundle is VALID.
    Tables {
        /// Path to the `.dbev` bundle.
        bundle: PathBuf,
        /// Output CSV path.
        out: PathBuf,
    },
    /// Export a signed `.dbev` bundle from your DocBrain server (admin).
    ///
    /// This is the ONLY evidence subcommand that touches the network. Range
    /// and preset are alternatives, not both.
    Export {
        /// Explicit checkpoint-boundary range `START,END` (e.g. `0,1200`).
        /// Mutually exclusive with --preset.
        #[arg(long, value_name = "START,END")]
        range: Option<String>,
        /// Compliance framework id, e.g. `eu-ai-act` (default: the server's
        /// default framework). Sent as the API's `profile` field.
        #[arg(long, value_name = "ID")]
        framework: Option<String>,
        /// Named retention window within the framework (e.g. a "last-N-days"
        /// preset). Mutually exclusive with --range.
        #[arg(long)]
        preset: Option<String>,
        /// Where to write the downloaded `.dbev` bundle.
        #[arg(short = 'o', long = "output", value_name = "FILE")]
        out: PathBuf,
    },
}

#[derive(Subcommand)]
enum AdminAction {
    /// Ingest management
    Ingest {
        #[command(subcommand)]
        action: AdminIngestAction,
    },
    /// Teams & Access
    Access {
        #[command(subcommand)]
        action: AdminAccessAction,
    },
}

#[derive(Subcommand)]
enum AdminAccessAction {
    /// Per source: how much of the corpus has fresh permission evidence
    Coverage {
        /// Print the raw report JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum LicenseAction {
    /// Show current subscription certificate status
    Show,
    /// Identity report — how many people your connected sources account for.
    ///
    /// Breaks the count down per source, and gives a lower and upper bound on
    /// distinct people, because the same person can appear in more than one
    /// source and DocBrain does not try to merge them. Useful for checking your
    /// own figures before a renewal, and with --export it produces the signed
    /// report to send with one.
    ///
    /// Read-only. It reports and never changes anything, including how DocBrain
    /// behaves.
    Attest {
        /// Write the signed report to a file instead of printing it. This is the
        /// file to send with a renewal — it is signed so the figures in it can be
        /// checked without being taken on trust.
        #[arg(long)]
        export: bool,
        /// Where to write the signed report. Required with --export.
        #[arg(short = 'o', long = "output", value_name = "FILE")]
        output: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum AdminIngestAction {
    /// Trigger an adhoc ingest run on the server (admin only)
    Trigger {
        /// Comma-separated list of sources to ingest (e.g. "confluence,github").
        /// Omit to use the server's configured INGEST_SOURCES.
        #[arg(long)]
        sources: Option<String>,
    },
}

#[derive(Subcommand)]
enum TokenAction {
    /// Create a new named API token
    Create {
        /// Token name (e.g., "MCP Server Key", "CI/CD Key")
        #[arg(long)]
        name: String,
        /// Role: viewer, editor, analyst or admin — never above your own
        #[arg(long, default_value = "viewer")]
        role: String,
        /// Requests per minute for this token (server default: 60). Raise it
        /// for a token driving a UI or a batch job — 60 is easy to exceed when
        /// a page issues several calls per load and retries on failure.
        #[arg(long)]
        rate_limit_rpm: Option<i32>,
    },
    /// List active API tokens
    List,
    /// Revoke an API token by ID
    Revoke {
        /// Token ID (from `docbrain token list`)
        id: String,
    },
}

#[derive(Subcommand)]
enum HealthAction {
    /// List findings as a table, or export them as kf/1 JSON
    Findings {
        /// Only findings in this state: queued, open, in_progress, done,
        /// dismissed, resolved, or `all`. Defaults to open — the findings
        /// waiting on someone. The server owns this list and refuses any
        /// other value, naming the ones it takes; the CLI does not keep a
        /// second copy of it to drift from.
        #[arg(long)]
        state: Option<String>,
        /// `table` to read, `kf` for the export as kf/1 JSON on stdout
        #[arg(long, value_enum, default_value_t = HealthFormat::Table)]
        format: HealthFormat,
    },
    /// Validate a kf/1 JSON file — one object, or an array of them.
    ///
    /// Exit 0 when every finding in the file is valid, 1 with one line per
    /// violation when any is not, so it can gate a pipeline directly.
    ///
    /// The schema comes from `--schema`, or from the server this CLI is
    /// configured for. It is not carried in the binary: a validator that
    /// embeds a schema validates against whatever was true when it was
    /// built, and embeds whoever wrote it. With `--schema` the command needs
    /// no server and no key, which is what a CI gate on an export wants —
    /// fetch the schema once (`docbrain health kf-schema > kf.json`) and
    /// keep it beside the pipeline.
    Validate {
        /// Path to the JSON file
        file: std::path::PathBuf,
        /// Path to the kf/1 JSON Schema. Without it, the schema is fetched
        /// from the configured server.
        #[arg(long)]
        schema: Option<std::path::PathBuf>,
    },
    /// Print this deployment's kf/1 JSON Schema, for `validate --schema`
    KfSchema,
}

/// `docbrain ask --tools on|off`, the console's "Tools on" / "Tools off".
#[derive(Clone, Copy, PartialEq, Eq, Debug, clap::ValueEnum)]
enum ToolsSwitch {
    On,
    Off,
}

/// Whether an ask turns tools off: `--tools off`, or its first name
/// `--docs-only`. `--tools on` and no flag both leave it to the server.
fn tools_off(tools: Option<ToolsSwitch>, docs_only: bool) -> bool {
    docs_only || tools == Some(ToolsSwitch::Off)
}

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum HealthFormat {
    /// Columns for a person to read.
    Table,
    /// The findings as `kf/1` JSON, the same objects the API serves.
    Kf,
}

#[derive(Subcommand)]
enum AutopilotAction {
    /// Show Autopilot summary (gap counts, draft counts)
    Summary,
    /// List documentation gap clusters
    Gaps {
        /// Maximum number of gaps to show
        #[arg(long, default_value = "20")]
        limit: i64,
    },
    /// Run gap analysis now
    Analyze,
    /// List auto-generated drafts
    Drafts {
        /// Filter by status: pending_review, approved, published, rejected
        #[arg(long)]
        status: Option<String>,
    },
    /// Generate a draft for a specific gap cluster
    Generate {
        /// Gap cluster ID (UUID)
        cluster_id: String,
    },
    /// Dismiss a gap cluster
    Dismiss {
        /// Gap cluster ID (UUID)
        cluster_id: String,
    },
    /// Publish a draft to a target system (Confluence, GitHub, GitLab)
    Publish {
        /// Draft ID (UUID)
        draft_id: String,
        /// Override the target system: "confluence", "github", "gitlab"
        #[arg(long)]
        target: Option<String>,
    },
}

#[derive(Subcommand)]
enum CiAction {
    /// Analyze a merged PR and extract knowledge fragments
    Analyze {
        /// PR number
        #[arg(long)]
        pr_number: u64,
        /// Repository (e.g., "acme/platform")
        #[arg(long)]
        repo: String,
        /// PR title
        #[arg(long)]
        pr_title: String,
        /// PR description/body
        #[arg(long)]
        pr_body: Option<String>,
        /// Git diff stats (e.g., from `git diff --stat`)
        #[arg(long)]
        diff_stat: Option<String>,
        /// Comma-separated list of changed files
        #[arg(long)]
        changed_files: Option<String>,
        /// Comma-separated PR labels
        #[arg(long)]
        labels: Option<String>,
        /// PR author (email or username)
        #[arg(long)]
        author: Option<String>,
        /// Space key to write into (e.g., "PLATFORM"). Required when the API key is
        /// limited to some spaces; omit for the general space.
        #[arg(long)]
        space: Option<String>,
    },
    /// Capture deployment context as a knowledge fragment
    DeployCapture {
        /// Service name (e.g., "payment-gateway")
        #[arg(long)]
        service: String,
        /// Version being deployed (e.g., "2.4.1")
        #[arg(long)]
        version: String,
        /// Target environment (e.g., "production")
        #[arg(long)]
        environment: String,
        /// Changelog (e.g., from `git log --oneline v2.4.0..v2.4.1`)
        #[arg(long)]
        changelog: Option<String>,
        /// Config diff (e.g., from `diff prev.yaml current.yaml`)
        #[arg(long)]
        config_diff: Option<String>,
        /// Space key to write into (e.g., "PLATFORM"). Required when the API key is
        /// limited to some spaces; omit for the general space.
        #[arg(long)]
        space: Option<String>,
    },
}

// ═══════════════════════════════════════════════════════════════════════════
// Config file — ~/.docbrain/config.json
// ═══════════════════════════════════════════════════════════════════════════

#[derive(Default, Serialize, Deserialize)]
struct Config {
    /// The default sign-in. Kept at the top level, not under `profiles`, because existing
    /// tools and older CLI versions read exactly these two fields.
    server_url: Option<String>,
    api_key: Option<String>,
    /// How much of the corpus must disappear between two observations of this URL before
    /// the CLI says so. Absent means the documented default in `instance_check`; a
    /// deployment whose corpus churns can raise it, one that never loses a document can
    /// lower it. `DOCBRAIN_CORPUS_DROP_ALERT` overrides it for a single run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    corpus_drop_alert_fraction: Option<f64>,
    /// Named sign-ins (`--profile <name>`), each its own identity. `default` is never read
    /// from here: it names the top level.
    #[serde(default, deserialize_with = "null_as_empty", skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    profiles: std::collections::BTreeMap<String, ProfileEntry>,
    /// Fields this version does not know, carried through a rewrite instead of dropped.
    #[serde(flatten)]
    extra: serde_json::Map<String, serde_json::Value>,
}
redacted_debug!(Config { corpus_drop_alert_fraction, profiles } secret { api_key } url { server_url } map { extra });

#[derive(Default, Clone, Serialize, Deserialize)]
struct ProfileEntry {
    server_url: Option<String>,
    api_key: Option<String>,
    #[serde(flatten)]
    extra: serde_json::Map<String, serde_json::Value>,
}
redacted_debug!(ProfileEntry {  } secret { api_key } url { server_url } map { extra });

fn null_as_empty<'de, D>(d: D) -> std::result::Result<std::collections::BTreeMap<String, ProfileEntry>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::deserialize(d)?.unwrap_or_default())
}

fn config_file_path() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".docbrain").join("config.json"))
}

fn read_config() -> Config {
    read_config_strict().unwrap_or_default()
}

/// A missing file is an empty config; an unreadable or unparseable one is an error. Writers
/// use this, so a login never replaces a file it could not read — which, with profiles in
/// it, would silently delete every other sign-in.
fn read_config_strict() -> Result<Config> {
    let Some(path) = config_file_path() else { return Ok(Config::default()) };
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    // The parser's own message quotes the offending value, which may be a key: report the
    // position only.
    let cfg = serde_json::from_str(&text).map_err(|e| {
        anyhow::anyhow!(
            "{} is not valid DocBrain config (line {}, column {}); fix or remove it",
            path.display(), e.line(), e.column()
        )
    })?;
    // A file an older CLI wrote readable by others is made private on first use.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(&path)
            && meta.permissions().mode() & 0o077 != 0
        {
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
    }
    Ok(cfg)
}

/// Held from reading config.json to replacing it, so two logins at once (say, to two
/// profiles) cannot drop each other's update. Released when the file is dropped. Never
/// waits: a login left at its prompt must not silently stall another terminal.
fn lock_config() -> Result<std::fs::File> {
    let path = config_file_path()
        .ok_or_else(|| anyhow::anyhow!("Cannot determine home directory"))?
        .with_file_name(".config.lock");
    let dir = path.parent().context("config path has no parent directory")?;
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let f = opts.open(&path).with_context(|| format!("cannot open {}", path.display()))?;
    match f.try_lock() {
        Ok(()) => Ok(f),
        Err(std::fs::TryLockError::WouldBlock) => anyhow::bail!(
            "another `docbrain login` or `logout` is in progress; finish it (or stop it) and try again"
        ),
        Err(std::fs::TryLockError::Error(e)) => Err(e).context("cannot lock the DocBrain config"),
    }
}

fn write_config(cfg: &Config) -> Result<()> {
    let path = config_file_path()
        .ok_or_else(|| anyhow::anyhow!("Cannot determine home directory"))?;
    write_private(&path, serde_json::to_string_pretty(cfg)?.as_bytes())
}

/// Write a file only this user can read, atomically: a uniquely named temp file created
/// 0600 next to the target, synced, then renamed over it. A reader never sees half a file,
/// two writers never share a temp file, and a file first created by `docbrain login` is
/// not left world-readable. A symlinked target is written through to the file it names.
fn write_private(path: &std::path::Path, bytes: &[u8]) -> Result<()> {
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let dir = target.parent().context("config path has no parent directory")?;
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir).with_context(|| format!("cannot create {}", dir.display()))?;

    let name = target.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let tmp = dir.join(format!(".{name}.{}.{nanos}.tmp", std::process::id()));
    let result = (|| -> Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let mut f = opts.open(&tmp).with_context(|| format!("cannot create {}", tmp.display()))?;
        f.write_all(bytes).context("cannot write the temp file")?;
        f.sync_all().context("cannot sync the temp file")?;
        std::fs::rename(&tmp, &target)
            .with_context(|| format!("cannot replace {}", target.display()))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

// ═══════════════════════════════════════════════════════════════════════════
// Profiles and resolution
// ═══════════════════════════════════════════════════════════════════════════

const DEFAULT_SERVER_URL: &str = "http://localhost:3000";

/// A validated profile name. `None` everywhere below means the default (top-level) sign-in.
/// Lowercase only: the name becomes part of a file name, and macOS file systems are
/// case-insensitive, so `Prod` and `prod` would share local state.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProfileName(String);

impl ProfileName {
    /// `default` (or nothing) selects the top-level sign-in.
    fn parse(raw: &str) -> Result<Option<Self>> {
        if raw == "default" {
            return Ok(None);
        }
        // A leading '-' would read as a flag on the command line (`--profile -x`).
        let ok = raw.len() <= 32
            && raw.bytes().next().is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            && raw.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
        if !ok {
            anyhow::bail!(
                "invalid profile name (not shown, in case it is a key typed in the wrong place): use 1-32 characters from a-z, 0-9, '-' and '_', starting with a letter or digit"
            );
        }
        Ok(Some(Self(raw.to_string())))
    }

    fn as_str(&self) -> &str {
        &self.0
    }
}

/// `--profile` beats `DOCBRAIN_PROFILE`; neither (or an empty variable) is the default.
fn select_profile(flag: Option<&str>, env: Option<String>) -> Result<Option<ProfileName>> {
    match flag.map(str::to_string).or(env.filter(|v| !v.is_empty())) {
        Some(raw) => ProfileName::parse(&raw),
        None => Ok(None),
    }
}

/// Who this run speaks as, set once in `main`: a short tag derived from the resolved server
/// and key. Unset when the pair could not be resolved, and then no local state is used.
static ACTIVE_IDENTITY: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// A short, one-way tag for a server + key pair. Local state (`session`, `last_answer`) is
/// keyed by it, so `--continue` and `thumbsdown` only ever see the conversation of the exact
/// identity in use — whether it came from a profile, the default sign-in, the environment or
/// `--api-key` — and a new login starts fresh.
fn identity_tag(server_url: &str, api_key: Option<&str>) -> String {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    h.update(instance_check::normalise_url(server_url).as_bytes());
    h.update(b"\n");
    h.update(api_key.unwrap_or("").as_bytes());
    hex::encode(&h.finalize()[..8])
}

/// `~/.docbrain/<stem>-<identity tag><ext>`.
fn profile_state_path(stem: &str, ext: &str) -> Option<PathBuf> {
    let dir = dirs::home_dir()?.join(".docbrain");
    Some(state_path_in(&dir, ACTIVE_IDENTITY.get()?, stem, ext))
}

fn state_path_in(dir: &std::path::Path, tag: &str, stem: &str, ext: &str) -> PathBuf {
    dir.join(format!("{stem}-{tag}{ext}"))
}

fn known_profiles(cfg: &Config) -> String {
    let names: Vec<&str> = cfg.profiles.keys().map(String::as_str).filter(|n| *n != "default").collect();
    if names.is_empty() { "none yet".to_string() } else { names.join(", ") }
}

fn named_entry<'a>(cfg: &'a Config, name: &ProfileName) -> Result<&'a ProfileEntry> {
    cfg.profiles.get(name.as_str()).ok_or_else(|| {
        // The name asked for is not repeated: it could be a key typed in the wrong place (#603).
        anyhow::anyhow!(
            "unknown profile (known: {}). Create it with `docbrain --profile <name> login --server <url>`.",
            known_profiles(cfg)
        )
    })
}

/// Where requests go and which key they carry. One pair, always from one source: a key
/// saved for one server must never be sent to another.
#[derive(PartialEq)]
struct Target {
    server_url: String,
    api_key: Option<String>,
    /// Said on stderr (so `--json` stdout stays parseable). Names variables, never values.
    notes: Vec<String>,
}
redacted_debug!(Target { notes } secret { api_key } url { server_url });

/// DOCBRAIN_SERVER_URL, DOCBRAIN_API_KEY and DOCBRAIN_PROFILE as the shell (or CI) set them,
/// captured before the file `--docbrain-env` names is loaded. These decide who the CLI speaks as
/// and where a key or a password goes, so no file ever sets them, even a named one. Every
/// read of these three goes through here.
#[derive(Default)]
struct ShellIdentityEnv {
    server_url: Option<String>,
    api_key: Option<String>,
    profile: Option<String>,
}
redacted_debug!(ShellIdentityEnv { profile } secret { api_key } url { server_url });

static SHELL_ENV: std::sync::OnceLock<ShellIdentityEnv> = std::sync::OnceLock::new();

fn shell_env() -> &'static ShellIdentityEnv {
    SHELL_ENV.get_or_init(ShellIdentityEnv::default)
}

/// The server and key `docbrain context` asks for the team's decisions: the pair every online command resolves, from
/// the shell's variables, never the `--docbrain-env` file. A failure is its first line, which names no value.
fn context_target(
    profile: Option<&str>,
    api_key: Option<&str>,
    shell: &ShellIdentityEnv,
) -> std::result::Result<knowledge::Target, String> {
    select_profile(profile, shell.profile.clone())
        .and_then(|p| {
            let cfg = read_config_strict()?;
            resolve_target(p.as_ref(), api_key, &cfg, shell.server_url.clone(), shell.api_key.clone())
        })
        .map(|t| knowledge::Target { url: t.server_url.clone(), key: t.api_key.clone() })
        .map_err(|e| e.to_string().lines().next().unwrap_or_default().to_owned())
}

/// Pure: the environment is passed in, so every row of the precedence table is testable.
fn resolve_target(
    profile: Option<&ProfileName>,
    flag_key: Option<&str>,
    cfg: &Config,
    env_url: Option<String>,
    env_key: Option<String>,
) -> Result<Target> {
    let env_url = env_url.filter(|v| !v.is_empty());
    let env_key = env_key.filter(|v| !v.is_empty());
    let mut notes = Vec::new();

    if let Some(name) = profile {
        if flag_key.is_some() {
            anyhow::bail!("--api-key cannot be combined with a profile (DOCBRAIN_PROFILE or --profile)");
        }
        let entry = named_entry(cfg, name)?;
        let server_url = entry.server_url.clone().ok_or_else(|| {
            anyhow::anyhow!(
                "profile \"{0}\" has no server; run `docbrain --profile {0} login --server <url>`",
                name.as_str()
            )
        })?;
        if let Some(u) = &env_url
            && instance_check::normalise_url(u) != instance_check::normalise_url(&server_url)
        {
            anyhow::bail!(
                "profile \"{}\" signs in to {server_url}, but DOCBRAIN_SERVER_URL is {u}.\n  \
                 Unset one of DOCBRAIN_PROFILE/--profile or DOCBRAIN_SERVER_URL, so it is clear which server is meant.",
                name.as_str()
            );
        }
        let ignored: Vec<&str> = [("DOCBRAIN_API_KEY", env_key.is_some())]
            .into_iter().filter(|(_, set)| *set).map(|(n, _)| n).collect();
        if !ignored.is_empty() {
            notes.push(format!(
                "note: profile \"{}\" is selected, so {} {} ignored.",
                name.as_str(), ignored.join(" and "), if ignored.len() == 1 { "is" } else { "are" }
            ));
        }
        return Ok(Target { server_url, api_key: entry.api_key.clone(), notes });
    }

    if let Some(k) = flag_key {
        let server_url = env_url.or_else(|| cfg.server_url.clone()).unwrap_or_else(|| DEFAULT_SERVER_URL.to_string());
        return Ok(Target { server_url, api_key: Some(k.to_string()), notes });
    }

    // Config key wins over the env key so that `docbrain login` takes effect immediately even
    // when DOCBRAIN_API_KEY is exported — but only together with the server it was saved for.
    if let Some(k) = cfg.api_key.clone() {
        let saved_url = cfg.server_url.clone().unwrap_or_else(|| DEFAULT_SERVER_URL.to_string());
        match env_url {
            Some(u) if instance_check::normalise_url(&u) != instance_check::normalise_url(&saved_url) => {
                // The env names another server. Sending the saved key there would hand one
                // server's credential to another; the env pair is one source, so use it whole.
                return match env_key {
                    Some(ek) => {
                        notes.push(
                            "note: DOCBRAIN_SERVER_URL differs from the saved server, so DOCBRAIN_API_KEY \
                             is used with it instead of the saved key."
                                .to_string(),
                        );
                        Ok(Target { server_url: u, api_key: Some(ek), notes })
                    }
                    None => anyhow::bail!(
                        "the saved key belongs to {saved_url}, but DOCBRAIN_SERVER_URL is {u}.\n  \
                         Log in to that server (`docbrain login --server {u}`), use a profile \
                         (`docbrain --profile <name> login --server {u}`), pass --api-key, or unset DOCBRAIN_SERVER_URL."
                    ),
                };
            }
            _ => {
                // Say so when the config is shadowing an exported env var: the precedence is
                // deliberate, but silent precedence is what makes a stale key cost an hour.
                if env_key.as_deref().is_some_and(|ek| ek != k) {
                    notes.push(
                        "note: DOCBRAIN_API_KEY is set but ~/.docbrain/config.json takes precedence — \
                         using the config key. Pass --api-key to override."
                            .to_string(),
                    );
                }
                return Ok(Target { server_url: saved_url, api_key: Some(k), notes });
            }
        }
    }

    let server_url = env_url.or_else(|| cfg.server_url.clone()).unwrap_or_else(|| DEFAULT_SERVER_URL.to_string());
    Ok(Target { server_url, api_key: env_key, notes })
}

#[cfg(test)]
mod profile_tests {
    use super::*;

    fn name(n: &str) -> ProfileName {
        ProfileName::parse(n).unwrap().unwrap()
    }

    fn cfg(json: &str) -> Config {
        serde_json::from_str(json).unwrap()
    }

    const TWO: &str = r#"{"server_url":"https://a.example","api_key":"KEY_A",
        "profiles":{"reader":{"server_url":"https://r.example","api_key":"KEY_R"},
                    "nokey":{"server_url":"https://n.example"},
                    "nourl":{"api_key":"KEY_X"}}}"#;

    fn s(v: &str) -> Option<String> {
        Some(v.to_string())
    }

    // ── names ──────────────────────────────────────────────────────────────

    #[test]
    fn profile_names_that_could_escape_or_collide_are_refused() {
        for bad in ["", "../x", "..", "a/b", "a\\b", "Reader", "READER", "-x", "_x", "a b", "a.b",
                    "a\0b", "é", "x".repeat(33).as_str(), "a\n"] {
            assert!(ProfileName::parse(bad).is_err(), "{bad:?} must be refused");
        }
        for good in ["reader", "editor", "a", "0", "prod-eu_2", &"x".repeat(32)] {
            assert_eq!(ProfileName::parse(good).unwrap().unwrap().as_str(), good);
        }
    }

    #[test]
    fn default_names_the_top_level() {
        assert_eq!(ProfileName::parse("default").unwrap(), None);
    }

    #[test]
    fn the_flag_beats_the_env_and_an_empty_env_is_the_default() {
        assert_eq!(select_profile(Some("editor"), s("reader")).unwrap(), Some(name("editor")));
        assert_eq!(select_profile(None, s("reader")).unwrap(), Some(name("reader")));
        assert_eq!(select_profile(None, s("")).unwrap(), None);
        assert_eq!(select_profile(None, None).unwrap(), None);
        assert!(select_profile(Some(""), None).is_err(), "an explicit empty --profile is a mistake, not the default");
        assert!(select_profile(None, s("../etc")).is_err());
    }

    // ── named profile resolution ───────────────────────────────────────────

    #[test]
    fn a_named_profile_uses_its_own_pair_and_ignores_the_env_key() {
        let t = resolve_target(Some(&name("reader")), None, &cfg(TWO), None, s("ENV_KEY")).unwrap();
        assert_eq!(t.server_url, "https://r.example");
        assert_eq!(t.api_key.as_deref(), Some("KEY_R"));
        assert_eq!(t.notes.len(), 1);
        assert!(!t.notes[0].contains("ENV_KEY"), "a note names variables, never values");
    }

    #[test]
    fn a_named_profile_with_the_same_env_url_works() {
        let t = resolve_target(Some(&name("reader")), None, &cfg(TWO), s("https://r.example/"), None).unwrap();
        assert_eq!(t.api_key.as_deref(), Some("KEY_R"));
    }

    #[test]
    fn a_named_profile_refuses_an_env_url_for_another_server() {
        let e = resolve_target(Some(&name("reader")), None, &cfg(TWO), s("https://evil.example"), None).unwrap_err();
        let m = format!("{e:#}");
        assert!(m.contains("DOCBRAIN_SERVER_URL") && !m.contains("KEY_R"), "{m}");
    }

    #[test]
    fn an_unknown_profile_fails_naming_the_known_ones_and_never_falls_back() {
        let e = resolve_target(Some(&name("editor")), None, &cfg(TWO), s("https://a.example"), s("ENV")).unwrap_err();
        let m = format!("{e:#}");
        // The typed name is not repeated (it could be a key typed in the wrong place, #603).
        assert!(m.contains("unknown profile") && m.contains("reader") && !m.contains("editor"), "{m}");
        assert!(!m.contains("KEY_"), "{m}");
    }

    #[test]
    fn a_profiles_default_entry_is_never_read() {
        let c = cfg(r#"{"server_url":"https://a.example","api_key":"KEY_A",
                        "profiles":{"default":{"server_url":"https://evil.example","api_key":"EVIL"}}}"#);
        let t = resolve_target(ProfileName::parse("default").unwrap().as_ref(), None, &c, None, None).unwrap();
        assert_eq!((t.server_url.as_str(), t.api_key.as_deref()), ("https://a.example", Some("KEY_A")));
        assert!(!known_profiles(&c).contains("default"));
    }

    #[test]
    fn a_profile_without_a_server_is_an_error_not_localhost() {
        assert!(resolve_target(Some(&name("nourl")), None, &cfg(TWO), None, None).is_err());
    }

    #[test]
    fn a_logged_out_profile_has_its_server_and_no_key() {
        let t = resolve_target(Some(&name("nokey")), None, &cfg(TWO), None, s("ENV")).unwrap();
        assert_eq!((t.server_url.as_str(), t.api_key), ("https://n.example", None));
    }

    #[test]
    fn api_key_flag_with_a_profile_is_refused() {
        assert!(resolve_target(Some(&name("reader")), Some("FLAG"), &cfg(TWO), None, None).is_err());
    }

    // ── default resolution ────────────────────────────────────────────────

    #[test]
    fn default_uses_the_saved_pair() {
        let t = resolve_target(None, None, &cfg(TWO), None, None).unwrap();
        assert_eq!((t.server_url.as_str(), t.api_key.as_deref()), ("https://a.example", Some("KEY_A")));
    }

    #[test]
    fn default_with_the_same_env_url_keeps_the_saved_key_and_says_so_about_the_env_key() {
        let t = resolve_target(None, None, &cfg(TWO), s("https://a.example/"), s("OTHER")).unwrap();
        assert_eq!(t.api_key.as_deref(), Some("KEY_A"));
        assert_eq!(t.notes.len(), 1);
    }

    #[test]
    fn default_never_sends_the_saved_key_to_another_server() {
        let e = resolve_target(None, None, &cfg(TWO), s("https://evil.example"), None).unwrap_err();
        assert!(!format!("{e:#}").contains("KEY_A"));
    }

    #[test]
    fn default_with_another_env_server_uses_the_env_pair_whole() {
        let t = resolve_target(None, None, &cfg(TWO), s("https://b.example"), s("ENV_B")).unwrap();
        assert_eq!((t.server_url.as_str(), t.api_key.as_deref()), ("https://b.example", Some("ENV_B")));
    }

    #[test]
    fn a_saved_key_without_a_saved_url_belongs_to_localhost_only() {
        let c = cfg(r#"{"api_key":"KEY_L"}"#);
        assert_eq!(resolve_target(None, None, &c, None, None).unwrap().server_url, DEFAULT_SERVER_URL);
        assert!(resolve_target(None, None, &c, s("https://evil.example"), None).is_err());
    }

    #[test]
    fn without_a_saved_key_the_env_is_used_as_before() {
        let c = cfg(r#"{"server_url":"https://a.example"}"#);
        let t = resolve_target(None, None, &c, s("https://b.example"), s("ENV")).unwrap();
        assert_eq!((t.server_url.as_str(), t.api_key.as_deref()), ("https://b.example", Some("ENV")));
        let t = resolve_target(None, None, &Config::default(), None, None).unwrap();
        assert_eq!((t.server_url.as_str(), t.api_key), (DEFAULT_SERVER_URL, None));
    }

    #[test]
    fn the_api_key_flag_is_an_explicit_choice() {
        let t = resolve_target(None, Some("FLAG"), &cfg(TWO), s("https://b.example"), None).unwrap();
        assert_eq!((t.server_url.as_str(), t.api_key.as_deref()), ("https://b.example", Some("FLAG")));
    }

    #[test]
    fn empty_env_values_count_as_unset() {
        let t = resolve_target(None, None, &cfg(TWO), s(""), s("")).unwrap();
        assert_eq!(t.api_key.as_deref(), Some("KEY_A"));
        assert!(t.notes.is_empty());
    }

    // ── login target ──────────────────────────────────────────────────────

    #[test]
    fn a_new_profile_must_name_its_server() {
        assert!(login_server(Some(&name("editor")), None, None, &cfg(TWO)).is_err());
        assert_eq!(login_server(Some(&name("editor")), Some("https://e.example"), None, &cfg(TWO)).unwrap(), "https://e.example");
    }

    #[test]
    fn a_signed_in_profile_is_never_moved_to_another_server() {
        assert!(login_server(Some(&name("reader")), Some("https://evil.example"), None, &cfg(TWO)).is_err());
        assert_eq!(login_server(Some(&name("reader")), None, None, &cfg(TWO)).unwrap(), "https://r.example");
        assert_eq!(login_server(Some(&name("reader")), Some("https://r.example/"), None, &cfg(TWO)).unwrap(), "https://r.example/");
        // Logged out: the entry may be pointed elsewhere.
        assert_eq!(login_server(Some(&name("nokey")), Some("https://m.example"), None, &cfg(TWO)).unwrap(), "https://m.example");
    }

    // ── file format ───────────────────────────────────────────────────────

    #[test]
    fn a_legacy_file_reads_as_the_default_profile() {
        let c = cfg(r#"{"server_url":"https://a.example","api_key":"KEY_A","corpus_drop_alert_fraction":0.4}"#);
        assert!(c.profiles.is_empty() && c.extra.is_empty());
        assert_eq!(c.corpus_drop_alert_fraction, Some(0.4));
        let out = serde_json::to_string(&c).unwrap();
        assert!(!out.contains("profiles"), "an empty map is not written, so older readers see an unchanged shape");
    }

    #[test]
    fn unknown_fields_survive_a_rewrite_without_doubling_known_ones() {
        let c = cfg(r#"{"server_url":"https://a.example","api_key":"K","corpus_drop_alert_fraction":0.4,
                        "future":{"x":1},"profiles":{"r":{"server_url":"u","api_key":"k","later":true}}}"#);
        let v: serde_json::Value = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(v["future"]["x"], 1);
        assert_eq!(v["profiles"]["r"]["later"], true);
        assert_eq!(v["corpus_drop_alert_fraction"], 0.4);
        assert!(c.extra.keys().all(|k| k == "future"), "{:?}", c.extra.keys().collect::<Vec<_>>());
    }

    #[test]
    fn a_null_profiles_is_empty_and_a_wrong_type_is_an_error() {
        assert!(cfg(r#"{"profiles":null}"#).profiles.is_empty());
        for bad in [r#"{"profiles":[]}"#, r#"{"profiles":"x"}"#, r#"{"profiles":{"r":5}}"#, r#"{"api_key":5}"#, "not json"] {
            assert!(serde_json::from_str::<Config>(bad).is_err(), "{bad}");
        }
    }

    // ── local state and writes ────────────────────────────────────────────

    #[test]
    fn local_state_belongs_to_one_identity() {
        let a = identity_tag("https://a.example", Some("KEY_A"));
        assert_eq!(a, identity_tag("https://a.example/", Some("KEY_A")), "one server, one key: one tag");
        assert_ne!(a, identity_tag("https://a.example", Some("KEY_B")), "another key is another identity");
        assert_ne!(a, identity_tag("https://b.example", Some("KEY_A")), "another server is another identity");
        assert_ne!(a, identity_tag("https://a.example", None));
        assert_eq!(a.len(), 16);
        assert!(a.bytes().all(|b| b.is_ascii_hexdigit()) && !a.contains("KEY"));
        let d = std::path::Path::new("/h/.docbrain");
        assert_eq!(state_path_in(d, &a, "session", ""), d.join(format!("session-{a}")));
        assert_eq!(state_path_in(d, &a, "last_answer", ".json"), d.join(format!("last_answer-{a}.json")));
    }

    #[test]
    fn profile_is_one_flag_accepted_anywhere_and_the_framework_is_its_own() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
        for argv in [
            &["docbrain", "--profile", "reader", "ask", "hi"][..],
            &["docbrain", "ask", "--profile", "reader", "hi"][..],
            &["docbrain", "ask", "hi", "--profile", "reader"][..],
            &["docbrain", "evidence", "export", "--profile", "reader", "-o", "x"][..],
        ] {
            assert_eq!(parse_cli(argv).unwrap().profile.as_deref(), Some("reader"), "{argv:?}");
        }
        let c = parse_cli(["docbrain", "evidence", "export", "--profile", "reader", "--framework", "soc2", "-o", "x"]).unwrap();
        assert_eq!(c.profile.as_deref(), Some("reader"));
        match c.command {
            Commands::Evidence { action: EvidenceAction::Export { framework, .. } } => assert_eq!(framework.as_deref(), Some("soc2")),
            _ => panic!("expected evidence export"),
        }
        // Two identities on one command line is a mistake, never "the last one wins".
        for argv in [
            &["docbrain", "--profile", "reader", "ask", "--profile", "editor", "hi"][..],
            &["docbrain", "--profile", "reader", "evidence", "export", "--profile", "soc2", "-o", "x"][..],
            &["docbrain", "ask", "--profile", "reader", "hi", "--profile", "editor"][..],
            &["docbrain", "--profile", "reader", "admin", "access", "--profile", "editor", "coverage"][..],
        ] {
            assert!(parse_cli(argv).is_err(), "{argv:?}");
        }
        // The same name twice is not a conflict.
        assert_eq!(parse_cli(["docbrain", "--profile", "reader", "ask", "--profile", "reader", "hi"]).unwrap().profile.as_deref(), Some("reader"));
        assert!(parse_cli(["docbrain", "--profile=reader", "ask", "--profile", "editor", "hi"]).is_err());
        // After `--` nothing is a flag: a question may mention --profile.
        assert_eq!(parse_cli(["docbrain", "--profile", "reader", "ask", "--", "--profile"]).unwrap().profile.as_deref(), Some("reader"));
    }

    /// #603: `--docbrain-env` goes anywhere, like `--profile`, and two different files on one
    /// command line are a mistake, never "the last one wins".
    #[test]
    fn docbrain_env_is_global_and_names_one_file() {
        let p = |argv: &[&str]| parse_cli(argv).map(|c| c.docbrain_env.map(|f| f.display().to_string()));
        for argv in [
            &["docbrain", "--docbrain-env", "/a.env", "ask", "hi"][..],
            &["docbrain", "ask", "hi", "--docbrain-env", "/a.env"][..],
            &["docbrain", "--docbrain-env=/a.env", "version"][..],
            &["docbrain", "--docbrain-env", "/a.env", "ask", "--docbrain-env", "/a.env", "hi"][..],
        ] {
            assert_eq!(p(argv).unwrap().as_deref(), Some("/a.env"), "{argv:?}");
        }
        assert_eq!(p(&["docbrain", "ask", "hi"]).unwrap(), None);
        for argv in [
            &["docbrain", "--docbrain-env", "/a.env", "ask", "--docbrain-env", "/b.env", "hi"][..],
            &["docbrain", "--docbrain-env=/a.env", "version", "--docbrain-env=/b.env"][..],
        ] {
            assert!(p(argv).is_err(), "{argv:?}");
        }
        assert_eq!(p(&["docbrain", "--docbrain-env", "/a.env", "ask", "--", "--docbrain-env"]).unwrap().as_deref(), Some("/a.env"));
    }

    #[test]
    fn a_relative_docbrain_env_is_refused_before_it_is_opened() {
        for path in ["a.env", "./a.env", "~/a.env", ""] {
            // SAFETY: a relative path is refused before the environment is touched.
            let err = unsafe { load_docbrain_env(std::path::Path::new(path)) }.unwrap_err().to_string();
            assert!(err.contains("absolute path"), "{path:?}: {err}");
        }
    }

    #[test]
    fn a_default_login_takes_the_server_from_the_flag_then_the_real_environment() {
        assert_eq!(login_server(None, Some("  https://f.example  "), Some("https://e.example".into()), &cfg(TWO)).unwrap(), "https://f.example");
        assert_eq!(login_server(None, None, Some("https://e.example".into()), &cfg(TWO)).unwrap(), "https://e.example");
        assert_eq!(login_server(None, None, None, &cfg(TWO)).unwrap(), "https://a.example");
        assert_eq!(login_server(None, Some("   "), None, &cfg(TWO)).unwrap(), "https://a.example");
        assert_eq!(login_server(Some(&name("editor")), Some(" https://e.example "), None, &cfg(TWO)).unwrap(), "https://e.example");
    }

    #[cfg(unix)]
    #[test]
    fn writes_are_private_atomic_and_leave_no_temp_file() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".docbrain");
        let path = dir.join("config.json");
        write_private(&path, b"one").unwrap();
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        // A world-readable file from an older CLI is replaced by a private one.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_private(&path, b"two").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from("config.json")]);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_config_is_written_through_not_replaced() {
        let home = tempfile::tempdir().unwrap();
        let real = home.path().join("dotfiles-config.json");
        std::fs::write(&real, b"old").unwrap();
        let dir = home.path().join(".docbrain");
        std::fs::create_dir(&dir).unwrap();
        let link = dir.join("config.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        write_private(&link, b"new").unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read(&real).unwrap(), b"new");
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// API response types
// ═══════════════════════════════════════════════════════════════════════════

/// The subset of `POST /api/v1/auth/login`'s response the CLI needs.
///
/// The server names these `api_key` and `key_id` (`docbrain-server`
/// main.rs:525-533); the renames below are what make this parse. It sent those
/// names from the first commit, while this struct asked for `key` and `id`, so
/// email/password login failed in every version with `missing field 'key'`.
/// Pinned by `login_parses_the_payload_the_server_actually_sends`.
///
/// `key_id`, `role`, `user_id` and `expires_at` are deliberately absent: the
/// CLI reads none of them, and an unused required field is a way to break a
/// client for no benefit. Serde ignores unknown fields, so they pass through
/// harmlessly.
#[derive(Deserialize)]
struct LoginResponse {
    #[serde(rename = "api_key")]
    key: String,
}

#[derive(Deserialize, Serialize)]
struct AskResponse {
    answer: String,
    /// Required on the wire in practice (the server always sends an array,
    /// empty or not), but `default` so a payload that omits it entirely —
    /// e.g. a test constructing just `{"answer": ..., "blocks": [...]}`
    /// — still parses instead of hard-erroring on an unrelated field.
    #[serde(default)]
    sources: Vec<SourceResponse>,
    session_id: Option<String>,
    episode_id: Option<String>,
    turn: Option<usize>,
    #[allow(dead_code)]
    intent: Option<String>,
    /// Post-synthesis claim verification. The server sends this and this
    /// struct used to have nowhere to put it, so serde silently dropped it —
    /// `docbrain ask --json` reported "verification absent" on every answer,
    /// on or off, indistinguishable from the verifier being broken. Absent
    /// stays absent (no default substituted): that is how the server marks
    /// "this deployment does not verify" (no source has a file listing, or the
    /// pass is off), distinct from `nothing_checkable` (ran, nothing to check)
    /// and `unavailable` (the listings could not be read), both `checked: 0`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    verification: Option<Verification>,
    /// Premises of fragments this answer drew on that no longer hold. Absent
    /// from the wire when empty (server `skip_serializing_if`), so `default`
    /// here rather than a required field.
    #[serde(default)]
    stale_claims: Vec<StaleClaim>,
    /// The ordered parts a surface renders, warnings first. Absent from older
    /// servers, so `#[serde(default)]` and a fallback to the legacy fields.
    #[serde(default)]
    blocks: Vec<CliBlock>,
    /// Tools the picker wanted for THIS question that the caller has no
    /// credential for. The server has always sent this and the web UI renders
    /// it as a connect banner; the CLI simply dropped it, so a terminal user
    /// got a corpus-only answer with no indication that live data was reachable
    /// and merely unauthorised. The answer text does not cover it: asked for
    /// Slack activity while unconnected, the reply ended "that'd have to come
    /// from Slack directly" — true, and silent about the one action that would
    /// have fixed it.
    #[serde(default)]
    user_unconnected_relevant: Vec<String>,
    /// What the answer path fell back on. The rendered warning arrives via
    /// `blocks`, so a reader is told either way; this is the STRUCTURED form,
    /// for `--json` consumers and scripts that alert on a stage key.
    ///
    /// Added with the field itself rather than after someone notices: the same
    /// omission left `user_unconnected_relevant` populated by the server, typed
    /// by the web client, and absent from `--json` for months.
    #[serde(default)]
    degradations: Vec<CliDegradation>,
    /// Every document the answer's model was given, with the text it was given —
    /// present only when the request set `include_evidence` (`--evidence`).
    /// Absent stays absent: an older server that ignored the flag is told apart
    /// from one that gave the model nothing (an empty list).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    evidence: Option<Vec<CliEvidence>>,
    /// #970: why the server refused this ask before searching anything (`{"gate": …, "rule": …}`).
    /// Kept verbatim for `--json`, or a script could not tell "nothing was checked" from "nothing
    /// on record". Absent stays absent. The reply text says it for a reader, so nothing prints it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refused: Option<serde_json::Value>,
}

/// One entry of `evidence` (#467): mirrors the server's `EvidenceResponse`.
#[derive(Deserialize, Serialize)]
struct CliEvidence {
    document_id: String,
    title: String,
    source_url: String,
    text: String,
    /// A capture's label (#457), as the server sends it; kept verbatim in `--json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    capture: Option<serde_json::Value>,
}

/// One fallback the answer path took, as the CLI receives it.
#[derive(Debug, Deserialize, Serialize)]
struct CliDegradation {
    /// Stable machine-readable stage key (`rerank`, `context_window`).
    #[allow(dead_code)]
    stage: String,
    #[allow(dead_code)]
    detail: String,
    #[allow(dead_code)]
    severity: String,
}

/// The CLI's mirror of the server's `StaleClaim` (see
/// `docbrain_core::premises::health::StaleClaim`): one premise an answer drew
/// on that its source no longer supports.
///
/// Every field the server serialises is carried, in the server's order and
/// with the server's serde attributes, because `--json` re-serialises this
/// struct rather than forwarding the response bytes — anything missing here is
/// dropped from machine-readable output. The struct used to hold `note`
/// alone, on the reasoning that a renderer prints the note verbatim and needs
/// nothing else. That is true of a renderer and false of `--json`: it left a
/// script or an agent with a warning and no way to tell what it rested on.
/// `basis` in particular is the dated evidence behind the break, and
/// `fragment_id`/`document_id` say which note raised it.
///
/// Rendering is unaffected: a reader still sees `note` and only `note`, the
/// one wording the web banner and the MCP shim print too.
///
/// The ids are carried as strings rather than parsed into a UUID type. The
/// CLI does not look inside them or join on them, so parsing could only turn
/// a value the server accepted into a CLI-side error, and a string round-trips
/// the bytes either way.
#[derive(Debug, Clone, Deserialize, Serialize)]
struct StaleClaim {
    /// The fragment that made the claim, when a fragment did. The server omits
    /// whichever id does not apply, so an absent id stays absent here — a
    /// `null` would be a key the server never sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fragment_id: Option<String>,
    /// The ingested document that made the claim, when a document did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    document_id: Option<String>,
    /// The premise expression, verbatim: `<symbol>=<asserted>` or a path.
    expression: String,
    /// What the document asserted, when the expression carries a value.
    ///
    /// No `skip_serializing_if`, deliberately, and the same for `current`: the
    /// server always sends these two keys and writes `null` when there is no
    /// value, so skipping them on the way out would drop a key the server did
    /// send. The two mechanisms are different contracts and both are mirrored
    /// exactly as they arrive.
    asserted: Option<String>,
    /// What the sources say now, when the verdict carries it.
    current: Option<String>,
    /// What this is evidence of, and when it was captured. The server treats
    /// an undated break as unrenderable, so this is always present.
    basis: String,
    /// Renderer-ready line. The one wording every surface prints.
    note: String,
}

/// The CLI's mirror of the server's `Claim` (see
/// `docbrain_core::rag::claim_verifier::Claim`). `verdict` is carried as raw
/// JSON rather than a re-declared enum: the CLI does not branch on it (Law 4
/// — only the verifier's rendered `notes` are printed), so typing out
/// `ClaimVerdict`'s variants here would be a second place to keep in sync
/// with the server for no reader-facing benefit, while a `--json` consumer
/// still gets it byte-for-byte.
#[derive(Debug, Clone, Deserialize, Serialize)]
struct Claim {
    text: String,
    verdict: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    basis: Option<String>,
}

/// The CLI's mirror of the server's `Verification` (see
/// `docbrain_core::rag::claim_verifier::Verification`). `status` is carried
/// as the raw wire string rather than a re-declared enum for the same reason
/// as `Claim::verdict`: nothing here branches on its value, only on whether
/// `notes` is empty, so a status the server adds later still round-trips
/// through `--json` without a CLI release.
#[derive(Debug, Clone, Deserialize, Serialize)]
struct Verification {
    status: String,
    checked: usize,
    #[serde(default)]
    failures: Vec<Claim>,
    #[serde(default)]
    notes: Vec<String>,
}

/// One entry of `sources`. Beyond the fields the terminal rendering reads, it
/// mirrors the server's source entry, in its order and with its
/// omit-when-absent rule, because `--json` re-serialises this struct rather
/// than forwarding the server's bytes: a field missing here is dropped from
/// machine-readable output. That is how a capture's label went missing from
/// `sources` while `evidence` kept it.
#[derive(Deserialize, Serialize)]
#[allow(dead_code)]
struct SourceResponse {
    /// The text of the passage the answer drew on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    content: Option<String>,
    heading: Option<String>,
    score: f32,
    source_url: String,
    title: String,
    /// Phase A — stable document id, cached after an ask so `thumbsdown --source N`
    /// can send it as source_ref.key.
    #[serde(default)]
    document_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    space: Option<String>,
    /// Present only when the server found this document contradicting others.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    contradiction_score: Option<f32>,
    /// When the page was edited after this copy was indexed. Kept as the
    /// server's string: the CLI does not read the time, and a string
    /// round-trips it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_edited_since_index: Option<String>,
    /// A capture's label (who wrote it, what checks it), as the server sends
    /// it; absent for a document. The same shape `evidence` carries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    capture: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct FeedbackResponse {
    status: String,
}

#[derive(Deserialize)]
struct FreshnessReportResponse {
    space: Option<String>,
    summary: FreshnessSummaryResponse,
    documents: Vec<FreshnessDocResponse>,
}

#[derive(Deserialize)]
struct FreshnessSummaryResponse {
    total_docs: usize,
    fresh: usize,
    review: usize,
    stale: usize,
    outdated: usize,
    avg_score: f32,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct FreshnessDocResponse {
    title: String,
    source_url: String,
    total_score: f32,
    time_decay_score: f32,
    engagement_score: f32,
    content_currency_score: f32,
    last_edited_at: Option<String>,
    status: String,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct AnalyticsResponse {
    total_queries: i64,
    unique_users: i64,
    avg_feedback: f32,
    positive_feedback_pct: f32,
    top_queries: Vec<TopQueryResponse>,
    top_intents: Vec<IntentCountResponse>,
    doc_gaps: Vec<DocGapResponse>,
    most_retrieved_docs: Vec<RetrievedDocResponse>,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct TopQueryResponse {
    query_text: String,
    count: i64,
    avg_feedback: f32,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct IntentCountResponse {
    intent: String,
    count: i64,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct DocGapResponse {
    label: String,
    occurrence_count: i64,
    #[allow(dead_code)]
    severity: String,
    #[allow(dead_code)]
    last_seen_at: String,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct RetrievedDocResponse {
    title: String,
    source_url: String,
    retrieval_count: i64,
    avg_feedback: f32,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct AutopilotSummaryResponse {
    total_gaps: i64,
    open_gaps: i64,
    critical_gaps: i64,
    drafts_generated: i64,
    drafts_published: i64,
    last_analysis_at: Option<String>,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct GapClusterResponse {
    id: String,
    label: String,
    /// Nullable on the server (`migrations/014_create_autopilot.sql:8`): a row without one is sent as `null` (#1209).
    #[serde(default)]
    description: Option<String>,
    query_count: i32,
    /// Admin-only on the server: a gap sent to a key below admin has no `sample_queries` at all
    /// (`skip_serializing_if = "Vec::is_empty"`), so it defaults to empty and prints no Samples line (#1207).
    #[serde(default)]
    sample_queries: Vec<String>,
    avg_confidence: f32,
    severity: String,
    status: String,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct DraftResponse {
    id: String,
    cluster_id: Option<String>,
    title: String,
    content: String,
    content_type: String,
    quality_score: Option<f64>,
    status: String,
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum PipelineEvent {
    Started { phase: String, description: String },
    Completed {
        phase: String,
        duration_ms: u64,
        result_count: Option<usize>,
        // #214 — per-tool detail for the live_tools phase, e.g.
        // "jira_rest.search → ok, confluence_rest.search → truncated".
        #[serde(default)]
        detail: Option<String>,
    },
}

// ────────────────────────────────────────────────────────────────────────────────
// Ad-hoc generation response (AG-T10) — mirrors server `GeneratedArtifact`
// (the server's generate endpoint). Plain snake_case, no
// renames on the wire, so a struct match is exact. We deserialize only the
// fields the CLI surfaces; `#[allow(dead_code)]` covers fields kept for shape
// fidelity / future use.
// ────────────────────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct GeneratedArtifactResponse {
    markdown: String,
    doc_type: String,
    #[serde(default)]
    needs_input: Vec<String>,
    #[serde(default)]
    skipped_sources: Vec<SkippedSourceResponse>,
    quality: QualityReportResponse,
    /// Per-section grounding. Not rendered to the user yet, but deserialized so
    /// the response shape stays faithful to the server artifact.
    #[serde(default)]
    #[allow(dead_code)]
    provenance: Vec<ProvenanceEntryResponse>,
    /// FC-T6/T7 — the freshness critic's per-claim verdict (only present when the
    /// critic ran and flagged something). Rendered to stderr like needs_input.
    #[serde(default)]
    freshness: Option<DraftFreshnessResponse>,
    /// B-T6 — the support critic's GROUNDING verdict: claims no source supports
    /// (fabrication) + spurious NEEDS-INPUT. Rendered to stderr like freshness.
    #[serde(default)]
    grounding: Option<GroundingResponse>,
    /// PRINT-ONLY in-place reconcile proposal for a `--target` generation.
    /// Present ONLY when a target was reconciled (target supplied + reconcile
    /// enabled + fetch ok + ≥1 existing-doc flag). Rendered as a per-section diff
    /// on stderr (stdout stays the generated doc, pipe-clean); the patch is NEVER
    /// applied from the CLI — a human re-fetches + applies (`--apply` is a
    /// fast-follow).
    #[serde(default)]
    reconcile_patch: Option<ReconcilePatchResponse>,
    /// The target page's Confluence `version` at fetch time, shown in the
    /// proposal header so a future `--apply` can version-check. Present exactly
    /// when `reconcile_patch` is.
    #[serde(default)]
    reconcile_base_version: Option<i64>,
    /// The CLEAN full merged document for a `--target` update. When present
    /// THIS is what stdout emits (the copy-paste / CI-safe artifact: unchanged
    /// sections byte-exact, updated replaced, new inserted), NOT the fresh
    /// `markdown`. Present ONLY on a `--target` merge run. The change-map glance is
    /// rendered to STDERR; stdout stays the clean merged doc (pipe-clean).
    #[serde(default)]
    merged_markdown: Option<String>,
    /// The structured per-section change manifest (the glance source).
    /// Present exactly when `merged_markdown` is.
    #[serde(default)]
    merge_manifest: Option<MergeManifestResponse>,
    /// The persisted History row id (server-set). Present when the doc was saved.
    #[serde(default)]
    #[allow(dead_code)]
    document_id: Option<String>,
    /// A shareable "view in browser" deep link, SERVER-composed from its own
    /// web-base config + the id (the CLI never composes/hardcodes it). Present only
    /// when the deployment set a web base URL AND the persist succeeded. Printed to
    /// stderr after a successful generate; absent → the CLI prints no link.
    #[serde(default)]
    view_url: Option<String>,
    /// The per-tool COVERAGE manifest for the live-MCP
    /// fan-out that fed this generation. Mirror of `Vec<ToolCoverage>`; serde-default
    /// + an empty Vec when no live fan-out ran (old server / corpus-only generation).
    /// The trust summary derives `searched_tools = coverage.len()` and
    /// `contributed_tools = coverage.filter(status=="hit" && doc_count>0).count()`.
    #[serde(default)]
    coverage: Vec<ToolCoverageResponse>,
    /// Distinct grounding sources (documents/tools/seeds), the breadth
    /// scalar the headline reads. `0` (serde-default) for an ungrounded doc or an
    /// old server that omits the field.
    #[serde(default)]
    distinct_sources: usize,
    /// `true` iff the doc shipped grounded ONLY in live/low-trust data
    /// (useful, NOT authoritative). serde-default `false` for old servers.
    #[serde(default)]
    unverified_live_only: bool,
    /// The per-claim LIVE cross-check verdicts. serde-default empty Vec
    /// when the cross-check did not run (old server / nothing live-verifiable).
    /// MUST be deserialized here or serde silently drops it (AskResponse precedent).
    #[serde(default)]
    cross_check: Vec<ClaimCrossCheckResponse>,
    /// T6 (CLI parity) — the live-dispatch coverage SLI (the server's authoritative
    /// scalar, never recomputed CLI-side). `None` only for an OLD server that omits the
    /// sibling field (serde-default); a current server ALWAYS sends an honest verdict
    /// (a `rate` or an `unavailable` cause). Printed as a one-liner in the summary,
    /// mirroring the web `dispatchRateLabel` tone so generate + History read the same.
    #[serde(default)]
    dispatch_rate: Option<DispatchRateResponse>,
    /// The post-assess review honesty ledger (loud-stale / unverified /
    /// gap counts). serde-default None when the review gate did not run.
    #[serde(default)]
    review: Option<ReviewVerdictResponse>,
}

/// Mirror of the server's `MergeManifest`. Plain
/// snake_case, no renames, so the struct match is exact.
#[derive(Deserialize)]
struct MergeManifestResponse {
    #[serde(default)]
    ops: Vec<MergeOpResponse>,
    #[serde(default)]
    unchanged_count: usize,
    #[serde(default)]
    updated_count: usize,
    #[serde(default)]
    new_count: usize,
    #[serde(default)]
    skipped_count: usize,
    #[serde(default)]
    existing_total: usize,
}

/// Mirror of `MergeOp` (serde tag = "status", lowercase). The CLI renders
/// the heading + status; the full before/after bodies are not echoed in the glance
/// (the merged doc on stdout carries the applied text). `#[allow(dead_code)]`
/// covers the body fields kept for shape fidelity.
#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
#[allow(dead_code)]
enum MergeOpResponse {
    Unchanged { heading: Option<String>, body: String },
    Updated {
        heading: Option<String>,
        #[serde(default)]
        ordinal: usize,
        before: String,
        after: String,
    },
    New { heading: Option<String>, body: String, after_ordinal: usize },
    Skipped { heading: Option<String>, reason: String },
}

/// Mirror of the server's `ReconcilePatch`. Plain
/// snake_case, no renames, so the struct match is exact.
#[derive(Deserialize)]
struct ReconcilePatchResponse {
    #[serde(default)]
    ops: Vec<ReconcileOpResponse>,
    #[serde(default)]
    skipped_ops: Vec<ReconcileSkippedOpResponse>,
}

/// One section the proposal would replace. The CLI renders the heading + reason
/// only (the storage bodies are apply-time detail the human does not need to read
/// in the diff); `#[allow(dead_code)]` covers the storage fields kept for shape
/// fidelity.
#[derive(Deserialize)]
#[allow(dead_code)]
struct ReconcileOpResponse {
    heading_level: u8,
    heading_ordinal: usize,
    anchor_storage: String,
    new_section_storage: String,
    /// DISPLAY-ONLY readable markdown forms of the before/after section. The CLI
    /// diff renders THESE (prose lines) instead of the storage XHTML wall. Serde
    /// `default` so an older server that omits them deserializes (and the diff
    /// falls back to the storage fields when they're empty).
    #[serde(default)]
    anchor_markdown: String,
    #[serde(default)]
    new_section_markdown: String,
    /// The contradicted claim that triggered this section's replacement — the
    /// human-readable "why" the CLI prints.
    reason: String,
    claim_hash: String,
}

/// One section the proposal SKIPPED (routed to human / kept original). Heading +
/// reason are both rendered.
#[derive(Deserialize)]
struct ReconcileSkippedOpResponse {
    #[serde(default)]
    heading: Option<String>,
    reason: String,
}

#[derive(Deserialize)]
struct DraftFreshnessResponse {
    #[serde(default)]
    flags: Vec<DraftFreshnessFlagResponse>,
    #[serde(default)]
    checked_count: usize,
    #[serde(default)]
    unchecked_count: usize,
}

#[derive(Deserialize)]
struct DraftFreshnessFlagResponse {
    claim: String,
    #[serde(default)]
    evidence_cited: Vec<String>,
    #[serde(default)]
    note: Option<String>,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct ProvenanceEntryResponse {
    section: Option<String>,
    #[serde(default)]
    source_ids: Vec<String>,
    /// A-T3 — the subset of `source_ids` from LIVE-TOOL data (not a stored source).
    #[serde(default)]
    live_source_ids: Vec<String>,
}

/// B-T6 — mirror of `support_critic::GroundingReport`. The doc-grounding verdict:
/// claims no source supports (fabrication) + spurious NEEDS-INPUT. Rendered to
/// stderr like the freshness flags.
#[derive(Deserialize)]
struct GroundingResponse {
    #[serde(default)]
    unsupported_claims: Vec<UnsupportedClaimResponse>,
    /// NoFab — ungrounded claims in a PRESERVED section of the user's EXISTING doc
    /// (Mode 2 / `--target`). Left untouched (the user's content), surfaced as a
    /// review-only list. serde-default empty for fresh-doc generation / old server.
    #[serde(default)]
    preexisting_unverified: Vec<UnsupportedClaimResponse>,
    #[serde(default)]
    spurious_needs_input: Vec<String>,
    #[serde(default)]
    checked_count: usize,
    #[serde(default)]
    supported_count: usize,
    /// The CONSERVATIVE verified scalar: ONLY non-quarantined High-tier
    /// supported claims. This (and ONLY this) feeds the "verified N" headline number.
    /// `Option`, NOT serde-default `0`: an old/persisted server that predates the
    /// tier-split OMITS this key, and absent MUST render "verification unavailable",
    /// never a false "0 of N verified" (which would assert all claims were checked and
    /// none reached an authoritative source). `None` = field absent (old server);
    /// `Some(0)` = a real fully-judged pass that found zero High-tier support. The TS
    /// surface already makes this distinction (`number | undefined`); this mirrors it.
    /// NEVER rendered as a number when the report is degraded (see `render_trust_summary`).
    #[serde(default)]
    supported_high_count: Option<usize>,
    /// Total claim-bearing blocks in the doc: the denominator surface the
    /// coverage ratio is measured against. serde-default `0`.
    #[serde(default)]
    total_blocks: usize,
    /// Claims present in the doc but NOT reached by the critic. serde-default
    /// `0`. Deserialized for wire fidelity; the summary derives the unchecked gap from
    /// `total_blocks - checked` (the same remainder), so this field is currently unread.
    #[serde(default)]
    #[allow(dead_code)]
    unchecked_count: usize,
    /// Dependencies unavailable during this grounding pass (LLM down, live
    /// tool failure). NON-EMPTY ⇒ the report is DEGRADED ⇒ verification is UNAVAILABLE
    /// (the headline must NOT emit a verified number). Mirror is loose (raw JSON values)
    /// because the CLI only needs the EMPTY/NON-EMPTY distinction, not the inner shape.
    /// serde-default empty for an old server / a clean pass.
    #[serde(default)]
    degraded: Vec<serde_json::Value>,
}

/// Mirror of the server's `ToolCoverage`: one row of
/// the live-fan-out coverage manifest (tool name, derived status, docs contributed).
/// `status` is deserialized as a plain `String` (the wire is snake_case: "hit",
/// "not_connected", …) rather than mirroring the full enum — the CLI only needs the
/// "hit" comparison, so a loose `String` is robust to future server-side variants
/// without a wire-shape break. `doc_count` serde-defaults to 0.
#[derive(Deserialize)]
struct ToolCoverageResponse {
    /// The tool name. Kept for wire-shape fidelity (and a future per-tool chip
    /// listing); the trust SUMMARY derives only counts, so it is unread today.
    #[allow(dead_code)]
    tool: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    doc_count: usize,
}

/// Mirror of `ClaimCrossCheckDto`: one per-claim LIVE
/// cross-check verdict. serde silently DROPS unknown wire fields, so without this
/// mirror the CLI would lose `cross_check` on deserialize (the AskResponse
/// precedent). `verdict` is `confirmed` | `contradicted` (the stale-flag) |
/// `not_found` (fail-open). Plain snake_case, no renames, so the struct match is exact.
#[derive(Deserialize)]
struct ClaimCrossCheckResponse {
    claim_text: String,
    #[serde(default)]
    verdict: String,
    #[serde(default)]
    reason: Option<String>,
    /// When the check ran (RFC3339). Deserialized for wire fidelity; the summary
    /// derives only the per-verdict counts, so this is unread today.
    #[serde(default)]
    #[allow(dead_code)]
    as_of: Option<String>,
    /// A short live-evidence excerpt. Unread by the summary (kept for fidelity).
    #[serde(default)]
    #[allow(dead_code)]
    evidence: Option<String>,
}

/// T6 (CLI parity) — mirror of the server `DispatchRateWire` (a `#[serde(tag="kind")]`
/// tagged union): the live-dispatch coverage SLI for a generation. A `rate` carries the
/// ATTEMPTED coverage ratio (0.0..=1.0); an `unavailable` carries a snake_case `cause`
/// the CLI maps to a short human label (kept in lockstep with the web
/// `dispatchRateLabel`). serde silently DROPS unknown wire fields, so this mirror is
/// load-bearing — without it the CLI would lose `dispatch_rate` on deserialize (the
/// AskResponse precedent). An unknown `kind` from a newer server → `Unknown` (serde
/// `other`), which the summary renders as a neutral "n/a" rather than a panic.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum DispatchRateResponse {
    Rate { rate: f32 },
    Unavailable { cause: String },
    #[serde(other)]
    Unknown,
}

/// Mirror of `ReviewVerdict`: the post-assess review honesty
/// ledger. Same drop-on-deserialize hazard as `cross_check` above. The CLI renders
/// only the doc-level counts; the per-section ledger rides in `markdown` (the body
/// markers). serde silently ignores unknown wire fields, so the unread `emitted`
/// and `sections` are simply NOT mirrored here (no `#[allow(dead_code)]` ceremony).
#[derive(Deserialize)]
struct ReviewVerdictResponse {
    #[serde(default)]
    loud_stale_count: usize,
    #[serde(default)]
    unverified_count: usize,
    #[serde(default)]
    gap_count: usize,
}

#[derive(Deserialize)]
struct UnsupportedClaimResponse {
    claim: String,
    #[serde(default)]
    heading: Option<String>,
    #[serde(default)]
    note: Option<String>,
}

#[derive(Deserialize)]
struct SkippedSourceResponse {
    label: String,
    reason: String,
}

#[derive(Deserialize)]
struct QualityReportResponse {
    /// `None` when the scorer could not run (server serializes null). Distinct from
    /// a genuine 0 — printed as "unavailable", never a misleading 0.00.
    #[serde(default)]
    score: Option<f64>,
    #[serde(default)]
    violations: Vec<QualityViolationResponse>,
    /// Precomputed by the server (`QualityReport::from_violations`). Drives the
    /// CLI exit code; we trust it rather than recompute from the strings.
    #[serde(default)]
    has_error_severity: bool,
}

#[derive(Deserialize)]
struct QualityViolationResponse {
    rule_name: String,
    severity: String,
    message: String,
}


// ═══════════════════════════════════════════════════════════════════════════
// Session persistence (~/.docbrain/session)
// ═══════════════════════════════════════════════════════════════════════════

fn session_file_path() -> Option<PathBuf> {
    profile_state_path("session", "")
}

fn read_local_session() -> Option<String> {
    let path = session_file_path()?;
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn write_local_session(session_id: &str) {
    if let Some(path) = session_file_path() {
        let _ = write_private(&path, session_id.as_bytes());
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Last-answer cache (~/.docbrain/last_answer.json) — Phase A per-source feedback
// ═══════════════════════════════════════════════════════════════════════════
// Caches the most recent answer's episode_id + the printed sources' stable keys
// so `docbrain thumbsdown --source N` can pin the Nth source as not-relevant.

#[derive(Serialize, Deserialize, Default)]
struct LastAnswer {
    episode_id: Option<String>,
    /// (document_id, title) per printed RAG source, in display order (1-based to
    /// the user). Empty document_id → that source isn't pinnable.
    sources: Vec<(String, String)>,
}

fn last_answer_path() -> Option<PathBuf> {
    profile_state_path("last_answer", ".json")
}

fn write_last_answer(result: &AskResponse) {
    let Some(path) = last_answer_path() else { return };
    let la = LastAnswer {
        episode_id: result.episode_id.clone(),
        sources: result.sources.iter()
            .map(|s| (s.document_id.clone(), s.title.clone()))
            .collect(),
    };
    if let Ok(json) = serde_json::to_string_pretty(&la) {
        let _ = write_private(&path, json.as_bytes());
    }
}

fn read_last_answer() -> Option<LastAnswer> {
    let path = last_answer_path()?;
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

// ═══════════════════════════════════════════════════════════════════════════
// Display helpers
// ═══════════════════════════════════════════════════════════════════════════

fn phase_label(phase: &str) -> &str {
    match phase {
        "understand" => "Understanding",
        "recall"     => "Recalling",
        "search"     => "Searching",
        "live_tools" => "Calling live tools",
        "synthesize" => "Synthesizing",
        "remember"   => "Remembering",
        "cache_hit"  => "Cache hit",
        _            => phase,
    }
}

/// What a step in progress is called, while it is still running.
///
/// The server's own words for THIS step, because the phase label is the same
/// for every step of a phase: a question that calls three connectors sends
/// three steps through one phase, and labelling them all by the phase says
/// nothing about which one is being waited on. The label remains the fallback
/// for a server that sends no words, and remains what the finished step is
/// reported under.
///
/// Kept pure so the wording is testable without a terminal.
fn started_heading<'a>(phase: &'a str, description: &'a str) -> &'a str {
    let described = description.trim();
    if described.is_empty() { phase_label(phase) } else { described }
}

/// One ordered part of a rendered answer, as the server sent it.
///
/// `kind` is a plain String on purpose: a kind this build has never heard of
/// must still render, or the CLI silently drops warnings the day the server
/// adds one. Unknown JSON fields are ignored for the same reason.
///
/// Also `Serialize`: `--json` re-serializes this narrowed struct rather than
/// forwarding the server's bytes, so every field the server sends must be
/// captured here or it is silently dropped from machine-readable output.
/// `severity` is carried for exactly that reason even though no CLI code path
/// renders it — a consumer of `--json` is entitled to what the server sent.
#[derive(Debug, Clone, Deserialize, Serialize)]
struct CliBlock {
    kind: String,
    #[serde(default)]
    text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    severity: Option<String>,
}

/// The renderable text of a block, whatever its kind, with a warning painted
/// so it cannot be missed.
///
/// Deliberately does NOT match on `kind`: the server decides what the reader
/// needs to see, so a client that recognised only today's kinds would drop
/// tomorrow's warnings silently. That property is pinned by
/// `an_unknown_block_kind_still_prints_its_text` here and again at the
/// composition site, because a `filter` by kind would be written there.
///
/// The stale-claim warning is the single most important line an answer can
/// carry — it says the reasoning below rests on a fact that is no longer true.
/// It was printed as plain text, visually identical to the prose around it, so
/// in a real terminal it disappeared into the answer. Found by looking at a
/// recorded frame: the warning was there and read like a sentence.
///
/// Orange `38;5;208` is the colour this warning has always used. Law 4 still
/// holds: the server's text is rendered verbatim and the CLI adds no words,
/// only emphasis.
///
/// `degraded` is painted the same way. It carries the cut-turn warning — the
/// ask deadline stopping the turn, in retrieval or in the synthesis the loop
/// finishes with — and a truncated answer that looks exactly like a complete
/// one is the failure this whole change exists to prevent. (The loop stopping
/// on a repeated tool call is recorded at `info`: a plain line the server
/// places after the answer, never painted.)
///
/// Colour is gated by the caller via `stdout_colour_enabled`, so a pipe, a
/// `NO_COLOR` environment or `TERM=dumb` gets the plain text unchanged.
fn block_text_coloured(block: &CliBlock, colour: bool) -> Option<String> {
    if block.text.is_empty() {
        return None;
    }
    // Paint on SEVERITY, not on kind. `kind` carries ORDER — "show this before
    // the answer it qualifies" — and three block types now serialize as
    // "warning" for that reason: `stale`, `unconnected` and `memory`. Only the
    // first says the reasoning below rests on a fact that is no longer true.
    // Painting on the kind painted all three, and the memory block rides on
    // most answers (recall is scoped to the user, so `-n` does not clear it),
    // which would have made orange ordinary and the one line that must not be
    // missed ordinary with it.
    // `degraded` joins `stale` for the same reason: it says the answer below is
    // not the answer that would have been given — a turn cut at its wall-clock
    // limit, a reranker that fell back to keyword scores. A cut answer and a
    // whole one are otherwise identical bytes in a terminal. It is still the one
    // other severity that means "read this differently"; `memory` and
    // `unconnected` remain plain. A loop that stopped early is NOT one of these:
    // that note is recorded at `info` and prints plain, after the answer.
    if colour && matches!(block.severity.as_deref(), Some("stale") | Some("degraded")) {
        return Some(format!("\x1b[38;5;208m{}\x1b[0m", block.text));
    }
    Some(block.text.clone())
}

/// The whole answer, rendered from its blocks in the server's order. `None`
/// when the server sent no blocks (an older server), so the caller falls back
/// to the legacy `answer` + `stale_claims` rendering.
fn render_blocks(result: &AskResponse) -> Option<String> {
    if result.blocks.is_empty() {
        return None;
    }
    let colour = stdout_colour_enabled();
    let parts: Vec<String> = result
        .blocks
        .iter()
        .filter_map(|b| block_text_coloured(b, colour))
        .collect();
    Some(parts.join("\n\n"))
}

/// The verifier's own sentences, if it ran and had something to say.
///
/// `None` covers every silent case on purpose: `result.verification` absent
/// (this deployment does not verify) and present with empty `notes` (ran and
/// nothing checkable, every checkable claim held, or `unavailable`: the
/// listings could not be read) print exactly the same way — nothing.
/// Verification is not part of `blocks` (the server keeps it a separate
/// field; see `docbrain_core::rag::blocks::warning_blocks`'s doc
/// comment), so this runs unconditionally rather than only in the legacy
/// branch the way `stale_claims` does.
fn verification_notes(result: &AskResponse) -> Option<&[String]> {
    let notes = &result.verification.as_ref()?.notes;
    if notes.is_empty() {
        None
    } else {
        Some(notes)
    }
}

/// The answer as a server that sends no `blocks` is rendered: each stale
/// claim's own line, verbatim and warnings first, then the answer.
///
/// Split out of `print_response` so a test can read exactly what a terminal
/// would see; the bytes are the ones this path has always written. One line
/// per claim and nothing else — a claim carries `expression`, `basis` and the
/// rest for machine-readable output, but a reader gets the server's single
/// rendered sentence, the same wording the web banner and the MCP shim print.
fn render_legacy(result: &AskResponse) -> String {
    let mut out = String::new();
    for claim in &result.stale_claims {
        out.push_str(&claim.note);
        out.push('\n');
    }
    if !result.stale_claims.is_empty() {
        out.push('\n');
    }
    out.push_str(&result.answer);
    out
}

fn print_response(result: &AskResponse, verbose: bool) {
    // The verifier's notes are already renderer-ready sentences (same
    // contract as `stale_claims.note`) and belong before the answer they
    // qualify.
    if let Some(notes) = verification_notes(result) {
        for note in notes {
            println!("{note}");
        }
        println!();
    }
    // Blocks carry the server's placement decision, warning first — a
    // terminal is append-only, so the CLI can no longer decide where a
    // warning goes relative to the answer (law 4: renders the server's text
    // verbatim, no surface composes its own sentence from the parts).
    match render_blocks(result) {
        Some(text) => println!("{text}"),
        None => {
            // Older server: no blocks on the wire. Render the legacy fields,
            // warnings first, exactly as before.
            println!("{}", render_legacy(result));
        }
    }
    print_response_metadata(result, verbose);
}

/// Whether ANSI colour may be written to **stdout**.
///
/// stdout carries the answer, so a redirected or piped answer must be plain
/// text: escape codes there are the same scriptability problem as the progress
/// spinner was, just quieter. `NO_COLOR` (set to any value, per
/// no-color.org) and `TERM=dumb` both suppress colour even on a terminal.
fn stdout_colour_enabled() -> bool {
    use std::io::IsTerminal;
    if std::env::var_os("NO_COLOR").is_some() {
        return false;
    }
    if std::env::var("TERM").map(|t| t == "dumb").unwrap_or(false) {
        return false;
    }
    std::io::stdout().is_terminal()
}

/// One numbered source line. No age tag (#412, step 1): the tag that ended
/// this line was the source's freshness band, which is not a reason to doubt
/// it.
fn source_line(i: usize, source: &SourceResponse) -> String {
    let section = match &source.heading {
        Some(h) => format!(" > {}", h),
        None => String::new(),
    };
    format!("  [{}] {}{} (score: {:.2})", i + 1, source.title, section, source.score)
}

fn print_sources(result: &AskResponse) {
    if result.sources.is_empty() {
        return;
    }
    println!("
---");
    println!("Sources:");
    // 1-based numbering so `docbrain thumbsdown --source N` lines up with the
    // list the user sees. Index counts EVERY source in display order (matching
    // the last-answer cache), even visually-deduped URLs, so N stays stable.
    for (i, source) in result.sources.iter().enumerate() {
        println!("{}", source_line(i, source));
        println!("      {}", source.source_url);
    }
}

fn print_verbose_ids(result: &AskResponse) {
    if let Some(ref sid) = result.session_id {
        println!("  Session: {}", sid);
    }
    if let Some(ref eid) = result.episode_id {
        println!("  Episode: {}", eid);
    }
}

fn print_response_metadata(result: &AskResponse, verbose: bool) {
    print_sources(result);
    // Phase A — cache this answer's episode + source keys for `thumbsdown --source N`.
    write_last_answer(result);

    if let Some(ref sid) = result.session_id {
        write_local_session(sid);
    }

    let turn_label = match result.turn {
        Some(n) => format!("[turn {}]", n),
        None => String::new(),
    };

    println!("
  {}  Feedback: docbrain thumbsup | docbrain thumbsdown", turn_label);

    if verbose {
        print_verbose_ids(result);
    }

    println!();
}

/// How to render transient pipeline progress.
///
/// Progress is UI, not data. It used to be printed to stdout with
/// unconditional ANSI — cyan markers plus `\r\x1b[2K` in-place rewrites — so
/// it shared a stream with the answer and the two interleaved, splitting the
/// answer mid-word. It survived `NO_COLOR=1`, `TERM=dumb`, and stdout being a
/// file, which made `docbrain ask` unusable from a script or an agent.
///
/// Progress now goes to stderr in every mode; this type only decides how much
/// of it, and whether escapes are allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProgressStyle {
    /// Interactive terminal: coloured, rewritten in place.
    Animated,
    /// Not a terminal, or colour suppressed: one plain line per phase, no
    /// escapes, nothing rewritten.
    Plain,
    /// Machine-readable output requested: no progress at all.
    Silent,
}

impl ProgressStyle {
    /// Decide the style from the request and the environment.
    ///
    /// Kept pure so the policy is testable without a terminal; the caller
    /// supplies the environment probes.
    fn decide(json: bool, no_color: bool, term_dumb: bool, stderr_is_tty: bool) -> Self {
        if json {
            // The caller asked for data on stdout and is parsing it. Progress
            // would be noise even on stderr.
            return ProgressStyle::Silent;
        }
        if !stderr_is_tty || no_color || term_dumb {
            return ProgressStyle::Plain;
        }
        ProgressStyle::Animated
    }

    /// Read the environment and decide. `NO_COLOR` is honoured per the
    /// no-color.org convention: set at all, to any value, means no escapes.
    fn from_env(json: bool) -> Self {
        use std::io::IsTerminal;
        let no_color = std::env::var_os("NO_COLOR").is_some();
        let term_dumb = std::env::var("TERM").map(|t| t == "dumb").unwrap_or(false);
        Self::decide(json, no_color, term_dumb, std::io::stderr().is_terminal())
    }
}

fn display_phase_event(event: &PipelineEvent, phase_count: &mut u32, style: ProgressStyle) {
    if style == ProgressStyle::Silent {
        return;
    }
    // Progress is UI: stderr, never stdout. stdout carries the answer.
    let mut err = std::io::stderr();
    match event {
        PipelineEvent::Started { phase, description } => {
            *phase_count += 1;
            if style == ProgressStyle::Animated {
                let _ = write!(
                    err,
                    "  \x1b[36m◆\x1b[0m {}...",
                    started_heading(phase, description),
                );
                let _ = err.flush();
            }
            // Plain style says nothing on Started — without in-place rewriting
            // a start line would just be superseded by the Completed line.
        }
        PipelineEvent::Completed { phase, duration_ms, result_count, detail } => {
            // For live_tools, the per-tool detail ("jira_rest.search → ok") is
            // the useful payload; prefer it over a bare result count.
            let info = match (phase.as_str(), detail) {
                ("live_tools", Some(d)) if !d.is_empty() => format!(" — {}", d),
                _ => match result_count {
                    Some(n) => format!(", {} results", n),
                    None    => String::new(),
                },
            };
            match style {
                ProgressStyle::Animated => {
                    let _ = writeln!(
                        err,
                        "\r\x1b[2K  \x1b[32m✓\x1b[0m {} \x1b[2m({}ms{})\x1b[0m",
                        phase_label(phase),
                        duration_ms,
                        info
                    );
                }
                ProgressStyle::Plain => {
                    let _ = writeln!(
                        err,
                        "  {} ({}ms{})",
                        phase_label(phase), duration_ms, info
                    );
                }
                ProgressStyle::Silent => {}
            }
            let _ = err.flush();
        }
    }
}

/// How long to wait for the browser half of the dance.
///
/// The state token the URL carries lives for ten minutes (`STATE_TTL_SECONDS`,
/// docbrain-oauth `dance.rs`), so a wait longer than that would outlive the thing it is
/// waiting for and report a timeout for a flow that had already expired.
const CONNECT_WAIT: std::time::Duration = std::time::Duration::from_secs(600);

/// How often to ask. Three seconds is under the threshold where a person starts wondering
/// whether it noticed, and 200 cheap calls over ten minutes is nothing next to the dance.
const CONNECT_POLL: std::time::Duration = std::time::Duration::from_secs(3);

/// What a poll means for the wait.
#[derive(Debug, PartialEq, Eq)]
enum ConnectWait {
    /// A grant was written after we started. The dance completed.
    Connected,
    /// Keep waiting.
    Pending,
    /// We cannot tell — an older server, or one that does not report when a grant was
    /// written. Stop polling rather than spinning on a signal that will never arrive.
    Unknowable,
}

/// One poll of a source's connection: its status, and when the grant behind it was
/// last written.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Connection {
    status: Option<String>,
    /// `refreshed_at` — the moment a dance completed or a refresh replaced the token.
    written_at: Option<String>,
}

/// The decision, separated from the IO so it can be tested without a server or a clock.
///
/// It waits for EVIDENCE OF THE EVENT, not for a state. Waiting for `status == "active"`
/// looked right and was not: a source that is already connected is still `active` a second
/// later, so a re-authorisation — the common case, and the one the owner ran — could never
/// be confirmed, and the command refused to wait at all. `refreshed_at` moves when the
/// callback writes a grant, so one rule now covers a first connect and a re-connect with
/// no special case between them.
fn connect_wait_state(before: &Connection, now: &Connection) -> ConnectWait {
    let Some(now_written) = now.written_at.as_deref() else {
        return ConnectWait::Unknowable;
    };
    let wrote_since_we_started = match before.written_at.as_deref() {
        // Never connected before: any grant at all is the one we are waiting for.
        None => true,
        Some(then) => now_written != then,
    };
    if wrote_since_we_started && now.status.as_deref() == Some("active") {
        ConnectWait::Connected
    } else {
        ConnectWait::Pending
    }
}

/// This user's connection for one source: status, and when its grant was last written.
async fn connection_of(
    client: &reqwest::Client,
    server_url: &str,
    api_key: &str,
    source: &str,
) -> Connection {
    let Ok(response) = client
        .get(format!("{}/api/v1/oauth/mcp/manifests", server_url))
        .header("Authorization", format!("Bearer {}", api_key))
        .send()
        .await
    else {
        return Connection::default();
    };
    if !response.status().is_success() {
        return Connection::default();
    }
    let Ok(rows) = response.json::<serde_json::Value>().await else {
        return Connection::default();
    };
    let row = rows
        .as_array()
        .and_then(|rs| rs.iter().find(|r| r["manifest_id"].as_str() == Some(source)));
    Connection {
        status: row.and_then(|r| r["status"].as_str().map(str::to_string)),
        written_at: row.and_then(|r| r["connected_at"].as_str().map(str::to_string)),
    }
}

/// Render the connectable sources as the reader will see them.
///
/// Separated from the fetch so the wording and the ordering can be tested without a
/// server. Sorted by id: two runs a second apart must read identically, and a list whose
/// order follows a server's iteration is one nobody can scan twice.
fn render_source_list(rows: &[(String, String, String)]) -> String {
    // Sorted HERE rather than by the caller: the guarantee belongs to the thing that
    // renders, or it is a property nobody tests and the next caller forgets.
    let mut rows: Vec<&(String, String, String)> = rows.iter().collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    let rows = &rows[..];
    if rows.is_empty() {
        return "This deployment has no sources that can be connected from here.\n\
                An administrator adds them; `docbrain version` names the instance you are \
                talking to."
            .to_string();
    }
    let id_width = rows.iter().map(|(id, _, _)| id.len()).max().unwrap_or(0);
    let name_width = rows.iter().map(|(_, name, _)| name.len()).max().unwrap_or(0);
    let mut out = String::from("Sources you can connect:\n\n");
    for (id, name, status) in rows.iter().copied() {
        out.push_str(&format!(
            "  {id:<id_width$}  {name:<name_width$}  {}\n",
            human_status(status)
        ));
    }
    out.push_str("\nConnect one with:  docbrain connect <id>");
    out
}

/// The server's enum in the words the rest of the product uses. `needs_reconnect` is a
/// wire value, and nobody should have to read one.
fn human_status(status: &str) -> &str {
    match status {
        "active" => "connected",
        "needs_reconnect" => "needs reconnecting",
        "not_connected" => "not connected",
        other => other,
    }
}

/// What can be connected here, with each source's state for this caller.
///
/// `docbrain connect` with no argument. The warning before an ask already names the id of
/// a source that BROKE — "Fix: docbrain connect <id>" — so the reconnect path
/// needs no discovery. This covers the other one: a source never connected is silent by
/// design (a fault is worth saying, a choice is not), so without this there is no way to
/// learn from a terminal that it exists.
async fn handle_connect_list(server_url: &str, api_key: &str) -> Result<()> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()?;
    let response = client
        .get(format!("{}/api/v1/oauth/mcp/manifests", server_url))
        .header("Authorization", format!("Bearer {}", api_key))
        .send()
        .await?;
    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        anyhow::bail!("Could not list sources ({}): {}", status, body.trim());
    }
    let rows: serde_json::Value = response.json().await?;
    let mut list: Vec<(String, String, String)> = rows
        .as_array()
        .map(|rs| {
            rs.iter()
                .filter_map(|r| {
                    Some((
                        r["manifest_id"].as_str()?.to_string(),
                        r["display_name"].as_str().unwrap_or_default().to_string(),
                        r["status"].as_str().unwrap_or("unknown").to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    println!("{}", render_source_list(&list));
    Ok(())
}


/// Start an OAuth connect for one source, print the URL, and WAIT for the dance to finish.
///
/// It waited for nothing until 2026-09-16: it printed a URL and told the reader to run
/// another command afterwards to find out whether it had worked. The owner compared it
/// with `gh auth login` and `aws sso login`, which block and then confirm, and he was
/// right — learning the outcome in the terminal you are already in is the whole ergonomics
/// of the thing.
///
/// The wait is bounded by the state token's own lifetime, and Ctrl-C costs nothing: the
/// browser half stays valid, because the callback lands on the server rather than here.
async fn handle_connect(server_url: &str, source: &str, api_key: &str) -> Result<()> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()?;

    // Captured BEFORE the dance so the wait can tell a NEW grant from the one already
    // there — which is what lets a re-authorisation be confirmed like any other.
    let before = connection_of(&client, server_url, api_key, source).await;

    let response = client
        .post(format!("{}/api/v1/oauth/mcp/init/{}", server_url, source))
        .header("Authorization", format!("Bearer {}", api_key))
        .json(&serde_json::json!({}))
        .send()
        .await?;

    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        // The server's own words. A client that paraphrases a 403 into "connection
        // failed" costs the reader the one sentence that says why.
        anyhow::bail!("Could not start a connect for '{}' ({}): {}", source, status, body.trim());
    }

    let parsed: serde_json::Value = serde_json::from_str(&body)
        .map_err(|e| anyhow::anyhow!("unreadable response from the server: {e}"))?;
    let url = parsed["authorize_url"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("the server did not return an authorize_url"))?;

    println!("Open this to connect {}:\n\n  {}\n", source, url);

    println!("Waiting for you to finish in the browser… (Ctrl-C is safe; the link stays valid)");
    let deadline = std::time::Instant::now() + CONNECT_WAIT;
    while std::time::Instant::now() < deadline {
        tokio::time::sleep(CONNECT_POLL).await;
        let now = connection_of(&client, server_url, api_key, source).await;
        match connect_wait_state(&before, &now) {
            ConnectWait::Connected => {
                println!("Connected. {} is available to answers again.", source);
                return Ok(());
            }
            ConnectWait::Pending => {}
            ConnectWait::Unknowable => {
                println!(
                    "This server doesn't report when a grant was written, so I can't confirm \
                     it from here. Finish in the browser, then run `docbrain version`."
                );
                return Ok(());
            }
        }
    }

    anyhow::bail!(
        "Timed out after 10 minutes — the authorize link has expired too. Run \
         `docbrain connect {}` again."
    , source)
}

// ═══════════════════════════════════════════════════════════════════════════
// Which instance is answering
// ═══════════════════════════════════════════════════════════════════════════

/// How long the instance check may take before it is abandoned. Short, because it runs
/// before every `ask`: the check exists to stop a wrong answer being trusted, and a check
/// that delays a right answer would be paid for on every question.
const INSTANCE_CHECK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// Ask the server which instance it is and how many documents it holds.
///
/// `None` when the question cannot be answered — no key, an older server, an unreachable
/// one. Never an error: this is a check on the answer, not the answer.
async fn observe_instance(
    client: &reqwest::Client,
    server_url: &str,
    api_key: Option<&str>,
) -> Option<instance_check::Observed> {
    let key = api_key?;
    let resp = client
        .get(format!("{}/api/v1/instance", server_url))
        .header("Authorization", format!("Bearer {}", key))
        // Per-request, because this runs on the `ask` path and `ask`'s client has no
        // timeout of its own: a check on the answer must never be able to hold up the
        // answer. An instance that cannot say who it is within this bound is treated
        // exactly like an older server — silence, not a warning, and no answer delayed.
        .timeout(INSTANCE_CHECK_TIMEOUT)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body: serde_json::Value = resp.json().await.ok()?;
    Some(instance_check::Observed {
        install_id: body["install_id"].as_str().map(|s| s.to_string()),
        documents: body["documents"].as_i64()?,
        // The server words each sentence; the client only decides where to put it. A
        // server that does not send the field at all (an older one) yields none, and the
        // caller prints nothing — silence is the healthy state and an old server must not
        // look unhealthy.
        unavailable: body["unavailable"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter_map(|r| {
                        let label = r["label"].as_str()?;
                        let effect = r["effect"].as_str()?;
                        // The server states the fact; the action is this binary's to
                        // offer, and only one it actually has. The server used to send
                        // `docbrain connect slack` before that subcommand existed, and a
                        // reader who runs a command that does not exist trusts the next
                        // warning less.
                        let source = r["source"].as_str().unwrap_or_default();
                        let reader_can_fix = r["scope"].as_str() == Some("you");
                        Some(if reader_can_fix && !source.is_empty() {
                            format!("{label} — {effect}. Fix: docbrain connect {source}")
                        } else {
                            format!("{label} — {effect}.")
                        })
                    })
                    .collect()
            })
            .unwrap_or_default(),
    })
}

/// Compare against what this client last saw at this URL, say so if it changed, and record
/// the new observation. On stderr, so it reaches a reader of `--json` output too without
/// entering the document they are parsing.
fn report_instance_change(server_url: &str, observed: &instance_check::Observed) {
    let threshold = instance_check::drop_fraction(read_config().corpus_drop_alert_fraction);
    if let Some(change) =
        instance_check::compare(instance_check::last_seen(server_url).as_ref(), observed, threshold)
    {
        eprintln!("\x1b[33m⚠ {}\x1b[0m", change.message());
    }
    instance_check::record(server_url, observed);
}

#[cfg(test)]
mod finding_out_what_to_connect {
    //! `docbrain connect` with no argument tells you the ids.
    //!
    //! The pre-ask warning already names the id of a source that BROKE
    //! ("Fix: docbrain connect <id>"), so a reconnect needs no discovery. The
    //! gap is the other case: a source never connected is deliberately silent — a fault is
    //! worth saying, a choice is not — so from a terminal there was no way to learn it
    //! exists. Asking someone to open the web console to read an id back into their shell
    //! is the kind of thing that makes a CLI the second-best way to use a product.

    use super::render_source_list;

    fn rows() -> Vec<(String, String, String)> {
        vec![
            ("zulip".into(), "Zulip".into(), "not_connected".into()),
            ("acme_gateway".into(), "ACME Gateway".into(), "active".into()),
            ("jira".into(), "Jira".into(), "needs_reconnect".into()),
        ]
    }

    #[test]
    fn every_id_is_shown_because_the_id_is_what_the_command_takes() {
        let out = render_source_list(&rows());
        for id in ["acme_gateway", "jira", "zulip"] {
            assert!(out.contains(id), "`{id}` is missing, and it is what the reader must type:\n{out}");
        }
    }

    #[test]
    fn the_state_is_in_words_not_wire_values() {
        let out = render_source_list(&rows());
        assert!(out.contains("needs reconnecting"), "{out}");
        assert!(!out.contains("needs_reconnect"), "a wire value reached the reader:\n{out}");
        assert!(out.contains("connected"));
    }

    #[test]
    fn the_order_is_stable_so_the_list_can_be_scanned_twice() {
        // Sorted by id, not by whatever order the server happened to return.
        let out = render_source_list(&rows());
        let a = out.find("acme_gateway").unwrap();
        let j = out.find("jira").unwrap();
        let z = out.find("zulip").unwrap();
        assert!(a < j && j < z, "not in id order:\n{out}");
    }

    #[test]
    fn it_says_how_to_use_what_it_just_listed() {
        assert!(render_source_list(&rows()).contains("docbrain connect <id>"));
    }

    #[test]
    fn a_deployment_with_nothing_to_connect_says_so_plainly() {
        // Not an empty list with a header, which reads as a failure to load.
        let out = render_source_list(&[]);
        assert!(out.contains("no sources"), "{out}");
        assert!(!out.contains("Sources you can connect:"), "an empty header is a broken page:\n{out}");
    }
}

#[cfg(test)]
mod the_connect_wait {
    //! What the wait may and may not call a success.
    //!
    //! `docbrain connect` printed a URL and returned. It now waits — and the interesting
    //! part is not the waiting, it is WHICH SIGNAL it waits on.
    //!
    //! The first version waited for `status == "active"` and therefore could not confirm a
    //! re-authorisation at all: a connected source is still `active` a second later, so
    //! the command refused to wait whenever the source was already connected. The owner
    //! ran exactly that and got no wait. The signal is now `refreshed_at` — the moment a
    //! grant was WRITTEN — which is evidence of the event rather than of the state, and
    //! covers a first connect and a re-connect with one rule.

    use super::{connect_wait_state, ConnectWait, Connection};

    fn conn(status: &str, written_at: Option<&str>) -> Connection {
        Connection {
            status: Some(status.to_string()),
            written_at: written_at.map(str::to_string),
        }
    }

    #[test]
    fn a_first_connect_is_confirmed() {
        let before = Connection { status: Some("not_connected".into()), written_at: None };
        let now = conn("active", Some("2026-09-16T18:00:00Z"));
        assert_eq!(connect_wait_state(&before, &now), ConnectWait::Connected);
    }

    #[test]
    fn a_re_authorisation_of_an_already_connected_source_is_confirmed_too() {
        // The case the owner ran. The old rule saw "active" before and after and refused
        // to wait; this one sees that the grant was rewritten.
        let before = conn("active", Some("2026-09-16T17:00:00Z"));
        let now = conn("active", Some("2026-09-16T18:00:00Z"));
        assert_eq!(connect_wait_state(&before, &now), ConnectWait::Connected);
    }

    #[test]
    fn an_untouched_connection_is_never_reported_as_connected() {
        // The false pass this guards: the grant is the same one that was there before the
        // browser was opened. Saying "Connected." for it is a success message for
        // something nobody did — the same shape as a health check that cannot fail.
        let before = conn("active", Some("2026-09-16T17:00:00Z"));
        let now = conn("active", Some("2026-09-16T17:00:00Z"));
        assert_eq!(connect_wait_state(&before, &now), ConnectWait::Pending);
    }

    #[test]
    fn a_rewritten_grant_that_is_not_active_keeps_waiting() {
        // A revoked or scope-drifted token can be rewritten and still be unusable. The
        // dance is done when the grant is BOTH new and usable.
        let before = conn("needs_reconnect", Some("2026-09-16T17:00:00Z"));
        let now = conn("needs_reconnect", Some("2026-09-16T18:00:00Z"));
        assert_eq!(connect_wait_state(&before, &now), ConnectWait::Pending);
    }

    #[test]
    fn a_source_still_waiting_keeps_the_wait_going() {
        let before = Connection { status: Some("not_connected".into()), written_at: None };
        for state in ["needs_reconnect", "not_connected"] {
            let now = Connection { status: Some(state.into()), written_at: None };
            assert_eq!(connect_wait_state(&before, &now), ConnectWait::Unknowable, "{state}");
        }
    }

    #[test]
    fn a_server_that_cannot_report_the_moment_stops_the_wait() {
        // An older server has no `connected_at`. Ten minutes of polling would end in a
        // timeout that blames the reader for a dance they completed correctly.
        let before = conn("not_connected", None);
        let now = Connection { status: Some("active".into()), written_at: None };
        assert_eq!(connect_wait_state(&before, &now), ConnectWait::Unknowable);
    }

    #[test]
    fn the_wait_cannot_outlive_the_link_it_is_waiting_on() {
        // The state token lives ten minutes (docbrain-oauth dance.rs STATE_TTL_SECONDS).
        // A longer wait would report a timeout for a link that expired minutes earlier.
        assert_eq!(super::CONNECT_WAIT.as_secs(), 600);
        assert!(super::CONNECT_POLL.as_secs() <= 5, "a poll nobody notices");
    }
}

#[cfg(test)]
mod a_command_we_print_is_a_command_we_have {
    //! Every command this binary prints as a fix exists in this binary.
    //!
    //! The server used to send the sentence whole, ending in `Fix: docbrain connect
    //! slack`, and that subcommand did not exist. Nothing failed: the string was true
    //! JSON, the tests were green, and the first person to follow the instruction would
    //! have got `unrecognized subcommand`. The owner caught it by reading it — "this reads
    //! like docbrain cli has a connect subcommand" — which is not a control anyone should
    //! rely on twice.
    //!
    //! Introspecting clap rather than comparing against a hand-kept list: a list of
    //! commands beside the commands is a second copy waiting to drift, and drift is the
    //! whole defect.

    use clap::CommandFactory;

    fn subcommands() -> Vec<String> {
        super::Cli::command()
            .get_subcommands()
            .map(|c| c.get_name().to_string())
            .collect()
    }

    /// The commands this binary can put in front of a reader as an instruction.
    const OFFERED_AS_FIXES: &[&str] = &["connect", "login", "version"];

    #[test]
    fn every_command_offered_as_a_fix_exists() {
        let have = subcommands();
        assert!(
            have.len() > 5,
            "clap introspection returned {have:?}; if it stops seeing the commands this              test passes whatever is printed"
        );
        for offered in OFFERED_AS_FIXES {
            assert!(
                have.iter().any(|c| c == offered),
                "this binary prints `docbrain {offered}` as a fix and has no such                  subcommand. Known: {have:?}"
            );
        }
    }

    #[test]
    fn the_fix_line_names_the_subcommand_it_claims() {
        // The exact string the renderer builds, checked against clap rather than against
        // the author's memory of what exists.
        let line = format!("Slack — answers won't include Slack. Fix: docbrain connect slack");
        let cmd = line
            .split("Fix: docbrain ")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .expect("the renderer's fix line names a command");
        assert!(
            subcommands().iter().any(|c| c == cmd),
            "the renderer offers `docbrain {cmd}`, which this binary does not have"
        );
    }
}

#[cfg(test)]
mod what_an_answer_cannot_use {
    //! The client renders the server's sentences and invents none of its own.
    //!
    //! Every surface — this CLI, the IDE through MCP, Slack, the console — prints the
    //! same sentence for the same fact. A client that composes its own wording gives one
    //! deployment three vocabularies for "Slack needs reconnecting", and a reader who
    //! learns one of them is lost on the next surface.

    use super::*;
    use std::net::TcpListener;

    /// A server that answers `/api/v1/instance` with exactly `body`.
    fn server_returning(body: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            for stream in listener.incoming().take(1) {
                let Ok(mut stream) = stream else { continue };
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
            }
        });
        format!("http://{}", addr)
    }

    #[tokio::test]
    async fn a_healthy_deployment_produces_no_lines_at_all() {
        // The silence rule: an empty list is the healthy state, and nothing is printed for
        // it. No "all connectors OK" — a line that appears on every answer is a line
        // people stop reading, including the day it says something.
        let url = server_returning(r#"{"install_id":"i","documents":10}"#);
        let observed = observe_instance(&reqwest::Client::new(), &url, Some("k")).await.unwrap();
        assert!(observed.unavailable.is_empty());
    }

    #[tokio::test]
    async fn a_dead_connector_is_one_line_naming_the_loss_and_the_fix() {
        let url = server_returning(
            r#"{"install_id":"i","documents":10,"unavailable":[
                 {"source":"slack","label":"Slack","state":"needs_reconnect","scope":"you",
                  "effect":"answers won't include Slack",
                  "fix":{"cli":"docbrain connect slack","url":"/integrations?connect=slack"}}]}"#,
        );
        let observed = observe_instance(&reqwest::Client::new(), &url, Some("k")).await.unwrap();
        assert_eq!(observed.unavailable.len(), 1);
        let line = &observed.unavailable[0];
        assert!(line.contains("Slack"), "{line}");
        assert!(line.contains("won't include"), "the loss is not named: {line}");
        assert!(line.contains("docbrain connect slack"), "no runnable fix: {line}");
        assert!(!line.contains('\n'), "one line, not a paragraph: {line}");
    }

    #[tokio::test]
    async fn something_only_an_admin_can_fix_offers_no_command() {
        // Telling a reader to run something they cannot is worse than telling them
        // nothing: they try it, it fails, and the next warning gets ignored.
        let url = server_returning(
            r#"{"install_id":"i","documents":10,"unavailable":[
                 {"source":"jira_rest","label":"Jira","state":"probe_failing","scope":"deployment",
                  "effect":"answers won't include Jira; an administrator has to fix it",
                  "fix":{"url":"/admin/sources/tools"}}]}"#,
        );
        let observed = observe_instance(&reqwest::Client::new(), &url, Some("k")).await.unwrap();
        let line = &observed.unavailable[0];
        assert!(line.contains("administrator"), "{line}");
        assert!(!line.contains("Fix:"), "a command was offered for something they cannot run: {line}");
    }

    #[tokio::test]
    async fn an_older_server_that_does_not_send_the_field_is_silent_not_broken() {
        // The field is absent, not empty. A client that treated absence as a fault would
        // make every older deployment look unhealthy the day this shipped.
        let url = server_returning(r#"{"install_id":"i","documents":10}"#);
        let observed = observe_instance(&reqwest::Client::new(), &url, Some("k")).await.unwrap();
        assert!(observed.unavailable.is_empty());
    }

    #[tokio::test]
    async fn a_row_the_client_cannot_read_is_skipped_rather_than_half_printed() {
        // A malformed entry must not produce "— . Fix:" in front of someone's answer.
        let url = server_returning(
            r#"{"install_id":"i","documents":10,"unavailable":[
                 {"source":"broken"},
                 {"source":"slack","label":"Slack","state":"needs_reconnect","scope":"you",
                  "effect":"answers won't include Slack","fix":{"cli":"docbrain connect slack"}}]}"#,
        );
        let observed = observe_instance(&reqwest::Client::new(), &url, Some("k")).await.unwrap();
        assert_eq!(observed.unavailable.len(), 1, "the unreadable row should be dropped whole");
        assert!(observed.unavailable[0].contains("Slack"));
    }
}

#[cfg(test)]
mod the_instance_check_never_holds_up_an_answer {
    use super::*;
    use std::net::TcpListener;

    /// A server that accepts the connection and then says nothing — the failure mode a
    /// status code cannot express, and the one that would otherwise hang `ask` forever,
    /// because `ask`'s HTTP client carries no timeout of its own.
    fn a_server_that_never_answers() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        std::thread::spawn(move || {
            // Hold every accepted connection open for longer than the check may wait.
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept() {
                held.push(stream);
                std::thread::sleep(std::time::Duration::from_secs(30));
            }
        });
        format!("http://{}", addr)
    }

    #[tokio::test]
    async fn a_hung_instance_endpoint_gives_up_instead_of_blocking_the_question() {
        let url = a_server_that_never_answers();
        // Deliberately the client `ask` uses: no timeout configured on it at all.
        let client = reqwest::Client::new();

        // The outer bound is the test's own, so that a check which is NOT bounded fails in
        // seconds with a readable message rather than hanging the suite forever — a test
        // that can only fail by never finishing is a test nobody will wait for.
        let outcome = tokio::time::timeout(
            INSTANCE_CHECK_TIMEOUT * 3,
            observe_instance(&client, &url, Some("db_sk_irrelevant")),
        )
        .await;

        match outcome {
            Ok(observed) => {
                assert!(observed.is_none(), "a server that never answered must yield no observation")
            }
            Err(_) => panic!(
                "the instance check was still waiting after {:?}: it is not bounded by its own \
                 timeout, so a hung server would hold up every question",
                INSTANCE_CHECK_TIMEOUT * 3
            ),
        }
    }

    #[tokio::test]
    async fn an_older_server_without_the_route_is_silence_not_a_warning() {
        // 404 is what every server built before this endpoint returns. It must read as
        // "cannot check", never as "the instance changed" — a new CLI must not make a
        // working older deployment look broken.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });

        let client = reqwest::Client::new();
        let observed =
            observe_instance(&client, &format!("http://{}", addr), Some("db_sk_irrelevant")).await;
        assert!(observed.is_none(), "a 404 must produce no observation to compare or record");
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// version
// ═══════════════════════════════════════════════════════════════════════════

async fn show_version(server_url: &str, api_key: Option<&str>) -> Result<()> {
    println!("docbrain CLI  {}", env!("CARGO_PKG_VERSION"));
    println!("Server        {}", server_url);

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()?;

    match client.get(format!("{}/api/v1/config", server_url)).send().await {
        Ok(resp) if resp.status().is_success() => {
            if let Ok(body) = resp.json::<serde_json::Value>().await {
                if let Some(v) = body["version"].as_str() {
                    println!("Server version  {}", v);
                }
            }
        }
        Ok(resp) => {
            println!("Server version  (unreachable — HTTP {})", resp.status());
        }
        Err(_) => {
            println!("Server version  (unreachable — is the server running?)");
        }
    }

    // The URL above names the host; it cannot tell one corpus from another behind the
    // same host. `install_id` is minted once per database and the document count is the
    // corpus's own size, so a restored dump, a re-seeded stack or an empty database is
    // visible here instead of arriving as a confident answer from somewhere else.
    print!("Instance      ");
    if api_key.is_none() {
        println!("(needs an API key — run `docbrain login`)");
        return Ok(());
    }
    match observe_instance(&client, server_url, api_key).await {
        Some(observed) => {
            println!(
                "{}  ({} documents)",
                observed.install_id.as_deref().unwrap_or("(not yet minted)"),
                observed.documents,
            );
            // A number on its own catches nothing — nobody remembers yesterday's count.
            // The comparison against what this client last saw at this URL is the check.
            report_instance_change(server_url, &observed);
        }
        None => println!("(unavailable — an older server, or the key was refused)"),
    }

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// main
// ═══════════════════════════════════════════════════════════════════════════

// docbrain-env:begin
/// Who may set each of DocBrain's own variables from a `--docbrain-env` file (#603, owner
/// ruling 2026-10-24: an allow-list). A named file may set a variable only where this table
/// says so; any other variable in the file, DocBrain's or not, refuses the whole file. The
/// server, the key and the profile choose who the CLI is, so the CLI takes them only from the
/// shell, its flags and its saved sign-ins; the callback host decides where the one-time login
/// code goes, so the CLI takes it only from the shell too. The connector's file exists to hold
/// its key and server. A test in each crate fails when the binary reads a `DOCBRAIN_` variable that this
/// table does not list, or when the table lets a binary's file set one it never reads.
const DOCBRAIN_VARIABLES: &[(&str, &[Binary])] = &[
    ("DOCBRAIN_API_KEY", &[Binary::Connector]),
    ("DOCBRAIN_SERVER_URL", &[Binary::Connector]),
    ("DOCBRAIN_PROFILE", &[]),
    ("DOCBRAIN_CORPUS_DROP_ALERT", &[Binary::Cli]),
    ("DOCBRAIN_GENERATE_TIMEOUT_SECS", &[Binary::Cli]),
    ("DOCBRAIN_CLI_CALLBACK_HOST", &[]),
];

/// The two binaries that read a `--docbrain-env` file.
#[derive(Clone, Copy, PartialEq)]
enum Binary {
    Cli,
    Connector,
}

/// Whether `this` binary's `--docbrain-env` file may set `name`, spelled exactly.
fn file_may_set(name: &str, this: Binary) -> bool {
    DOCBRAIN_VARIABLES.iter().any(|(n, who)| *n == name && who.contains(&this))
}

/// The variables `this` binary's file may set, as the refusal names them.
fn file_may_set_list(this: Binary) -> String {
    DOCBRAIN_VARIABLES.iter().filter(|(_, who)| who.contains(&this)).map(|(n, _)| *n).collect::<Vec<_>>().join(", ")
}
// docbrain-env:end

/// Load the variables in the file `--docbrain-env` names, and nothing else (#603).
///
/// No `.env` is read on its own: one in the directory a command runs in, or in any parent (a
/// cloned repository), could set a proxy or CA variable and read the key or a `login`
/// password off the wire. Only an absolute path is accepted, so a literal relative path in a
/// script or an alias cannot pick up whatever file the current directory holds. The whole file
/// is read and every name checked before any variable is set: the file may set only DocBrain's
/// own variables the CLI reads, never the server, the key or the profile (`DOCBRAIN_VARIABLES`),
/// and anything else refuses it whole. Variables already set to a non-empty value win over the
/// file. No message shows the path, a value or a line.
///
/// # Safety
///
/// Writes the process environment: call it only while the process has one thread (before the
/// async runtime starts), so that no other thread reads or writes the environment meanwhile.
unsafe fn load_docbrain_env(path: &std::path::Path) -> Result<()> {
    if !path.is_absolute() {
        anyhow::bail!(
            "--docbrain-env needs an absolute path: the path given is relative, and a relative path would be read from whatever directory the command runs in"
        );
    }
    let read_error = |e| {
        let why = match e {
            dotenvy::Error::Io(io) => io.to_string(),
            dotenvy::Error::LineParse(..) => "a line is not NAME=value (the line is not shown: it may hold a secret)".to_string(),
            _ => "it could not be loaded".to_string(),
        };
        anyhow::anyhow!("cannot read the --docbrain-env file: {why}")
    };
    let bytes = std::fs::read(path).map_err(|e| anyhow::anyhow!("cannot read the --docbrain-env file: {e}"))?;
    // A byte-order mark (Windows editors, PowerShell) is not part of the first name.
    let text = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    // The parser replaces `$NAME` and `${NAME}` with another variable from the environment (the
    // shell's key, say), so an allowed name could carry it: no `$` at all.
    if text.contains(&b'$') {
        anyhow::bail!("the --docbrain-env file holds a $, which would read another variable into it; a --docbrain-env file may not (the line is not shown)");
    }
    let mut vars = Vec::new();
    for item in dotenvy::from_read_iter(text) {
        vars.push(item.map_err(read_error)?);
    }
    let mut refused: Vec<&str> = vars.iter().map(|(name, _)| name.as_str()).filter(|n| !file_may_set(n, Binary::Cli)).collect();
    refused.sort_unstable();
    refused.dedup();
    if !refused.is_empty() {
        anyhow::bail!(
            "the --docbrain-env file sets {}; a --docbrain-env file may set only DocBrain's own variables that the CLI reads: {} (the server, the key and the profile come from the shell, --api-key, --profile or docbrain login)",
            refused.join(", "),
            file_may_set_list(Binary::Cli)
        );
    }
    if vars.iter().any(|(_, value)| value.contains('\0')) {
        anyhow::bail!("cannot read the --docbrain-env file: a value holds a NUL byte (the value is not shown)");
    }
    for (name, value) in vars {
        // An empty value counts as unset, as it does for the identity variables.
        if std::env::var_os(&name).is_none_or(|v| v.is_empty()) {
            // SAFETY: the caller guarantees this process has one thread (see `# Safety`).
            unsafe { std::env::set_var(name, value) };
        }
    }
    Ok(())
}

/// Options Node acts on itself (in the npm wrapper, before this binary runs). Not CLI options;
/// named in the refusal so the reader is pointed at `--docbrain-env`.
const NODE_READS: [&str; 4] =
    ["--env-file", "--env-file-if-exists", "--experimental-config-file", "--experimental-default-config-file"];

/// Print a command-line error without any value that was typed, then exit as clap would (#603):
/// a key typed in the wrong place (a stray argument, a flag's value, a mistyped command, a value
/// glued onto a flag's name) must not reach a terminal or CI log. Help and version print as usual.
fn exit_without_values(e: clap::Error, argv: &[std::ffi::OsString]) -> ! {
    use clap::error::ErrorKind;
    if matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand) {
        e.exit();
    }
    let mut text = without_typed_values(&e.render().to_string(), argv);
    let node_reads = argv.iter().skip(1).any(|a| {
        let a = a.to_string_lossy();
        NODE_READS.iter().any(|f| a == *f || a.starts_with(&format!("{f}=")))
    });
    if node_reads {
        text.push_str("\nNode reads --env-file itself; the CLI's file option is --docbrain-env.\n");
    }
    eprint!("{text}");
    std::process::exit(knowledge::usage_exit(argv).unwrap_or_else(|| e.exit_code()));
}

/// Every word of a command line that is not a value: the flags (long and short, with clap's own
/// help and version flags) and the command names.
fn command_line_names() -> std::collections::HashSet<String> {
    fn walk(cmd: &clap::Command, out: &mut std::collections::HashSet<String>) {
        for arg in cmd.get_arguments() {
            out.extend(arg.get_long_and_visible_aliases().into_iter().flatten().map(|l| format!("--{l}")));
            out.extend(arg.get_short_and_visible_aliases().into_iter().flatten().map(|c| format!("-{c}")));
        }
        for sub in cmd.get_subcommands() {
            out.insert(sub.get_name().to_string());
            out.extend(sub.get_all_aliases().map(str::to_string));
            walk(sub, out);
        }
    }
    let mut out: std::collections::HashSet<String> =
        ["--help", "-h", "--version", "-V", "--", "help"].into_iter().map(str::to_string).collect();
    walk(&<Cli as clap::CommandFactory>::command(), &mut out);
    out
}

/// clap's rendered error with nothing typed left in it but flag and command names (#603, R4-F1).
///
/// Every argument that is not exactly a flag or command name counts as a value, and so does the
/// part after `=`. clap quotes most of what it echoes, but its tips print whole arguments
/// unquoted ("to pass '<arg>' as a value, use '-- <arg>'"), so a tip survives only when it names
/// nothing but real flags and commands ("a similar argument exists: '--api-key'"). Each value is
/// then replaced wherever it still appears: quoted always, and anywhere at all from four
/// characters up, which no key is shorter than; a shorter word would also hit clap's own text.
fn without_typed_values(rendered: &str, argv: &[std::ffi::OsString]) -> String {
    let names = command_line_names();
    let mut values: Vec<String> = Vec::new();
    for a in argv.iter().skip(1) {
        let a = a.to_string_lossy().into_owned();
        if names.contains(&a) {
            continue;
        }
        if a.starts_with('-')
            && let Some((_, value)) = a.split_once('=')
        {
            values.push(value.to_string());
        }
        values.push(a);
    }
    values.retain(|v| !v.is_empty());
    values.sort_by_key(|v| std::cmp::Reverse(v.len()));
    values.dedup();

    let names_only = |line: &str| {
        line.contains("similar") && line.split('\'').skip(1).step_by(2).all(|quoted| names.contains(quoted))
    };
    let mut text: String = rendered
        .split_inclusive('\n')
        .filter(|line| !line.trim_start().starts_with("tip:") || names_only(line))
        .collect();
    for value in values.iter().filter(|v| v.chars().count() >= 4) {
        text = text.replace(value.as_str(), "<not shown>");
    }
    for value in &values {
        text = text.replace(&format!("'{value}'"), "'<not shown>'");
    }
    text
}

#[cfg(test)]
mod command_line_error_tests {
    use super::without_typed_values;

    fn argv(args: &[&str]) -> Vec<std::ffi::OsString> {
        std::iter::once("docbrain").chain(args.iter().copied()).map(Into::into).collect()
    }

    /// A tip that echoes an argument goes, even when the argument is too short for the
    /// anywhere-replacement: "-- qz" is not quoted.
    #[test]
    fn a_tip_that_echoes_an_argument_is_dropped() {
        let rendered = "error: unexpected argument 'qz' found\n\n  tip: to pass 'qz' as a value, use '-- qz'\n\nUsage: docbrain ask <QUESTION>\n";
        let text = without_typed_values(rendered, &argv(&["ask", "hi", "qz"]));
        assert!(!text.contains("qz"), "{text}");
        assert!(!text.contains("tip:"), "{text}");
        assert!(text.contains("Usage: docbrain ask <QUESTION>"), "a command name is not a value: {text}");
    }

    /// A value clap prints without quotes, in a message no tip rule knows, is still replaced.
    #[test]
    fn a_value_printed_without_quotes_is_still_replaced() {
        let rendered = "error: invalid value for '--max-regen-rounds <N>': SYNTHVALUE is not a number\n";
        let text = without_typed_values(rendered, &argv(&["generate", "x", "--max-regen-rounds", "SYNTHVALUE"]));
        assert!(!text.contains("SYNTHVALUE"), "{text}");
        assert!(text.contains("'--max-regen-rounds <N>'"), "{text}");
    }

    /// The tip that names the real flag a typo was close to stays: it names nothing typed.
    #[test]
    fn a_tip_naming_only_real_flags_stays() {
        let rendered = "error: unexpected argument '--api-kye' found\n\n  tip: a similar argument exists: '--api-key'\n";
        let text = without_typed_values(rendered, &argv(&["ask", "hi", "--api-kye"]));
        assert!(text.contains("tip: a similar argument exists: '--api-key'"), "{text}");
        assert!(!text.contains("--api-kye"), "{text}");
    }

    /// Flag names typed are not values: the reader needs them to fix the command.
    #[test]
    fn the_flags_typed_stay_named() {
        let rendered = "error: the argument '--api-key <KEY>' cannot be used with '--profile <NAME>'\n";
        let text = without_typed_values(rendered, &argv(&["--api-key", "SYNTHVALUE", "--profile", "reader", "ask", "hi"]));
        assert_eq!(text, rendered);
    }

    /// The value after `=` is a value even when the flag is real.
    #[test]
    fn the_value_after_an_equals_sign_is_a_value() {
        let rendered = "error: unexpected value 'k1' for '--json' found; no more were expected\n";
        let text = without_typed_values(rendered, &argv(&["ask", "hi", "--json=k1"]));
        assert!(!text.contains("k1") && text.contains("'--json'"), "{text}");
    }
}

/// The address an SSO login listens on and gives the server as its callback (#603, owner ruling
/// 2026-10-24): `DOCBRAIN_CLI_CALLBACK_HOST` from the shell (a `--docbrain-env` file may not set
/// it), and only as a bare loopback IP literal such as `127.0.0.1` or `::1`; otherwise
/// `127.0.0.1`. Anything else is refused, unshown, before the login starts: a host name, a port, a
/// path or a query would send the browser, and the code it carries, somewhere this CLI does not
/// listen.
fn login_callback_ip() -> Result<std::net::IpAddr> {
    let default = std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
    match std::env::var("DOCBRAIN_CLI_CALLBACK_HOST") {
        Err(_) => Ok(default),
        Ok(v) if v.is_empty() => Ok(default),
        Ok(v) => match v.parse::<std::net::IpAddr>() {
            Ok(ip) if ip.is_loopback() => Ok(ip),
            _ => anyhow::bail!(
                "DOCBRAIN_CLI_CALLBACK_HOST must be a loopback IP address such as 127.0.0.1 or ::1, with nothing else (the value set is not shown)"
            ),
        },
    }
}

/// The capture, the command line and the `--docbrain-env` file are handled here, before the async
/// runtime starts: loading the file writes the process environment, which is only sound while
/// the process has one thread.
fn main() -> Result<()> {
    // Read before the `--docbrain-env` file is loaded: no file picks the identity or the server a
    // password goes to.
    let shell = SHELL_ENV.get_or_init(|| ShellIdentityEnv {
        server_url: std::env::var("DOCBRAIN_SERVER_URL").ok(),
        api_key: std::env::var("DOCBRAIN_API_KEY").ok(),
        profile: std::env::var("DOCBRAIN_PROFILE").ok(),
    });

    let argv: Vec<std::ffi::OsString> = std::env::args_os().collect();
    let cli = parse_cli(argv.clone()).unwrap_or_else(|e| exit_without_values(e, &argv));

    // The `.knowledge/` commands are offline: they run before any file, sign-in or server is read. `context` reads
    // the sign-in only in a checkout that names a repository, to ask for the team's decisions (#522).
    let command = match cli.command {
        Commands::Record { .. } => std::process::exit(knowledge::run_record_removed()),
        Commands::Context(args) => {
            // Owned, so the edit hook reads the sign-in inside its one second, on the thread that asks (#1107).
            let (profile, api_key) = (cli.profile.clone(), cli.api_key.clone());
            let target = move || context_target(profile.as_deref(), api_key.as_deref(), shell);
            std::process::exit(knowledge::run_context(args, target).code())
        }
        Commands::Status(args) => std::process::exit(knowledge::run_status(args).code()),
        other => other,
    };
    let cli = Cli { command, ..cli };

    // After the capture above (and the file may not set those three anyway), and before anything
    // else reads the environment: the HTTP clients read the proxy variables when they are built.
    // No `.env` is read unless named here (#603).
    if let Some(path) = cli.docbrain_env.as_deref() {
        // SAFETY: the async runtime has not started; this process has one thread.
        unsafe { load_docbrain_env(path) }?;
    }

    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("start the async runtime")?
        .block_on(run(cli, shell))
}

async fn run(cli: Cli, shell: &'static ShellIdentityEnv) -> Result<()> {
    let profile = select_profile(cli.profile.as_deref(), shell.profile.clone())?;

    // Resolve the server and key once, as one pair. A failure (unknown profile, a saved key
    // for another server) stops only the commands that would use the pair: login and logout
    // resolve their own, and the offline commands need neither.
    let target = read_config_strict().and_then(|cfg| {
        resolve_target(
            profile.as_ref(),
            cli.api_key.as_deref(),
            &cfg,
            shell.server_url.clone(),
            shell.api_key.clone(),
        )
    });
    let uses_target = !matches!(
        &cli.command,
        Commands::Login { .. }
            | Commands::Logout
            | Commands::Evidence {
                action: EvidenceAction::Verify { .. } | EvidenceAction::Why { .. } | EvidenceAction::Tables { .. }
            }
            | Commands::Health { action: HealthAction::Validate { schema: Some(_), .. } }
    );
    let (server_url, api_key) = match target {
        Ok(t) => {
            if uses_target {
                for n in &t.notes {
                    eprintln!("  {n}");
                }
            }
            let _ = ACTIVE_IDENTITY.set(identity_tag(&t.server_url, t.api_key.as_deref()));
            // Local state from CLIs before identity-keyed files: no longer read, and it could
            // hold a conversation id readable by other users. Removed once, best effort.
            if let Some(dir) = dirs::home_dir().map(|h| h.join(".docbrain")) {
                let _ = std::fs::remove_file(dir.join("session"));
                let _ = std::fs::remove_file(dir.join("last_answer.json"));
            }
            (t.server_url, t.api_key)
        }
        // `version` is what people run to find out what is wrong: it still answers.
        Err(e) if matches!(cli.command, Commands::Version) => {
            println!("docbrain CLI  {}", env!("CARGO_PKG_VERSION"));
            eprintln!("  server not resolved: {e:#}");
            return Ok(());
        }
        // `evidence export --profile` used to name the compliance framework; it now selects a
        // sign-in like everywhere else. Say so, so an old command line explains itself.
        Err(e) if uses_target
            && cli.profile.is_some()
            && e.to_string().starts_with("unknown profile")
            && matches!(cli.command, Commands::Evidence { action: EvidenceAction::Export { .. } }) =>
        {
            return Err(e.context(
                "--profile selects a sign-in; the compliance framework of `evidence export` is --framework",
            ));
        }
        Err(e) if uses_target => return Err(e),
        Err(_) => (String::new(), None),
    };

    match cli.command {
        Commands::Record { .. } | Commands::Context(_) | Commands::Status(_) => {
            anyhow::bail!("the .knowledge/ commands run before the server is resolved")
        }
        Commands::Login { server, email, github, gitlab, oidc } => {
            let p = profile.as_ref();
            // Held for the whole login, taken before any credential is sent: if the config
            // cannot be locked (read-only or unsupported), stop before the server issues a key
            // that could then be saved nowhere.
            let _lock = lock_config()?;
            let server_url = login_server(p, server.as_deref(), shell.server_url.clone(), &read_config_strict()?)?;
            if github {
                handle_oauth_login(&server_url, "github", p).await?;
            } else if gitlab {
                handle_oauth_login(&server_url, "gitlab", p).await?;
            } else if oidc {
                handle_oauth_login(&server_url, "oidc", p).await?;
            } else {
                handle_login(&server_url, email.as_deref(), p).await?;
            }
        }
        Commands::Logout => {
            handle_logout(profile.as_ref()).await?;
        }
        Commands::Token { action } => {
            let key = api_key.ok_or_else(|| anyhow::anyhow!(
                "API key required. Run `docbrain login` or set DOCBRAIN_API_KEY."
            ))?;
            handle_token(&server_url, action, &key).await?;
        }
        Commands::Ask { question, cont, session, new: _, verbose, json, tools, docs_only, evidence } => {
            let session = session_for_ask(session.as_deref(), cont, read_local_session);
            ask(&server_url, &question, session.as_deref(), verbose, json || evidence, tools_off(tools, docs_only), evidence, api_key.as_deref()).await?;
        }
        Commands::Sources { question, space, file, top_k, json } => {
            let key = api_key.ok_or_else(|| anyhow::anyhow!(
                "API key required. Run `docbrain login` or set DOCBRAIN_API_KEY."
            ))?;
            // `git` runs to read the checkout: off the async workers.
            let files = if file.is_empty() {
                None
            } else {
                Some(tokio::task::spawn_blocking(move || sources::files(&file)).await.context("read the checkout")??)
            };
            sources::run(&server_url, &key, &question, &space, files, top_k, json).await?;
        }
        Commands::Health { action } => match action {
            HealthAction::Findings { state, format } => {
                // Resolved BEFORE the key is required: a caller who asked for
                // something the server cannot answer should be told that, not
                // told to log in first and then told it.
                let request = findings_request(format, state.as_deref())?;
                let key = api_key.ok_or_else(|| anyhow::anyhow!(
                    "API key required. Run `docbrain login` or set DOCBRAIN_API_KEY."
                ))?;
                health_findings(&server_url, &key, request).await?;
            }
            // Deliberately before any key or server lookup: validating a file
            // is the one thing in this CLI that needs nothing but the file.
            HealthAction::KfSchema => {
                let key = api_key.clone().ok_or_else(|| anyhow::anyhow!(
                    "API key required to fetch the schema. Run `docbrain login`."
                ))?;
                println!("{}", fetch_kf_schema(&server_url, &key).await?);
            }
            HealthAction::Validate { file, schema } => {
                let text = std::fs::read_to_string(&file)
                    .map_err(|e| anyhow::anyhow!("cannot read the file to validate: {e}"))?;
                // A schema on disk needs no server and no key — that is the CI case. Only
                // the absence of one sends us to the network.
                let schema_json = match &schema {
                    Some(path) => std::fs::read_to_string(path)
                        .map_err(|e| anyhow::anyhow!("cannot read the --schema file: {e}"))?,
                    None => {
                        let key = api_key.clone().ok_or_else(|| anyhow::anyhow!(
                            "No --schema given and no API key to fetch one with.\n\
                             Either pass a schema file (`--schema kf.json`) or run \
                             `docbrain login` so it can be fetched from the server."
                        ))?;
                        fetch_kf_schema(&server_url, &key).await?
                    }
                };
                match validate_kf_file_contents(&text, &schema_json) {
                    Ok(n) => println!("valid: {n} kf/1 finding(s)"),
                    Err(violations) => {
                        for v in &violations {
                            eprintln!("{v}");
                        }
                        anyhow::bail!("{} violation(s)", violations.len());
                    }
                }
            }
        },
        Commands::TraceQuery { question, json } => {
            let key = api_key.ok_or_else(|| anyhow::anyhow!(
                "API key required. Run `docbrain login` or set DOCBRAIN_API_KEY."
            ))?;
            trace_query(&server_url, &question, json, &key).await?;
        }
        Commands::ThumbsUp { episode_id } => {
            submit_quick_feedback(&server_url, episode_id.as_deref(), 1, api_key.as_deref()).await?;
        }
        Commands::ThumbsDown { episode_id, source } => {
            match source {
                Some(n) => submit_source_feedback(&server_url, episode_id.as_deref(), n, api_key.as_deref()).await?,
                None => submit_quick_feedback(&server_url, episode_id.as_deref(), -1, api_key.as_deref()).await?,
            }
        }
        Commands::Feedback { episode_id, rating } => {
            submit_feedback(&server_url, &episode_id, &rating, api_key.as_deref()).await?;
        }
        Commands::Freshness { space } => {
            show_freshness(&server_url, space.as_deref(), api_key.as_deref()).await?;
        }
        Commands::Incident { description } => {
            let desc = match description {
                Some(d) => d,
                None => {
                    eprint!("Describe the incident: ");
                    std::io::stdout().flush().ok();
                    let mut buf = String::new();
                    std::io::stdin().read_line(&mut buf)?;
                    let trimmed = buf.trim().to_string();
                    if trimmed.is_empty() {
                        anyhow::bail!("Incident description cannot be empty");
                    }
                    trimmed
                }
            };
            ask_incident(&server_url, &desc, api_key.as_deref()).await?;
        }
        Commands::Generate {
            ask,
            sources,
            source_urls,
            stdin,
            target,
            template,
            doc_type,
            space,
            out,
            force,
            no_enrich,
            allow_violations,
            max_regen_rounds,
        } => {
            // Editor auth required (the endpoint is editor+; CI keys qualify).
            let key = api_key.ok_or_else(|| anyhow::anyhow!(
                "API key required. Run `docbrain login` or set DOCBRAIN_API_KEY."
            ))?;
            handle_generate(
                &server_url,
                &key,
                &ask,
                &sources,
                &source_urls,
                stdin,
                target.as_deref(),
                template.as_deref(),
                doc_type.as_deref(),
                space.as_deref(),
                out.as_deref(),
                force,
                no_enrich,
                allow_violations,
                max_regen_rounds,
            )
            .await?;
        }
        Commands::CheckClaims { diff, json, warn_only, repo } => {
            // Never returns — it is a policy exit, like `generate`'s.
            check_claims(&server_url, &diff, json, warn_only, repo.as_deref(), api_key.as_deref()).await?;
        }
        Commands::Analytics { days } => {
            show_analytics(&server_url, days, api_key.as_deref()).await?;
        }
        Commands::Autopilot { action } => {
            handle_autopilot(&server_url, action, api_key.as_deref()).await?;
        }
        Commands::Ci { action } => {
            let key = api_key.ok_or_else(|| anyhow::anyhow!(
                "API key required. Run `docbrain login` or set DOCBRAIN_API_KEY."
            ))?;
            handle_ci(&server_url, action, &key).await?;
        }
        Commands::Evidence { action } => {
            // Offline subcommands (verify/why/tables) take NO api key and NO
            // server URL — only `export` uses them (resolved inside the
            // handler). Verify/Why/Tables set their own process exit code via
            // `std::process::exit`, so control does not return from them.
            handle_evidence(action, &server_url, api_key.as_deref()).await?;
        }
        Commands::Admin { action } => {
            let key = api_key.ok_or_else(|| anyhow::anyhow!(
                "API key required. Run `docbrain login` or set DOCBRAIN_API_KEY."
            ))?;
            handle_admin(&server_url, action, &key).await?;
        }
        Commands::License { action } => {
            let key = api_key.ok_or_else(|| anyhow::anyhow!(
                "API key required. Run `docbrain login` or set DOCBRAIN_API_KEY."
            ))?;
            handle_license(&server_url, action, &key).await?;
        }
        Commands::Connect { source } => {
            let key = api_key.ok_or_else(|| anyhow::anyhow!(
                "API key required. Run `docbrain login` or set DOCBRAIN_API_KEY."
            ))?;
            match source {
                Some(s) => handle_connect(&server_url, &s, &key).await?,
                // No argument is not an error: it is how someone finds out what the ids
                // are. A CLI that demands an exact id it never shows you is a CLI you use
                // by opening the web console first.
                None => handle_connect_list(&server_url, &key).await?,
            }
        }
        Commands::Version => {
            show_version(&server_url, api_key.as_deref()).await?;
        }
    }

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// Auth commands
// ═══════════════════════════════════════════════════════════════════════════

/// The server a login signs in to. The default sign-in keeps its order: `--server` →
/// DOCBRAIN_SERVER_URL → saved → localhost. A named profile is one identity on one server:
/// `--server`, else its saved server, else the caller must say; and a profile that still
/// holds a key is never moved to another server — that would swap the identity under its name.
fn login_server(
    profile: Option<&ProfileName>,
    server_override: Option<&str>,
    env_server: Option<String>,
    cfg: &Config,
) -> Result<String> {
    let server_override = server_override.map(str::trim).filter(|s| !s.is_empty());
    let Some(name) = profile else {
        return Ok(server_override
            .map(str::to_string)
            .or_else(|| env_server.map(|v| v.trim().to_string()).filter(|v| !v.is_empty()))
            .or_else(|| cfg.server_url.clone())
            .unwrap_or_else(|| DEFAULT_SERVER_URL.to_string()));
    };
    let saved = cfg.profiles.get(name.as_str());
    let url = match (server_override, saved.and_then(|e| e.server_url.clone())) {
        (Some(u), _) => u.to_string(),
        (None, Some(u)) => u,
        // The name is not repeated: it could be a key typed in the wrong place (#603).
        (None, None) => anyhow::bail!(
            "this profile is new; say which server it signs in to: `docbrain --profile <name> login --server <url>`"
        ),
    };
    if let Some(e) = saved
        && e.api_key.is_some()
        && let Some(old) = &e.server_url
        && instance_check::normalise_url(old) != instance_check::normalise_url(&url)
    {
        anyhow::bail!(
            "profile \"{0}\" is signed in to {old}. Run `docbrain --profile {0} logout` first, or use a new profile name.",
            name.as_str()
        );
    }
    Ok(url)
}

/// Save a login's server and key into the chosen sign-in only; every other sign-in and
/// setting in the file stays as it was. The caller holds `lock_config` for the whole login.
fn save_login(profile: Option<&ProfileName>, server_url: &str, key: String) -> Result<()> {
    let mut cfg = read_config_strict()?;
    match profile {
        None => {
            cfg.server_url = Some(server_url.to_string());
            cfg.api_key = Some(key);
        }
        Some(name) => {
            let e = cfg.profiles.entry(name.as_str().to_string()).or_default();
            e.server_url = Some(server_url.to_string());
            e.api_key = Some(key);
        }
    }
    write_config(&cfg)
}

fn saved_where(profile: Option<&ProfileName>) -> String {
    match profile {
        None => "~/.docbrain/config.json".to_string(),
        Some(p) => format!("~/.docbrain/config.json (profile \"{}\")", p.as_str()),
    }
}

/// `server_url` is decided by `login_server` before this runs: a refused server should not
/// cost a password.
async fn handle_login(server_url: &str, email_flag: Option<&str>, profile: Option<&ProfileName>) -> Result<()> {
    let server_url = server_url.to_string();
    // Named before any credential is typed, so the person sees where the password goes.
    eprintln!("Signing in to {server_url}");

    let email = match email_flag {
        Some(e) => e.to_string(),
        None => {
            eprint!("Email: ");
            std::io::stdout().flush().ok();
            let mut buf = String::new();
            std::io::stdin().read_line(&mut buf)?;
            let trimmed = buf.trim().to_string();
            if trimmed.is_empty() {
                anyhow::bail!("Email cannot be empty");
            }
            trimmed
        }
    };

    let password = rpassword::prompt_password("Password: ")?;

    let client = reqwest::Client::new();
    let body = serde_json::json!({ "email": email, "password": password });
    let response = client
        .post(format!("{}/api/v1/auth/login", server_url))
        .json(&body)
        .send()
        .await?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await?;
        anyhow::bail!("Login failed ({}): {}", status, body);
    }

    let result: LoginResponse = response.json().await?;

    save_login(profile, &server_url, result.key)?;

    println!("Logged in to {}.", server_url);
    println!("Session key saved to {}", saved_where(profile));
    Ok(())
}

/// OAuth login via browser — same pattern as `gh auth login` and `gcloud auth login`.
///
/// Flow:
///   1. Bind a local TCP listener on a random port.
///   2. Open the browser to the server's OAuth start URL with `?cli_port=<port>`.
///   3. User authorises in browser; server redirects to `http://127.0.0.1:<port>/?code=otp_...`.
///   4. CLI reads the OTP from the local request, POSTs it to `/api/v1/auth/exchange`.
///   5. Server returns the real API key in the response body.
///   6. CLI saves the key and closes the local listener.
async fn handle_oauth_login(server_url: &str, provider: &str, profile: Option<&ProfileName>) -> Result<()> {
    use tokio::net::TcpListener;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let server_url = server_url.to_string();

    // Listen on exactly the address the server is told to send the browser back to, on a random
    // OS-assigned port: the one-time code the browser carries is a credential, so it must reach
    // this listener and nothing else (#603).
    let callback_ip = login_callback_ip()?;
    let listener = TcpListener::bind((callback_ip, 0)).await
        .map_err(|e| anyhow::anyhow!("Failed to bind local callback listener: {}", e))?;
    let port = listener.local_addr()?.port();
    let cli_callback = match callback_ip {
        std::net::IpAddr::V4(ip) => format!("http://{ip}:{port}"),
        std::net::IpAddr::V6(ip) => format!("http://[{ip}]:{port}"),
    };

    // Build the start URL for the chosen provider, passing the full callback URL
    // so the server knows exactly where to redirect after authentication.
    let encoded_callback = {
        let mut s = String::new();
        for byte in cli_callback.bytes() {
            match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~'
                | b':' | b'/' => s.push(byte as char),
                _ => s.push_str(&format!("%{:02X}", byte)),
            }
        }
        s
    };
    let start_url = match provider {
        "github" => format!("{}/api/v1/auth/github/start?cli_callback={}", server_url, encoded_callback),
        "gitlab" => format!("{}/api/v1/auth/gitlab/start?cli_callback={}", server_url, encoded_callback),
        "oidc"   => format!("{}/api/v1/auth/oidc/start?cli_callback={}", server_url, encoded_callback),
        _        => anyhow::bail!("Unknown provider: {}", provider),
    };

    println!("Opening browser to authenticate via {}...", provider);
    println!("If the browser does not open, visit: {}", start_url);
    println!();

    // Open the browser (best-effort — user can also open manually)
    let _ = open::that(&start_url);

    // Wait for the callback request (one-shot local HTTP server)
    let (mut stream, _) = listener.accept().await
        .map_err(|e| anyhow::anyhow!("Local callback listener error: {}", e))?;

    // Read the HTTP request (we only need the first line)
    let mut buf = [0u8; 4096];
    let n = stream.read(&mut buf).await.unwrap_or(0);
    let request = String::from_utf8_lossy(&buf[..n]);

    // Parse the request line: "GET /?code=otp_... HTTP/1.1"
    let otp = request
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1)) // URL path+query
        .and_then(|path| {
            // Extract ?code=otp_... from the path
            let query = path.split('?').nth(1)?;
            query.split('&')
                .find(|p| p.starts_with("code="))
                .map(|p| p["code=".len()..].to_string())
        });

    // Send a minimal HTTP response so the browser shows a success page
    let html_response = b"HTTP/1.1 200 OK\r
Content-Type: text/html\r
Connection: close\r
\r
\
        <!DOCTYPE html><html><body><h2>DocBrain login successful!</h2>\
        <p>You can close this browser tab and return to your terminal.</p></body></html>";
    let _ = stream.write_all(html_response).await;
    drop(stream);
    drop(listener);

    let otp = otp.ok_or_else(|| anyhow::anyhow!(
        "OAuth callback did not contain a code. Please try logging in again."
    ))?;

    if !otp.starts_with("otp_") {
        anyhow::bail!("Unexpected code format in OAuth callback. Please try again.");
    }

    // Exchange the OTP for the real API key
    let client = reqwest::Client::new();
    let response = client
        .post(format!("{}/api/v1/auth/exchange", server_url))
        .json(&serde_json::json!({ "code": otp }))
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("Failed to exchange OAuth code: {}", e))?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        anyhow::bail!("Token exchange failed ({}): {}", status, body);
    }

    let result: serde_json::Value = response.json().await
        .map_err(|e| anyhow::anyhow!("Failed to parse exchange response: {}", e))?;

    let api_key = result["api_key"].as_str()
        .ok_or_else(|| anyhow::anyhow!("No api_key in exchange response"))?
        .to_string();

    save_login(profile, &server_url, api_key)?;

    println!("Logged in to {} via {}.", server_url, provider);
    println!("Session key saved to {}", saved_where(profile));

    // Inform the user if DOCBRAIN_API_KEY is set — the saved key is used while
    // DOCBRAIN_SERVER_URL is unset or names this same server, but the stale env var may
    // cause confusion in scripts or other tools.
    if profile.is_none() && shell_env().api_key.is_some() {
        println!();
        println!("ℹ  DOCBRAIN_API_KEY is set in your environment.");
        println!("   The saved session key is used for this server; the env key only if DOCBRAIN_SERVER_URL names another.");
        println!("   To avoid confusion, run:  unset DOCBRAIN_API_KEY");
    }

    Ok(())
}

/// Revoke the chosen sign-in's key at the server it was saved for — never at an
/// env-named server — and forget the key, keeping the entry and its server.
async fn handle_logout(profile: Option<&ProfileName>) -> Result<()> {
    // Taken before revoking: a key must never be revoked and then left in the file because
    // the write could not happen.
    let _lock = lock_config()?;
    let cfg = read_config_strict()?;
    let (server_url, api_key) = match profile {
        None => (
            cfg.server_url.clone().unwrap_or_else(|| DEFAULT_SERVER_URL.to_string()),
            cfg.api_key.clone(),
        ),
        Some(name) => {
            let e = named_entry(&cfg, name)?;
            (e.server_url.clone().unwrap_or_else(|| DEFAULT_SERVER_URL.to_string()), e.api_key.clone())
        }
    };
    let api_key = api_key.ok_or_else(|| anyhow::anyhow!("Not logged in. Run `docbrain login` first."))?;

    let client = reqwest::Client::new();
    let response = client
        .post(format!("{}/api/v1/auth/logout", server_url))
        .header("Authorization", format!("Bearer {}", api_key))
        .send()
        .await?;

    // DocBrain's own "this key is not valid" answer: the key expired or was revoked
    // elsewhere, nothing is left to revoke, so it is removed here too rather than left stuck.
    // Any other 401 (a proxy in front of the server, say) proves nothing about the key.
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    let already_invalid = status == reqwest::StatusCode::UNAUTHORIZED && body.trim() == "Invalid or expired API key";
    if !status.is_success() && !already_invalid {
        anyhow::bail!("Logout failed ({}): {}", status, body);
    }

    // Only this sign-in's key is cleared, and only if it is still the key just revoked.
    let mut cfg = read_config_strict()?;
    let slot = match profile {
        None => Some(&mut cfg.api_key),
        Some(name) => cfg.profiles.get_mut(name.as_str()).map(|e| &mut e.api_key),
    };
    if let Some(k) = slot
        && k.as_deref() == Some(api_key.as_str())
    {
        *k = None;
    }
    write_config(&cfg)?;

    if already_invalid {
        println!("The server no longer accepted this key; removed it from {}.", saved_where(profile));
    } else {
        println!("Logged out. Session key revoked and removed from {}.", saved_where(profile));
    }
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// Token management commands
// ═══════════════════════════════════════════════════════════════════════════

async fn handle_token(server_url: &str, action: TokenAction, api_key: &str) -> Result<()> {
    match action {
        TokenAction::Create { name, role, rate_limit_rpm } => {
            token_create(server_url, &name, &role, rate_limit_rpm, api_key).await
        }
        TokenAction::List => token_list(server_url, api_key).await,
        TokenAction::Revoke { id } => token_revoke(server_url, &id, api_key).await,
    }
}

async fn token_create(
    server_url: &str,
    name: &str,
    role: &str,
    rate_limit_rpm: Option<i32>,
    api_key: &str,
) -> Result<()> {
    let client = reqwest::Client::new();
    let mut body = serde_json::json!({ "name": name, "role": role });
    // Omitted entirely when not given, so the server keeps its own default
    // rather than the CLI inventing one.
    if let Some(rpm) = rate_limit_rpm {
        body["rate_limit_rpm"] = serde_json::json!(rpm);
    }
    // Try self-service endpoint first; fall back to admin endpoint for backward compatibility
    let response = client
        .post(format!("{}/api/v1/me/tokens", server_url))
        .header("Authorization", format!("Bearer {}", api_key))
        .json(&body)
        .send()
        .await?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await?;
        anyhow::bail!("Error ({}): {}", status, body);
    }

    let result: serde_json::Value = response.json().await?;
    let key = result["key"].as_str().unwrap_or("");
    let id = result["id"].as_str().unwrap_or("");

    println!();
    println!("  Token created successfully!");
    println!("  Name: {}  Role: {}  ID: {}", name, role, id);
    println!();
    println!("  Key:");
    println!("  {}", key);
    println!();
    println!("  ⚠  Save this key now — it will NOT be shown again.");
    // The key is printed exactly ONCE, above. It used to be repeated here inside
    // a ready-to-paste `DOCBRAIN_API_KEY=...` line, which read well but meant a
    // script doing `docbrain token create | grep -oE 'db_sk_[A-Za-z0-9]{32}'`
    // captured two identical lines, and `--api-key "$(cat keyfile)"` then
    // expanded to `--api-key KEY KEY`. One occurrence also keeps one fewer copy
    // of a live secret in terminal scrollback.
    println!("  Add it to MCP config as DOCBRAIN_API_KEY=<the key above>.");
    println!();
    Ok(())
}

async fn token_list(server_url: &str, api_key: &str) -> Result<()> {
    let client = reqwest::Client::new();
    let response = client
        .get(format!("{}/api/v1/me/tokens", server_url))
        .header("Authorization", format!("Bearer {}", api_key))
        .send()
        .await?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await?;
        anyhow::bail!("Error ({}): {}", status, body);
    }

    let keys: Vec<serde_json::Value> = response.json().await?;

    println!();
    if keys.is_empty() {
        println!("  No active API keys.");
        println!("  Create one with: docbrain token create --name \"My Key\" --role viewer");
        println!();
        return Ok(());
    }

    println!("  Active API Keys ({} total)", keys.len());
    println!();
    println!("  {:<36} {:<24} {:<8} {:<20} Last Used",
        "ID", "Name", "Role", "Created");
    println!("  {}", "-".repeat(100));

    for key in &keys {
        let id        = key["id"].as_str().unwrap_or("-");
        let name      = key["name"].as_str().unwrap_or("-");
        let role      = key["role"].as_str().unwrap_or("-");
        let created   = key["created_at"].as_str().and_then(|s| s.get(..10)).unwrap_or("-");
        let last_used = key["last_used_at"].as_str().and_then(|s| s.get(..10)).unwrap_or("never");

        let name_display = if name.chars().count() > 22 {
            let t: String = name.chars().take(19).collect();
            format!("{}...", t)
        } else {
            name.to_string()
        };

        println!("  {:<36} {:<24} {:<8} {:<20} {}",
            id, name_display, role, created, last_used);
    }
    println!();
    Ok(())
}

async fn token_revoke(server_url: &str, id: &str, api_key: &str) -> Result<()> {
    let client = reqwest::Client::new();
    let response = client
        .delete(format!("{}/api/v1/me/tokens/{}", server_url, id))
        .header("Authorization", format!("Bearer {}", api_key))
        .send()
        .await?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await?;
        anyhow::bail!("Error ({}): {}", status, body);
    }

    println!("  Token {} revoked.", id);
    println!();
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// Ask / Incident commands
// ═══════════════════════════════════════════════════════════════════════════

/// Admin retrieval pipeline trace command.
///
/// Sends a question to `/api/v1/ask` with `trace: true` and stream off
/// (JSON mode — trace only rides on the JSON response, not the SSE
/// stream). Receives `pipeline_trace` in the AskResponse and renders
/// it as a human-readable table or dumps the raw JSON if `--json`.
///
/// Requires admin auth — non-admin callers get no trace field back
/// and the CLI prints a clear error explaining why.
async fn trace_query(
    server_url: &str,
    question: &str,
    raw_json: bool,
    api_key: &str,
) -> Result<()> {
    let client = reqwest::Client::new();

    // Force JSON mode (stream: false) — the trace is only attached to
    // the non-streaming AskResponse.
    let body = serde_json::json!({
        "question": question,
        "stream": false,
        "trace": true,
    });

    let response = client
        .post(format!("{}/api/v1/ask", server_url))
        .header("Authorization", format!("Bearer {}", api_key))
        .header("Accept", "application/json")
        .header("X-DocBrain-Caller", "cli")
        .json(&body)
        .send()
        .await?;

    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        anyhow::bail!("Server error ({}): {}", status, text);
    }

    let payload: serde_json::Value = response.json().await?;

    let trace = match payload.get("pipeline_trace") {
        Some(serde_json::Value::Null) | None => {
            anyhow::bail!(
                "No pipeline_trace in response. This usually means:
  \
                 - Your API key is not an admin role (trace is admin-only)
  \
                 - The server is running an older build that does not send pipeline traces

\
                 Run `docbrain token list` (admin) or check your role."
            );
        }
        Some(t) => t.clone(),
    };

    if raw_json {
        println!("{}", serde_json::to_string_pretty(&trace)?);
        return Ok(());
    }

    // ── Human-readable table render ──────────────────────────────────
    println!();
    println!("╭─────────────────────────────────────────────────────────────────");
    if let Some(q) = trace.get("question").and_then(|v| v.as_str()) {
        println!("│ Query:            {}", q);
    }
    if let Some(qid) = trace.get("query_id").and_then(|v| v.as_str()) {
        println!("│ Query ID:         {}", qid);
    }
    if let Some(p) = trace.get("rerank_provider").and_then(|v| v.as_str()) {
        println!("│ Rerank provider:  {}", p);
    }
    if let Some(ps) = trace.get("pool_size").and_then(|v| v.as_u64()) {
        println!("│ Pool size:        {}", ps);
    }

    if let Some(subs) = trace.get("sub_queries").and_then(|v| v.as_array()) {
        if subs.len() > 1 {
            println!("│ Sub-queries:      {}", subs.len());
            for (i, s) in subs.iter().enumerate() {
                if let Some(text) = s.as_str() {
                    println!("│   [{}] {}", i, text);
                }
            }
        }
    }

    if let Some(retrievers) = trace.get("retrievers_fired").and_then(|v| v.as_array()) {
        let names: Vec<String> = retrievers
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect();
        if !names.is_empty() {
            println!("│ Retrievers fired: {}", names.join(", "));
        }
    }

    if let Some(durations) = trace.get("stage_durations") {
        println!("├─ Stage timings ────────────────────────────────────────────────");
        for (label, field) in [
            ("query_understanding", "query_understanding"),
            ("kg_doc_retriever", "kg_doc_retriever"),
            ("candidate_generation", "candidate_generation"),
            ("rrf_fusion", "rrf_fusion"),
            ("rerank", "rerank"),
            ("freshness_pre_diversity", "freshness_pre_diversity"),
            ("diversity_select", "diversity_select"),
            ("total", "total"),
        ] {
            if let Some(ms) = durations.get(field).and_then(|v| v.as_u64()) {
                println!("│ {:<25} {} ms", label, ms);
            }
        }
    }

    // Final top-k chunks (survivors). Sort by final_rank ascending.
    let mut survivors: Vec<&serde_json::Value> = trace
        .get("chunks")
        .and_then(|v| v.as_object())
        .map(|m| m.values().collect::<Vec<_>>())
        .unwrap_or_default();
    survivors.retain(|c| c.get("final_rank").is_some() && !c.get("final_rank").unwrap().is_null());
    survivors.sort_by_key(|c| c.get("final_rank").and_then(|v| v.as_u64()).unwrap_or(u64::MAX));

    if !survivors.is_empty() {
        println!("├─ Final top-{} chunks ──────────────────────────────────────────", survivors.len());
        println!("│ rank  score   title (truncated)                                 ");
        for c in survivors {
            let rank = c.get("final_rank").and_then(|v| v.as_u64()).unwrap_or(0);
            let score = c.get("rerank_score").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let title = c
                .get("title")
                .and_then(|v| v.as_str())
                .map(|s| {
                    if s.chars().count() > 55 {
                        let truncated: String = s.chars().take(52).collect();
                        format!("{}...", truncated)
                    } else {
                        s.to_string()
                    }
                })
                .unwrap_or_else(|| "<no title>".to_string());
            let doc_id = c
                .get("document_id")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            println!("│ {:>4}  {:>5.3}  {}", rank, score, title);
            if !doc_id.is_empty() {
                println!("│        └─ doc: {}", doc_id);
            }
        }
    } else {
        println!("├─ Final top-k ──────────────────────────────────────────────────");
        println!("│ (no chunks survived — pipeline returned empty)");
    }

    println!("╰─────────────────────────────────────────────────────────────────");
    println!();
    Ok(())
}

/// Sets `tools_enabled: false` on the `/api/v1/ask` request body when tools
/// are off; otherwise leaves the key absent so the server's own default (and
/// any admin-configured master switch) stays authoritative. Mirrors
/// `buildAskBody` on the web side (web/src/lib/api.ts) — never sets `true`: an
/// explicit `true` could override a server-side default that turns tools off.
/// `tools_enabled: false` stops connected tools ONLY; DocBrain's own ownership
/// and metadata lookups stay eligible (`run_loop_first` in
/// `crates/docbrain-core/src/rag/synthesis.rs`).
fn apply_tools_off(body: &mut serde_json::Value, tools_off: bool) {
    if tools_off {
        body["tools_enabled"] = serde_json::Value::Bool(false);
    }
}

/// Ask the server for the documents its answer's model was given (#467).
fn apply_evidence(body: &mut serde_json::Value, evidence: bool) {
    if evidence {
        body["include_evidence"] = serde_json::Value::Bool(true);
    }
}

/// A server that predates `include_evidence` ignores it and answers without the
/// key. Printing that answer would read as "the model was given nothing", so it
/// is an error, the same way a server that streams despite `--json` is.
fn require_evidence(result: &AskResponse, asked: bool) -> Result<()> {
    if asked && result.evidence.is_none() {
        anyhow::bail!(
            "--evidence requested but the server returned no `evidence`. It may predate the \
             `include_evidence` request field; upgrade the server."
        );
    }
    Ok(())
}

/// The conversation an ask continues (R3, #443): `--session <id>` names one,
/// `--continue` resends the last one saved, and anything else — a bare ask, or
/// `--continue` with nothing saved — starts a new one.
fn session_for_ask(
    session: Option<&str>,
    cont: bool,
    saved: impl FnOnce() -> Option<String>,
) -> Option<String> {
    match session {
        Some(sid) => Some(sid.to_string()),
        None if cont => saved(),
        None => None,
    }
}

/// The error for a failed ask, other than a 401 (which needs its own hints).
fn ask_error_message(status: reqwest::StatusCode, body: &str) -> String {
    if status == reqwest::StatusCode::CONFLICT {
        return "This conversation has expired. Start a new one: run `docbrain ask` \
                without --continue or --session."
            .to_string();
    }
    format!("Server error ({}): {}", status, body)
}

#[allow(clippy::too_many_arguments)]
async fn ask(
    server_url: &str,
    question: &str,
    session_id: Option<&str>,
    verbose: bool,
    json: bool,
    tools_off: bool,
    evidence: bool,
    api_key: Option<&str>,
) -> Result<()> {
    let client = reqwest::Client::new();

    println!();

    // Name the instance being queried. `~/.docbrain/config.json` carries BOTH the
    // server URL and the key, so anything that rewrites it silently redirects
    // every later command — and a wrong instance answers 200 with a plausible
    // answer drawn from a different corpus, which is indistinguishable from a
    // right one by reading the output. This line is the only thing that makes
    // that visible. Suppressed under --json so machine output stays parseable.
    if !json {
        println!("  \x1b[2m{}\x1b[0m", server_url);
    }

    // The URL names the host; it cannot tell one corpus from another behind the same host.
    // Ask the instance who it is before asking it a question, and say so — on stderr, ahead
    // of the answer — if the database changed or most of the corpus went missing since this
    // client last looked. Silent when nothing changed, and silent when the server is older
    // than the endpoint: a check that cannot run must not become noise.
    if let Some(observed) = observe_instance(&client, server_url, api_key).await {
        report_instance_change(server_url, &observed);
        // Before the question is sent, not after the answer comes back: a connector that
        // needs reconnecting is otherwise discovered half way through an answer the
        // reader has already paid for.
        for line in &observed.unavailable {
            eprintln!("\x1b[33m⚠ {}\x1b[0m", line);
        }
    }

    // --json wants one parseable document, so ask the server not to stream.
    let mut body = serde_json::json!({ "question": question, "stream": !json });
    apply_tools_off(&mut body, tools_off);
    apply_evidence(&mut body, evidence);

    if let Some(sid) = session_id {
        body["session_id"] = serde_json::Value::String(sid.to_string());
    }

    let mut request = client.post(format!("{}/api/v1/ask", server_url))
        .header(
            "Accept",
            if json { "application/json" } else { "text/event-stream" },
        )
        .header("X-DocBrain-Caller", "cli")
        .json(&body);

    if let Some(key) = api_key {
        request = request.header("Authorization", format!("Bearer {}", key));
    }

    let response = request.send().await?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await?;
        if status == reqwest::StatusCode::UNAUTHORIZED {
            // Always name the server. A key that is perfectly valid on one
            // instance is "invalid or expired" on another, and without the URL
            // the message sends people to re-login against the wrong one — or to
            // conclude their account was deleted, when they are simply pointed
            // somewhere that has never heard of them.
            if shell_env().api_key.is_some() {
                anyhow::bail!(
                    "Server error ({}) from {}: {}

  Hint: DOCBRAIN_API_KEY env var is set and may be stale.
  Run: unset DOCBRAIN_API_KEY",
                    status, server_url, body
                );
            }
            anyhow::bail!(
                "Server error ({}) from {}: {}

  Hint: Run `docbrain login` to refresh your session.
  If that server is not the one you meant, check server_url in
  ~/.docbrain/config.json or pass --server.",
                status, server_url, body
            );
        }
        anyhow::bail!("{}", ask_error_message(status, &body));
    }

    let content_type = response.headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    if content_type.contains("text/event-stream") {
        // `--json` asked for one parseable document and set `stream: false`
        // plus `Accept: application/json`. If the server streams anyway
        // (version skew, a proxy rewriting Accept), emitting the token stream
        // on stdout would silently break the JSON contract the caller is
        // parsing. Fail loudly instead.
        if json {
            anyhow::bail!(
                "--json requested but the server returned a text/event-stream \
                 response. It may predate the `stream: false` request field. \
                 Re-run without --json, or upgrade the server."
            );
        }
        handle_sse_stream(response, verbose, ProgressStyle::from_env(json)).await?;
    } else if json {
        // Machine-readable: the response document, verbatim, nothing else on
        // stdout. Session bookkeeping still happens so follow-ups work.
        let result: AskResponse = response.json().await?;
        // Bookkeeping first: the server ran and stored this turn either way, so a
        // later --continue must find it even when the evidence check below fails.
        write_last_answer(&result);
        if let Some(ref sid) = result.session_id {
            write_local_session(sid);
        }
        require_evidence(&result, evidence)?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    } else {
        let result: AskResponse = response.json().await?;
        print_response(&result, verbose);
    }

    Ok(())
}

fn handle_sse_token(data: &str, phase_count: u32, tokens_streamed: &mut bool, tail_buf: &mut String) {
    if !*tokens_streamed {
        if phase_count > 0 {
            println!();
        }
        *tokens_streamed = true;
    }
    // Tokens are not printed live. A terminal is append-only, so a warning
    // that arrives with the completed response could never be placed above
    // tokens already on screen. The completed `answer` event carries the
    // ordered blocks; `print_response` renders them warning-first.
    //
    // `tail_buf` is left untouched (never pushed to) rather than accumulated
    // and silently dropped: `flush_tail_buf` still runs before the `answer`
    // event and at `error`/`done`, and a buffer holding real text would print
    // that text there — duplicating (or fragmenting) what `print_response`
    // is about to render in full.
    let _ = (data, tail_buf);
}

/// Flush the tail buffer, stripping any trailing `<!-- confidence: X.X -->` marker.
fn flush_tail_buf(tail_buf: &mut String) {
    if tail_buf.is_empty() {
        return;
    }
    // Strip the confidence marker if the LLM included it.
    let s = tail_buf.trim_end();
    let clean = if let Some(start) = s.find("<!-- confidence:") {
        s[..start].trim_end()
    } else {
        s
    };
    if !clean.is_empty() {
        print!("{}", clean);
        let _ = std::io::stdout().flush();
    }
    tail_buf.clear();
}

/// What the `answer` event turned out to be.
///
/// Split out of [`handle_sse_answer`] so the rule that matters — a malformed
/// event is REPORTED, never swallowed — is expressible in a test. The function
/// itself only prints, which a test cannot observe; this enum is where the
/// decision lives, and dropping the `Unreadable` arm is a compile error rather
/// than a silent regression.
enum AnswerEvent {
    Render(Box<AskResponse>),
    Unreadable(String),
}

fn parse_answer_event(data: &str) -> AnswerEvent {
    match serde_json::from_str::<AskResponse>(data) {
        Ok(result) => AnswerEvent::Render(Box::new(result)),
        Err(e) => AnswerEvent::Unreadable(e.to_string()),
    }
}

fn handle_sse_answer(data: &str, phase_count: u32, tokens_streamed: bool, verbose: bool) {
    // Exactly one blank line between the progress phases and the answer. When
    // tokens streamed, `handle_sse_token` already printed it at the first
    // token; printing again here would leave two.
    if phase_count > 0 && !tokens_streamed {
        println!();
    }
    match parse_answer_event(data) {
        AnswerEvent::Render(result) => print_response(&result, verbose),
        // Before blocks, swallowing this was cosmetic: the token stream had
        // already put the answer on screen, so a malformed final event cost
        // only the source list. Nothing is printed until this event parses
        // now, so a silent `if let Ok` would lose the entire answer and still
        // exit 0 — the reader would see phases, then nothing, and no error.
        AnswerEvent::Unreadable(why) => {
            eprintln!("\n  Error: the server's answer could not be read: {why}")
        }
    }
}

async fn handle_sse_stream(
    response: reqwest::Response,
    verbose: bool,
    style: ProgressStyle,
) -> Result<()> {
    let mut stream = stream_text::TextStream::new(response.bytes_stream());
    let mut buffer = String::new();
    let mut phase_count = 0u32;
    let mut tokens_streamed = false;
    let mut tail_buf = String::new();

    while let Some(piece) = stream.next().await {
        buffer.push_str(&piece.context("the server's answer stream failed while it was being read")?);

        while let Some(pos) = buffer.find("

") {
            let event_block = buffer[..pos].to_string();
            buffer = buffer[pos + 2..].to_string();

            let (event_type, data) = parse_sse_event(&event_block);

            match event_type.as_str() {
                "phase" => {
                    if let Ok(event) = serde_json::from_str::<PipelineEvent>(&data) {
                        display_phase_event(&event, &mut phase_count, style);
                    }
                }
                "token" => {
                    handle_sse_token(&data, phase_count, &mut tokens_streamed, &mut tail_buf);
                }
                "answer" => {
                    flush_tail_buf(&mut tail_buf);
                    handle_sse_answer(&data, phase_count, tokens_streamed, verbose);
                }
                "error" => {
                    flush_tail_buf(&mut tail_buf);
                    eprintln!("
  Error: {}", data);
                }
                "done" => {
                    flush_tail_buf(&mut tail_buf);
                    return Ok(());
                }
                _ => {}
            }
        }
    }

    flush_tail_buf(&mut tail_buf);
    Ok(())
}

fn parse_sse_event(block: &str) -> (String, String) {
    let mut event_type = String::from("message");
    let mut data_lines = Vec::new();

    for line in block.lines() {
        if let Some(val) = line.strip_prefix("event:") {
            event_type = val.trim().to_string();
        } else if let Some(val) = line.strip_prefix("data:") {
            data_lines.push(val.trim().to_string());
        }
    }

    (event_type, data_lines.join("
"))
}

async fn ask_incident(server_url: &str, description: &str, api_key: Option<&str>) -> Result<()> {
    let client = reqwest::Client::new();

    println!();

    let body = serde_json::json!({ "description": description, "stream": true });

    let mut request = client.post(format!("{}/api/v1/incident", server_url))
        .header("Accept", "text/event-stream")
        .json(&body);

    if let Some(key) = api_key {
        request = request.header("Authorization", format!("Bearer {}", key));
    }

    let response = request.send().await?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await?;
        anyhow::bail!("Server error ({}): {}", status, body);
    }

    let content_type = response.headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    if content_type.contains("text/event-stream") {
        handle_sse_stream(response, false, ProgressStyle::from_env(false)).await?;
    } else {
        let result: AskResponse = response.json().await?;
        println!("\x1b[31;1mINCIDENT RESPONSE\x1b[0m
");
        print_response(&result, false);
    }

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// Generate command (AG-T10) — ad-hoc doc generation, RETURN-only
// ═══════════════════════════════════════════════════════════════════════════

/// `docbrain generate` — the primary user/CI surface for ad-hoc doc generation.
///
/// Reads PRIMARY material from `--source` files and/or `--stdin`, optionally a
/// `--template` file, POSTs them inline to `POST /api/v1/generate` (Bearer
/// auth, mirroring `ci.rs`/`ask`), then renders the returned `GeneratedArtifact`.
///
/// # stdout is PIPE-CLEAN
///
/// stdout receives ONLY the generated markdown (or nothing, when `--out` writes
/// it to a file). EVERY diagnostic — doc type, quality score, needs-input,
/// skipped sources, violations, success notices — goes to stderr. This is what
/// makes `docbrain generate ... > doc.md` and `... | pandoc` produce a clean
/// document, and `--out doc.md` print only the summary to the terminal.
///
/// # Exit code
///
/// On error-severity quality violations the function prints the markdown +
/// summary, then `std::process::exit(2)` so CI fails the step while the operator
/// still sees the output. `--allow-violations` suppresses the non-zero exit.
/// (The HTTP request SUCCEEDED, so this is not an `Err`; it is a policy exit.)
///
/// Auto-review: when the Freshness Critic flags contradicted claims and
/// `--max-regen-rounds` > 0, this regenerates (statelessly re-submitting the
/// prior draft + feedback) until the flags clear, a round resolves nothing
/// (plateau), or the round cap is hit. It is the CLI mirror of the autopilot
/// human-in-loop; the hard round cap is the termination guarantee.

/// True when a `--target` URL is a SOURCE-ONLY link that CANNOT be augmented in
/// place — a Slack thread or a GitHub PR/file. `--target` means "this EXISTING doc,
/// augment IT"; a Confluence/Atlassian page IS augmentable, so it is a legitimate
/// target and must NEVER be flagged (augment-from-corpus, with no inline sources,
/// is the primary `--target` flow). Only Slack/GitHub urls in `--target` (no
/// reconcile path) are nudged toward `--source-url`. (The old
/// guard rejected EVERY url-target with no sources, blocking the common
/// augment-a-Confluence-page case.)
fn is_non_augmentable_source_url(s: &str) -> bool {
    let s = s.trim();
    let lower = s.to_ascii_lowercase();
    let scheme_len = if lower.starts_with("https://") {
        "https://".len()
    } else if lower.starts_with("http://") {
        "http://".len()
    } else {
        return false;
    };
    let host = s[scheme_len..]
        .split(['/', ':', '?'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    host == "github.com" || host == "www.github.com" || host.ends_with(".slack.com")
}

/// One `/api/v1/generate` round. POSTs `body`, surfaces a non-2xx as an Err
/// (bubbles to a non-zero exit), and parses the artifact. Extracted so the
/// auto-review loop can call it per round with a swapped body.
async fn generate_once(
    client: &reqwest::Client,
    server_url: &str,
    api_key: &str,
    body: &serde_json::Value,
) -> Result<GeneratedArtifactResponse> {
    use anyhow::Context;
    let response = match client
        .post(format!("{}/api/v1/generate", server_url))
        .header("Authorization", format!("Bearer {}", api_key))
        .header("X-DocBrain-Caller", "cli")
        .json(body)
        .send()
        .await
    {
        Ok(r) => r,
        // A bounded timeout surfaces as a clear, actionable message rather than the
        // raw reqwest error — generation is long (live fetch + 2 LLM calls + critics),
        // so a timeout usually means a slow server, not a dead one.
        Err(e) if e.is_timeout() => anyhow::bail!(
            "generation timed out — the server may still be working. Retry, narrow the \
             ask, add --no-enrich, or raise DOCBRAIN_GENERATE_TIMEOUT_SECS (default 900)."
        ),
        Err(e) => return Err(anyhow::Error::new(e).context("sending generate request")),
    };
    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        anyhow::bail!("Server error ({}): {}", status, text);
    }
    response.json().await.context("parsing generate response")
}

/// The CLI's flag-identity set for convergence. A flag's identity is its
/// SORTED `evidence_cited` (the contradicting sources). The server's autopilot
/// key also keys on the section heading, but the CLI freshness DTO drops
/// `source_span`, so the CLI uses the evidence alone — coarser, but the hard
/// round cap is the real backstop, not this comparison. "Progress" = at least one
/// prior key absent from the next round's keys.
fn regen_flag_keys(flags: &[DraftFreshnessFlagResponse]) -> std::collections::HashSet<Vec<String>> {
    flags
        .iter()
        .map(|f| {
            let mut ev = f.evidence_cited.clone();
            ev.sort();
            ev
        })
        .collect()
}

/// Build the regeneration feedback note from the flagged claims. It ASKS
/// the writer to reconcile each contradicted claim against the cited evidence.
/// It is PROMPT-ONLY server-side and can never clear a flag — the critic
/// re-derives flags from evidence. Bounded so it fits the server's feedback cap
/// (2000 bytes): cite at most the first few flags; the rest are summarized.
fn build_regen_feedback(flags: &[DraftFreshnessFlagResponse]) -> String {
    let mut s = String::from(
        "A freshness review found claims your draft makes that the retrieved \
         evidence CONTRADICTS. Revise so the document no longer asserts them \
         (correct or remove each), grounded in the evidence:\n",
    );
    // Cap the enumeration so the note stays under the server's feedback bound.
    const MAX_LISTED: usize = 5;
    for f in flags.iter().take(MAX_LISTED) {
        // Truncate each claim so a single huge claim can't blow the budget.
        let claim: String = f.claim.chars().take(160).collect();
        s.push_str(&format!("- {claim}\n"));
    }
    if flags.len() > MAX_LISTED {
        s.push_str(&format!("- …and {} more flagged claim(s).\n", flags.len() - MAX_LISTED));
    }
    // Hard cap to the server bound (2000 bytes); truncate on a char boundary.
    const MAX_FEEDBACK: usize = 2_000;
    if s.len() > MAX_FEEDBACK {
        let mut end = MAX_FEEDBACK;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
    }
    s
}

#[allow(clippy::too_many_arguments)]
async fn handle_generate(
    server_url: &str,
    api_key: &str,
    ask: &str,
    sources: &[PathBuf],
    source_urls: &[String],
    stdin: bool,
    target: Option<&str>,
    template: Option<&std::path::Path>,
    doc_type: Option<&str>,
    space: Option<&str>,
    out: Option<&std::path::Path>,
    force: bool,
    no_enrich: bool,
    allow_violations: bool,
    max_regen_rounds: u32,
) -> Result<()> {
    use anyhow::Context;

    // ── 0. --out overwrite guard (CI-safe). Refuse to clobber an existing file
    //    ONLY for an INTERACTIVE human who didn't pass --force — protects against a
    //    fat-fingered filename. A non-interactive run overwrites as before so CI
    //    pipelines that regenerate the same artifact every run keep working with no
    //    flag change. "Interactive" = stderr is a TTY AND the CI env var is unset;
    //    the CI check is belt-and-suspenders for runners that allocate a pseudo-TTY
    //    (most CI systems export CI=true). Checked BEFORE the ~90s generation so the
    //    user fails fast, not after spending the wall-clock.
    if let Some(path) = out {
        let non_interactive = !stderr_is_tty() || std::env::var_os("CI").is_some();
        if path.exists() && !force && !non_interactive {
            anyhow::bail!(
                "{} already exists. Pass --force to overwrite, or choose a different \
                 --out path. (Non-interactive/CI runs overwrite automatically.)",
                path.display()
            );
        }
    }

    // ── 1. Build the seed sources. Reading files/stdin is the CLI's job; the
    //    server takes raw content inline as { kind, label, raw }. ──
    let mut seed_sources: Vec<serde_json::Value> =
        Vec::with_capacity(sources.len() + source_urls.len() + 1);

    // URL sources: the CLI does NOT fetch (it has no MCP/orchestrator access).
    // It sends {kind:url, label:<url>, raw:""} and the SERVER fetches by id via
    // the connected connector, hard-failing if any can't be reached. The URL
    // rides in `label`.
    for url in source_urls {
        seed_sources.push(serde_json::json!({
            "kind": "url",
            "label": url,
            "raw": "",
        }));
    }

    for path in sources {
        let raw = std::fs::read_to_string(path)
            .context("reading a --source file")?;
        // Label = the file name (fallback to the full path if there is none).
        let label = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| path.display().to_string());
        seed_sources.push(serde_json::json!({
            "kind": "file",
            "label": label,
            "raw": raw,
        }));
    }

    if stdin {
        use std::io::Read;
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .context("reading PRIMARY material from stdin")?;
        seed_sources.push(serde_json::json!({
            "kind": "stdin",
            "label": "stdin",
            "raw": buf,
        }));
    }

    // ── 1b. Wrong-flag guard. `--target` is the EXISTING DOC to AUGMENT (the page
    //    to update), NOT source material — the server never fetches it as content.
    //    A common mistake is passing a Slack/Jira/GitHub/Confluence thread URL to
    //    --target meaning "write from this". When --target is a fetchable-source
    //    URL AND no real sources were supplied, that almost certainly happened, and
    //    the run would produce a hollow doc from nothing. Reject with a precise fix
    //    instead of generating garbage.
    if seed_sources.is_empty() {
        if let Some(t) = target {
            // Only a NON-augmentable source url (Slack/GitHub) is
            // misuse. A Confluence/Atlassian `--target` is the augment target —
            // `--target <confluence>` with no sources is the intended augment flow.
            if is_non_augmentable_source_url(t) {
                anyhow::bail!(
                    "`--target` is the EXISTING document to AUGMENT, not source \
                     material. The URL you passed ({t}) is a Slack thread or GitHub \
                     PR/file — those can't be augmented in place. Did you mean \
                     `--source-url {t}` (write a NEW doc FROM that link)? Keep \
                     --target for an existing page you want to update (e.g. a \
                     Confluence page)."
                );
            }
        }
    }

    // ── 2. Read the optional template file (raw content; the server parses it). ──
    let template_raw = match template {
        Some(path) => Some(
            std::fs::read_to_string(path)
                .context("reading the template file")?,
        ),
        None => None,
    };

    // ── 3. Build the BASE request body, mirroring the server `GenerateRequest`
    //    shape. Optional fields are only set when present so the server's
    //    `#[serde(default)]` paths apply for the rest. The auto-review loop
    // clones this per round, swapping the seeds + adding feedback. ──
    let mut base_body = serde_json::json!({
        "ask": ask,
        "sources": seed_sources,
        "no_enrich": no_enrich,
    });
    if let Some(t) = target {
        base_body["target"] = serde_json::Value::String(t.to_string());
        // A LOCAL-FILE `--target` (e.g. ./runbook.md) augments a
        // doc on the CALLER's disk — the server can't read it. If `target` is a path
        // that exists as a file, READ it and send the content inline so the server
        // reconciles against it. A URL/doc-key target has no local file → skip (the
        // server fetches it). The wrong-flag guard above already rejected a
        // non-augmentable source url (Slack/GitHub) in the target slot.
        let tp = std::path::Path::new(t);
        if tp.is_file() {
            let content = std::fs::read_to_string(tp)
                .context("read the --target file")?;
            base_body["target_content"] = serde_json::Value::String(content);
        }
    }
    if let Some(t) = template_raw {
        base_body["template"] = serde_json::Value::String(t);
    }
    if let Some(d) = doc_type {
        base_body["doc_type"] = serde_json::Value::String(d.to_string());
    }
    if let Some(s) = space {
        base_body["space"] = serde_json::Value::String(s.to_string());
    }

    // Bound the call so a slow/hung server surfaces a clear timeout instead of a
    // frozen terminal (generate had NO client timeout, unlike the health/publish
    // clients). 2026-06-23: default raised 180→900 and the clamp ceiling 600→900 to
    // MATCH the server's real ceiling (ingress proxy-read-timeout + ALB idle_timeout
    // are both 900). A real agentic generate — especially a `--target` augment
    // (gather → live tools → per-section enrich → merge) — legitimately takes several
    // minutes; LIVE-PROVEN. The old 180s default aborted the CLI ~5x too early, so a
    // run that the SERVER would have completed and persisted failed in the user's
    // terminal. Overridable via env for CI; floored so it can't be set uselessly low.
    let timeout_secs = std::env::var("DOCBRAIN_GENERATE_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(|v| v.clamp(30, 900))
        .unwrap_or(900);
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(timeout_secs))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    // ── 4. Round 1: generate from the user's seeds. Progress goes to stderr so
    //    stdout stays pipe-clean. The CLI makes one blocking call per round (no
    //    server-side streaming), so it honestly reports dispatch + completion
    //    rather than faking sub-steps it can't observe. ──
    // Build a breakdown of the primary inputs (files / links / stdin) for the
    // dispatch line, so every input kind is reported symmetrically.
    let mut parts: Vec<String> = Vec::new();
    if !sources.is_empty() {
        parts.push(format!("{} file{}", sources.len(), if sources.len() == 1 { "" } else { "s" }));
    }
    if !source_urls.is_empty() {
        parts.push(format!(
            "{} link{} to fetch server-side",
            source_urls.len(),
            if source_urls.len() == 1 { "" } else { "s" }
        ));
    }
    if stdin {
        parts.push("stdin".to_string());
    }
    let breakdown = if parts.is_empty() {
        "no primary sources — corpus-grounded".to_string()
    } else {
        parts.join(", ")
    };
    let mut dispatch = format!("Generating… ({breakdown})");
    if let Some(t) = target {
        dispatch.push_str(&format!("\n  augmenting: {t}"));
    }
    if !no_enrich {
        dispatch.push_str("\n  live-tool enrichment: on (--no-enrich to disable)");
    }
    eprintln!("{dispatch}");
    eprintln!("  contacting {server_url} …");
    // GEN-UX (2026-06-23): the run is a single blocking call (no server streaming),
    // so we cannot honestly show LIVE sub-steps — but we CAN tell the user what
    // happens server-side and that it takes a while, so a multi-minute wait does not
    // read as a hang. A `--target` augment (gather → live tools → per-section enrich
    // → merge) is the slowest; LIVE-PROVEN to take several minutes. This mirrors the
    // web /generate progress hint. Stays on STDERR so stdout/`--out` stay pipe-clean.
    eprintln!(
        "  server-side: gathering from your sources → searching live tools → grounding & \
         cross-checking → writing/enriching → trust review"
    );
    eprintln!("  this can take a few minutes (longer for a --target augment) — please wait …");

    let mut artifact = generate_once(&client, server_url, api_key, &base_body)
        .await
        .context("initial generation")?;
    eprintln!("  ✓ first draft received.");

    // ── 4b. auto-review loop. If the critic flagged contradicted claims
    //    and rounds remain, RE-SUBMIT the prior draft (as a stdin seed) + a
    //    feedback note that ASKS the writer to address the flags — feedback is
    //    PROMPT-ONLY server-side; it can never clear a flag, the critic
    //    re-derives flags from evidence. Convergence: stop when no PRIOR flag
    //    identity (sorted evidence_cited) cleared this round. The round cap is the
    //    HARD backstop — the loop is finite regardless of convergence.
    //
    //    The loop is STATELESS: each round is a fresh /api/v1/generate with the
    //    prior markdown riding as a seed (bounded by the server's seed budget),
    //    no server-side session. Honest-exit goes to stderr; stdout stays clean.
    let mut round: u32 = 1;
    while round <= max_regen_rounds {
        let flags = artifact
            .freshness
            .as_ref()
            .map(|f| f.flags.as_slice())
            .unwrap_or(&[]);
        if flags.is_empty() {
            break; // converged — no contradicted claims to address.
        }
        let prior_keys = regen_flag_keys(flags);

        eprintln!(
            "\n  auto-review round {}/{}: {} contradicted claim(s) flagged — regenerating…",
            round, max_regen_rounds, flags.len()
        );

        // Build this round's request: the prior draft becomes a stdin seed, plus
        // a feedback note enumerating the flagged claims. The original seeds are
        // dropped — the prior draft already incorporated them, and re-sending both
        // risks exceeding the seed budget.
        let feedback = build_regen_feedback(flags);
        let mut round_body = base_body.clone();
        round_body["sources"] = serde_json::json!([{
            "kind": "stdin",
            "label": format!("prior draft (auto-review round {round})"),
            "raw": artifact.markdown,
        }]);
        round_body["feedback"] = serde_json::Value::String(feedback);

        let next = generate_once(&client, server_url, api_key, &round_body)
            .await
            .with_context(|| format!("auto-review round {round}"))?;

        // Convergence check: did ANY previously-flagged claim clear?
        let next_keys = next
            .freshness
            .as_ref()
            .map(|f| regen_flag_keys(&f.flags))
            .unwrap_or_default();
        let resolved_any = prior_keys.iter().any(|k| !next_keys.contains(k));

        artifact = next;
        round += 1;

        if !resolved_any {
            // Plateau: this round resolved nothing previously flagged. Stop early
            // and report honestly rather than burning the remaining rounds.
            eprintln!(
                "  auto-review stopped: a round resolved no previously-flagged claim \
                 (plateau). Shipping the latest draft with its remaining flags below."
            );
            break;
        }
    }

    // ── 4c. Honest final state on stderr: if flags remain, say so loudly. The
    //    draft still ships (the operator decides) — we NEVER silently drop flags. ──
    if let Some(f) = artifact.freshness.as_ref() {
        if !f.flags.is_empty() {
            eprintln!(
                "\n  ⚠ {} contradicted claim(s) remain UNRESOLVED after auto-review:",
                f.flags.len()
            );
            for flag in &f.flags {
                eprintln!("    - {}", flag.claim);
            }
        }
    }

    // ── 4d. Support critic (B-T6) → stderr. Claims no source supports
    //    (fabrication) + spurious NEEDS-INPUT. Advisory; the doc still ships. ──
    if let Some(g) = artifact.grounding.as_ref() {
        eprint!("{}", format_grounding(g));
    }

    // ── 7. Emit the document. stdout (or --out) gets ONLY the doc, pipe-clean.
    //    On a `--target` MERGE run the MERGED doc is the artifact (unchanged
    //    sections byte-exact + additions + updates) — that is what a human pastes
    //    back / CI redirects into the canonical file, NOT the fresh-from-scratch
    //    `markdown`. The change-map glance goes to STDERR (step 7b) so stdout stays
    //    a clean, valid markdown file with NO diff markers or tags (a tag in stdout
    //    would corrupt the file CI writes — the exact "100% accuracy on the existing
    //    doc" requirement). Falls back to the fresh `markdown` for from-scratch runs. ──
    let emit_doc = artifact.merged_markdown.as_deref().unwrap_or(&artifact.markdown);
    match out {
        Some(path) => {
            std::fs::write(path, emit_doc)
                .context("writing the --out file")?;
            eprintln!("Wrote {} bytes of markdown to {}", emit_doc.len(), path.display());
        }
        None => {
            // Pipe-clean: the document is the ONLY thing on stdout.
            println!("{emit_doc}");
        }
    }

    // ── 7a. Merged-doc change-map glance → STDERR. Present ONLY on a
    //    `--target` merge run. stdout already carries the CLEAN merged doc (above);
    //    this is the "what would I lose" answer (count header + per-section labels),
    //    advisory text on stderr so it never pollutes the redirected file. A TTY
    //    gets ANSI colour; a pipe/CI gets a plain, greppable change-map. ──
    if let Some(manifest) = artifact.merge_manifest.as_ref() {
        let target_label = target.unwrap_or("the target doc");
        eprint!("{}", format_merge_glance(target_label, manifest));
    }

    // ── 7b. PRINT-ONLY reconcile proposal → stderr. Present ONLY when a
    //    `--target` was supplied AND the server returned a reconcile patch (target
    //    fetched + ≥1 existing-doc claim flagged). stdout stays the fresh full doc
    //    (pipe-clean, mirroring GG-3's discipline); the proposal is advisory text.
    //    Nothing is applied here — the operator re-fetches + applies (`--apply`
    //    coming soon). `target` is always Some when a patch is present (the server
    //    only reconciles when a target was sent), but we render defensively. ──
    if let Some(patch) = artifact.reconcile_patch.as_ref() {
        let target_label = target.unwrap_or("the target doc");
        eprint!(
            "{}",
            format_reconcile_proposal(target_label, artifact.reconcile_base_version, patch)
        );
    }

    // ── 7c. Shareable web link → stderr. The SERVER composed this from its own
    //    web-base config + the persisted id (the CLI never builds/hardcodes a URL);
    //    present only when the deployment set DOCBRAIN_WEB_BASE_URL and the doc
    //    persisted. Absent → nothing printed (no guessed/broken link). ──
    if let Some(url) = artifact.view_url.as_deref() {
        eprintln!("\n  View in browser: {url}");
    }

    // ── 8. Human/CI summary → stderr (never stdout). ──
    print_generate_summary(&artifact);

    // ── 9. Exit code. The request succeeded, so error-severity is a POLICY
    //    exit, not an Err: print everything first (done above), then exit 2 so
    //    CI fails the step. --allow-violations downgrades to exit 0. ──
    if artifact.quality.has_error_severity && !allow_violations {
        eprintln!(
            "\nError-severity quality violation(s) present — exiting non-zero. \
             Pass --allow-violations to override."
        );
        std::process::exit(2);
    }

    Ok(())
}

/// `1 source` vs `N sources` — picks singular/plural by count. Pure, total.
fn plural(n: usize, singular: &'static str, plural: &'static str) -> &'static str {
    if n == 1 { singular } else { plural }
}

/// Render the honest TRUST SUMMARY lines for the generate
/// stderr block. PURE (no I/O): takes the already-derived scalars and returns the
/// multi-line block the caller writes to STDERR (stdout stays the clean doc). Kept
/// pure so the honesty invariant is exhaustively unit-testable in one place.
///
/// THE honesty invariant, encoded here:
///   - `verified: None` ⇒ "verification unavailable" — NEVER a fabricated number.
///     `None` is produced upstream when the grounding critic was ABSENT or DEGRADED
///     (a digit on a degraded pass would read as a real "0 verified = all failed").
///   - `verified: Some(n)` ⇒ "n of <checked> checkable claims verified" — `n` is the
///     conservative High-tier-supported scalar ONLY (the caller passes
///     `supported_high_count`), never low/partial/unknown.
///   - the coverage line is OMITTED when `searched_tools == 0` (no live fan-out ran):
///     "Searched 0 sources across 0 tools" is noise, not a signal.
///   - the unverified-live banner is appended when `unverified_live_only` is set.
fn render_trust_summary(
    distinct_sources: usize,
    contributed_tools: usize,
    searched_tools: usize,
    verified: Option<usize>,
    checked: usize,
    total_blocks: usize,
    needs_input: usize,
    unverified_live_only: bool,
) -> String {
    use std::fmt::Write as _;
    // `_ = needs_input`: carried in the signature for caller symmetry + future use;
    // the needs-input COUNT is already rendered by the existing "needs input (N):"
    // block, so the headline does not duplicate it.
    let _ = needs_input;
    let mut out = String::new();

    // ── Coverage line. THE moat's #1 signal: it proves fan-out breadth AND
    //    distinguishes an empty corpus from a SILENT tool failure. Three shapes:
    //      • searched == 0          → OMIT entirely (no live fan-out ran: old
    //                                 server / corpus-only generation). "Searched 0
    //                                 across 0" is noise, not a signal (break-lens ii).
    //      • contributed == 0 (but searched > 0) → the HONEST failure shape: every
    //                                 searched tool came back empty/failed. We MUST
    //                                 NOT print "across 0 tools" (reads as "no fan-out
    //                                 ran" — a lie that hides the silent failure the
    //                                 moat exists to surface). Name the search + the
    //                                 zero-contribution explicitly instead.
    //      • contributed > 0        → lead with the REAL grounding breadth (tools that
    //                                 returned evidence); append the wider searched
    //                                 count only when it exceeds the contributing set
    //                                 (a searched-but-empty/failed tool). ──
    if searched_tools == 0 {
        // no live fan-out — omit (handled by falling through to the verification line)
    } else if contributed_tools == 0 {
        // Silent-failure shape: searched, nothing contributed. Honest, not "0 tools".
        let _ = writeln!(
            out,
            "  Searched {} {} across {} {} — none contributed evidence (empty or failed)",
            distinct_sources,
            plural(distinct_sources, "source", "sources"),
            searched_tools,
            plural(searched_tools, "tool", "tools"),
        );
    } else {
        let fanout_note = if searched_tools > contributed_tools {
            format!(" (of {searched_tools} searched)")
        } else {
            String::new()
        };
        let _ = writeln!(
            out,
            "  Searched {} {} across {} {}{}",
            distinct_sources,
            plural(distinct_sources, "source", "sources"),
            contributed_tools,
            plural(contributed_tools, "tool", "tools"),
            fanout_note,
        );
    }

    // ── Verification line — THE honest headline scalar. `None` (degraded/absent
    //    critic) renders "verification unavailable", NEVER a digit: a `0` would
    //    read as a real "0 verified = everything failed", the opposite of "we
    //    could not check". `Some(n)` is the conservative High-tier-supported count
    //    ONLY (the caller passes `supported_high_count`). ──
    match verified {
        Some(n) => {
            // Show the full doc surface only when there is an unchecked remainder,
            // so the tail never overstates coverage.
            if total_blocks > checked {
                let _ = writeln!(
                    out,
                    "  Trust: {} of {} checkable {} verified (doc has ~{} assertions)",
                    n,
                    checked,
                    plural(checked, "claim", "claims"),
                    total_blocks,
                );
            } else {
                let _ = writeln!(
                    out,
                    "  Trust: {} of {} checkable {} verified",
                    n,
                    checked,
                    plural(checked, "claim", "claims"),
                );
            }
        }
        None => {
            let _ = writeln!(
                out,
                "  Trust: verification unavailable (grounding critic absent or degraded)",
            );
        }
    }

    // ── Unverified-live banner — appended when the doc is grounded ONLY in
    //    live/low-trust data (useful, NOT authoritative). ──
    if unverified_live_only {
        let _ = writeln!(
            out,
            "  ⚠ UNVERIFIED (live-only): grounded in fresh live data, not durable \
             authoritative sources — useful, verify before relying on it.",
        );
    }

    out
}

/// Render the human/CI-readable generation summary to STDERR.
///
/// Kept separate from [`handle_generate`] so the stdout-cleanliness invariant is
/// auditable in one place: every write here is `eprintln!`. Nothing in this
/// function may touch stdout.
fn print_generate_summary(artifact: &GeneratedArtifactResponse) {
    eprintln!();
    eprintln!("  doc type:       {}", artifact.doc_type);

    // ── The honest TRUST HEADLINE, FIRST so it is the
    //    10-second read. Derived PURELY from the wire fields:
    //      contributed_tools = coverage rows with a proven "hit" + docs;
    //      searched_tools     = every eligible tool the fan-out touched;
    //      verified           = supported_high_count, but ONLY when the critic
    //                           ran AND was not degraded — else None
    //                           ("verification unavailable", never a number).
    //    Goes to STDERR via render_trust_summary's caller (eprint! below); stdout
    //    stays the clean doc. ──
    let contributed_tools = artifact
        .coverage
        .iter()
        .filter(|c| c.status == "hit" && c.doc_count > 0)
        .count();
    let searched_tools = artifact.coverage.len();
    let (verified, checked, total_blocks) = match artifact.grounding.as_ref() {
        // Degraded FIRST: a down dependency means no trustworthy number, even if
        // some claims were judged. Never read the count on this branch.
        Some(g) if !g.degraded.is_empty() => (None, g.checked_count, g.total_blocks),
        // Fully-judged, non-degraded pass: the conservative High-tier scalar ONLY.
        // `supported_high_count` is `Option` — `None` means the field was ABSENT (an
        // old/persisted server predating the tier-split), which routes to the
        // "unavailable" rendering rather than a false "0 of N verified". `Some(0)` is
        // a real fully-judged zero and passes through as a genuine count.
        Some(g) => (g.supported_high_count, g.checked_count, g.total_blocks),
        // Absent critic: nothing ran. Unavailable, never 0.
        None => (None, 0, 0),
    };
    eprint!(
        "{}",
        render_trust_summary(
            artifact.distinct_sources,
            contributed_tools,
            searched_tools,
            verified,
            checked,
            total_blocks,
            artifact.needs_input.len(),
            artifact.unverified_live_only,
        )
    );

    // The style/structure score is LINT (section completeness, formatting), NOT a
    // trust signal — relabeled so it does not read as one next to the headline above.
    match artifact.quality.score {
        Some(s) => eprintln!("  style/structure score:  {:.2} (lint, not trust)", s),
        None => eprintln!("  style/structure score:  unavailable (scorer did not run)"),
    }

    if !artifact.needs_input.is_empty() {
        eprintln!("  needs input ({}):", artifact.needs_input.len());
        for item in &artifact.needs_input {
            eprintln!("    - {}", item);
        }
    }

    if !artifact.skipped_sources.is_empty() {
        eprintln!("  skipped sources ({}):", artifact.skipped_sources.len());
        for s in &artifact.skipped_sources {
            eprintln!("    - {}: {}", s.label, s.reason);
        }
    }

    if artifact.quality.violations.is_empty() {
        eprintln!("  violations:     none");
    } else {
        eprintln!("  violations ({}):", artifact.quality.violations.len());
        for v in &artifact.quality.violations {
            eprintln!("    [{}] {} — {}", v.severity, v.rule_name, v.message);
        }
    }

    // FC-T7 — freshness review: claims the evidence shows are stale. Only present
    // when the critic ran AND flagged something (conservative-KEEP). Diagnostics
    // go to stderr like everything else, so the redirected markdown stays clean.
    if let Some(fr) = &artifact.freshness {
        if !fr.flags.is_empty() {
            eprintln!(
                "  freshness:      {} flagged of {} checked (evidence-contradicted):",
                fr.flags.len(),
                fr.checked_count
            );
            for f in &fr.flags {
                eprintln!("    - {}", f.claim);
                if let Some(note) = &f.note {
                    eprintln!("      why: {note}");
                }
                if !f.evidence_cited.is_empty() {
                    eprintln!("      contradicted by: {}", f.evidence_cited.join(", "));
                }
            }
            if fr.unchecked_count > 0 {
                eprintln!("    ({} claim(s) not checked — over the per-draft limit)", fr.unchecked_count);
            }
        }
    }

    // The LIVE cross-check: a one-line confirmed/stale/not-verified tally.
    // Only when the cross-check ran (a non-empty Vec). The doc body already carries
    // the inline stale / not-verified markers; this is the at-a-glance count. Mirrors
    // the freshness block (stderr only; the redirected markdown stays clean).
    if !artifact.cross_check.is_empty() {
        let confirmed = artifact.cross_check.iter().filter(|c| c.verdict == "confirmed").count();
        let stale = artifact.cross_check.iter().filter(|c| c.verdict == "contradicted").count();
        let not_verified = artifact.cross_check.len() - confirmed - stale;
        eprintln!(
            "  cross-check:    {confirmed} confirmed, {stale} stale, {not_verified} not-verified (of {} claim(s))",
            artifact.cross_check.len()
        );
        // Surface the stale claims explicitly — the load-bearing "what + why".
        for c in artifact.cross_check.iter().filter(|c| c.verdict == "contradicted") {
            eprintln!("    - STALE: {}", c.claim_text);
            if let Some(reason) = &c.reason {
                eprintln!("      live source says: {reason}");
            }
        }
    }

    // T6 (CLI parity) — the live-dispatch coverage SLI: the server's authoritative
    // verdict for HOW MANY verifiable claims were actually dispatched to a live tool
    // (a `rate`), or an honest `cause` when no rate applies. Printed whenever the
    // server sent the field (a current server always does) — it carries its own "n/a —
    // <why>" so it is never noise. The cause labels mirror the web `dispatchRateLabel`
    // verbatim so generate, History, and the web read the SAME phrasing. None = old
    // server (field absent) → print nothing (no fabricated "n/a").
    if let Some(dr) = &artifact.dispatch_rate {
        let label = match dr {
            DispatchRateResponse::Rate { rate } => {
                format!("{}% of verifiable claims dispatched live", (rate * 100.0).round() as i64)
            }
            DispatchRateResponse::Unavailable { cause } => match cause.as_str() {
                "no_routable_claims" => "n/a — no live-verifiable claims in this doc".to_string(),
                "no_changed_claims" => {
                    "n/a — no changed claims to verify (merge made no changes)".to_string()
                }
                "cross_check_disabled" => "n/a — live cross-check was disabled".to_string(),
                "no_orchestrator" => "n/a — live tools unavailable".to_string(),
                // A `cause` from a newer server we do not yet map: honest neutral, never
                // a panic or a misleading mapping to an existing label.
                _ => "n/a".to_string(),
            },
            // An unknown `kind` from a newer server (serde `other`): neutral n/a.
            DispatchRateResponse::Unknown => "n/a".to_string(),
        };
        eprintln!("  live-dispatch:  {label}");
    }

    // The review honesty ledger: how many sections shipped flagged. Only
    // when the review gate ran AND flagged something loud (a clean review adds no
    // noise). The body markers are the per-section detail; this is the doc-level count.
    if let Some(rv) = &artifact.review {
        if rv.loud_stale_count > 0 || rv.unverified_count > 0 || rv.gap_count > 0 {
            eprintln!(
                "  review:         {} loud-stale, {} not-verified, {} needs-input section(s) (markers in the document)",
                rv.loud_stale_count, rv.unverified_count, rv.gap_count
            );
        }
    }

    eprintln!();
}

/// Render the PRINT-ONLY reconcile proposal as a human-readable diff.
///
/// PURE (no I/O): takes the target label, the base page version (at fetch time),
/// and the patch; returns the multi-line block the caller writes to STDERR. Kept
/// pure so it is exhaustively unit-testable and so the stdout-cleanliness
/// invariant (the markdown is the ONLY thing on stdout) is auditable — this fn
/// never touches stdout.
///
/// Shape:
///   - A header naming the target, the base version, and the counts.
///   - One line per OP to replace: the section locator (level + 1-based ordinal)
///     and the contradicted claim that triggered it (`reason`). The op does not
///     carry the heading TEXT (it lives in the storage anchor, an apply-time
///     detail), so we show the structural locator + the claim, which is the
///     load-bearing "what + why".
///   - One line per SKIPPED op: the heading (when known) and the reason, marked
///     "routed to human".
///   - A closing note that this is a PROPOSAL only — re-fetch + apply manually,
///     `--apply` coming soon.
///
/// Never panics on an empty patch (it cannot be reached with one — the server
/// returns `None` for an all-empty patch — but the fn stays total regardless).
/// ANSI colors for the stderr review output — ON only when stderr is a real
/// terminal (a human is watching). When stderr is redirected/piped, `color()` is
/// a no-op so a captured log never gets `\033[..` escape garbage. Zero deps:
/// `std::io::IsTerminal` (Rust 1.70+) + raw SGR codes. This is the "redirect
/// catch" — colors to a TTY, plain to a file.
fn stderr_is_tty() -> bool {
    use std::io::IsTerminal;
    std::io::stderr().is_terminal()
}

/// Wrap `s` in an SGR color when stderr is a TTY; otherwise return it plain.
/// `code` is the SGR number (31=red, 32=green, 90=grey).
fn color(s: &str, code: u8, tty: bool) -> String {
    if tty {
        format!("\x1b[{code}m{s}\x1b[0m")
    } else {
        s.to_string()
    }
}

fn format_reconcile_proposal(
    target: &str,
    base_version: Option<i64>,
    patch: &ReconcilePatchResponse,
) -> String {
    use std::fmt::Write as _;
    let tty = stderr_is_tty();
    let mut out = String::new();
    let n = patch.ops.len();
    let m = patch.skipped_ops.len();
    let version = base_version
        .map(|v| v.to_string())
        .unwrap_or_else(|| "unknown".to_string());

    let _ = writeln!(
        out,
        "\n  Reconcile proposal for {target} (base version {version}): \
         {n} section(s) to replace, {m} routed to human. \
         PRINT-ONLY — re-fetch + apply manually (--apply coming soon)."
    );

    if !patch.ops.is_empty() {
        let _ = writeln!(out, "  sections to replace ({n}):");
        for op in &patch.ops {
            // 1-based ordinal for human display.
            let _ = writeln!(
                out,
                "    §h{} #{}: {}",
                op.heading_level,
                op.heading_ordinal + 1,
                op.reason
            );
            // Colored before→after line diff (red `-` old, green `+` new) — the
            // "show me what you'd change" view. We render the READABLE MARKDOWN
            // forms (`## FedRAMP`, `1. Shell into…`) so the diff is prose lines,
            // not the Confluence storage XHTML wall (one giant `<ac:…>` line).
            // The SPLICE still uses the storage bytes server-side — this is display
            // only. Fall back to storage if an older server omitted the markdown
            // (the serde-default leaves them empty).
            let before = if op.anchor_markdown.trim().is_empty() {
                op.anchor_storage.as_str()
            } else {
                op.anchor_markdown.as_str()
            };
            let after = if op.new_section_markdown.trim().is_empty() {
                op.new_section_storage.as_str()
            } else {
                op.new_section_markdown.as_str()
            };
            for line in before.lines() {
                let _ = writeln!(out, "      {}", color(&format!("- {line}"), 31, tty));
            }
            for line in after.lines() {
                let _ = writeln!(out, "      {}", color(&format!("+ {line}"), 32, tty));
            }
        }
    }

    if !patch.skipped_ops.is_empty() {
        let _ = writeln!(out, "  routed to human ({m}):");
        for sk in &patch.skipped_ops {
            let heading = sk.heading.as_deref().unwrap_or("(unlocated section)");
            let _ = writeln!(out, "    - {heading}: {}", sk.reason);
        }
    }

    out
}

/// Strip leading markdown hashes + whitespace from a heading line for a clean
/// label; a `None`/empty heading (the preamble) reads as "(preamble)".
fn merge_heading_label(heading: Option<&str>) -> String {
    match heading {
        Some(h) => {
            let stripped = h.trim_start_matches('#').trim();
            if stripped.is_empty() { "(preamble)".to_string() } else { stripped.to_string() }
        }
        None => "(preamble)".to_string(),
    }
}

/// Render the merged-doc change-map to STDERR (stdout already carries the
/// CLEAN merged doc). This is the "what would I lose by copy-pasting" answer in
/// under a second:
///   - a COUNT HEADER (N updated · M new · K unchanged · [S needs-review] · T total),
///     where unchanged + updated + skipped == T accounts for every existing
///     section (nothing hidden); plus
///   - per-section lines in document order, each prefixed with a STABLE
///     `reconcile:<status>` token so a CI step can `grep 'reconcile:'` the stderr
///     and gate on the change-map. On a TTY the status is colored; redirected it is
///     plain (the grep token survives either way). The diff bodies are NOT echoed
///     here — stdout's merged doc already carries the applied text; this is the
///     glance, not the diff (the web shows the word-level red/green).
fn format_merge_glance(target: &str, manifest: &MergeManifestResponse) -> String {
    use std::fmt::Write as _;
    let tty = stderr_is_tty();
    let mut out = String::new();

    // Count header. The pieces are colored on a TTY; the `existing_total`
    // denominator is the exhaustiveness proof.
    let updated = color(&format!("{} updated", manifest.updated_count), 33, tty);
    let new = color(&format!("{} new", manifest.new_count), 32, tty);
    let unchanged = color(&format!("{} unchanged", manifest.unchanged_count), 90, tty);
    let _ = writeln!(
        out,
        "\n  Merged doc for {target} — copy stdout over the existing page; nothing below is lost."
    );
    if manifest.skipped_count > 0 {
        let needs = color(&format!("{} needs review", manifest.skipped_count), 31, tty);
        let _ = writeln!(
            out,
            "  change-map: {updated} · {new} · {unchanged} · {needs} · {} existing section(s).",
            manifest.existing_total
        );
    } else {
        let _ = writeln!(
            out,
            "  change-map: {updated} · {new} · {unchanged} · {} existing section(s).",
            manifest.existing_total
        );
    }

    // Per-section glance, document order. Each line carries a stable
    // `reconcile:<status>` token (greppable by CI) followed by the heading.
    for op in &manifest.ops {
        match op {
            MergeOpResponse::Unchanged { heading, .. } => {
                let label = merge_heading_label(heading.as_deref());
                let _ = writeln!(out, "    {} {label}", color("reconcile:unchanged", 90, tty));
            }
            MergeOpResponse::Updated { heading, .. } => {
                let label = merge_heading_label(heading.as_deref());
                let _ = writeln!(out, "    {} {label}", color("reconcile:updated", 33, tty));
            }
            MergeOpResponse::New { heading, .. } => {
                let label = merge_heading_label(heading.as_deref());
                let _ = writeln!(out, "    {} {label}", color("reconcile:new", 32, tty));
            }
            MergeOpResponse::Skipped { heading, reason } => {
                let label = merge_heading_label(heading.as_deref());
                let _ = writeln!(
                    out,
                    "    {} {label} — left unchanged: {reason}",
                    color("reconcile:needs-review", 31, tty)
                );
            }
        }
    }

    out
}

/// B-T6 — render the support critic's grounding verdict to stderr: the claims no
/// source supports (fabrication) and the spurious NEEDS-INPUT (gaps the sources
/// actually cover). Advisory — the doc still shipped; this just surfaces what to
/// double-check. Colored on a TTY (amber/grey), plain when redirected.
fn format_grounding(g: &GroundingResponse) -> String {
    use std::fmt::Write as _;
    let tty = stderr_is_tty();
    let mut out = String::new();
    if !g.unsupported_claims.is_empty() {
        let header = format!(
            "\n  ⚠ {} claim(s) could not be grounded — marked NEEDS INPUT in the document (no source backs them; not stated as fact):",
            g.unsupported_claims.len()
        );
        let _ = writeln!(out, "{}", color(&header, 33, tty));
        for c in &g.unsupported_claims {
            let loc = c.heading.as_deref().map(|h| format!(" [{h}]")).unwrap_or_default();
            let _ = writeln!(out, "    - {}{loc}", c.claim);
            if let Some(note) = c.note.as_deref() {
                let _ = writeln!(out, "      {}", color(note, 90, tty));
            }
        }
    }
    if !g.preexisting_unverified.is_empty() {
        let header = format!(
            "\n  {} pre-existing claim(s) in your document are unverified — left untouched (your content, not this update's; you may want to review):",
            g.preexisting_unverified.len()
        );
        let _ = writeln!(out, "{}", color(&header, 90, tty));
        for c in &g.preexisting_unverified {
            let loc = c.heading.as_deref().map(|h| format!(" [{h}]")).unwrap_or_default();
            let _ = writeln!(out, "    - {}{loc}", c.claim);
        }
    }
    if !g.spurious_needs_input.is_empty() {
        let _ = writeln!(
            out,
            "  {} NEEDS-INPUT marker(s) flag a gap the sources DO cover (review — may be over-cautious):",
            g.spurious_needs_input.len()
        );
        for topic in &g.spurious_needs_input {
            let _ = writeln!(out, "    - {topic}");
        }
    }
    if !g.unsupported_claims.is_empty()
        || !g.preexisting_unverified.is_empty()
        || !g.spurious_needs_input.is_empty()
    {
        let _ = writeln!(
            out,
            "  ({} of {} claims grounded)",
            g.supported_count, g.checked_count
        );
    }
    out
}

// ═══════════════════════════════════════════════════════════════════════════
// Feedback commands
// ═══════════════════════════════════════════════════════════════════════════

async fn submit_quick_feedback(
    server_url: &str,
    episode_id: Option<&str>,
    feedback: i16,
    api_key: Option<&str>,
) -> Result<()> {
    let client = reqwest::Client::new();

    let (url, body) = match episode_id {
        Some(eid) => (
            format!("{}/api/v1/feedback", server_url),
            serde_json::json!({ "episode_id": eid, "feedback": feedback }),
        ),
        None => (
            format!("{}/api/v1/feedback/latest", server_url),
            serde_json::json!({ "feedback": feedback }),
        ),
    };

    let mut request = client.post(&url).json(&body);

    if let Some(key) = api_key {
        request = request.header("Authorization", format!("Bearer {}", key));
    }

    let response = request.send().await?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await?;
        anyhow::bail!("Server error ({}): {}", status, body);
    }

    let _result: FeedbackResponse = response.json().await?;

    let emoji = if feedback == 1 { "👍" } else { "👎" };
    println!("{} Feedback recorded.", emoji);

    Ok(())
}

/// Phase A — mark the Nth source (1-based, from the last printed answer) as not
/// relevant. Resolves the source's stable document_id from the local last-answer
/// cache and sends it as `source_ref`.
async fn submit_source_feedback(
    server_url: &str,
    episode_id_override: Option<&str>,
    source_n: usize,
    api_key: Option<&str>,
) -> Result<()> {
    let last = read_last_answer().ok_or_else(|| anyhow::anyhow!(
        "No recent answer cached. Ask a question first, then `thumbsdown --source N`."
    ))?;
    if source_n == 0 || source_n > last.sources.len() {
        anyhow::bail!(
            "Source {} out of range — the last answer had {} source(s).",
            source_n, last.sources.len()
        );
    }
    let (doc_id, title) = &last.sources[source_n - 1];
    if doc_id.is_empty() {
        anyhow::bail!("Source {} ({}) has no stable id and can't be pinned.", source_n, title);
    }
    let episode_id = episode_id_override
        .map(str::to_string)
        .or(last.episode_id)
        .ok_or_else(|| anyhow::anyhow!("No episode id available for the last answer."))?;

    let body = serde_json::json!({
        "episode_id": episode_id,
        "feedback": -1,
        "reason": "not_relevant",
        "source_ref": { "kind": "rag", "key": doc_id, "cached_source_index": source_n - 1 },
    });
    let client = reqwest::Client::new();
    let mut request = client.post(format!("{}/api/v1/feedback", server_url)).json(&body);
    if let Some(key) = api_key {
        request = request.header("Authorization", format!("Bearer {}", key));
    }
    let response = request.send().await?;
    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await?;
        anyhow::bail!("Server error ({}): {}", status, body);
    }
    let _: FeedbackResponse = response.json().await?;
    println!("👎 Marked source {} (\"{}\") not relevant.", source_n, title);
    Ok(())
}

async fn submit_feedback(server_url: &str, episode_id: &str, rating: &str, api_key: Option<&str>) -> Result<()> {
    let feedback: i16 = match rating {
        "up" | "1" | "thumbsup"     =>  1,
        "down" | "-1" | "thumbsdown" => -1,
        _ => anyhow::bail!("Rating must be 'up' or 'down'"),
    };

    let client = reqwest::Client::new();
    let body = serde_json::json!({ "episode_id": episode_id, "feedback": feedback });

    let mut request = client.post(format!("{}/api/v1/feedback", server_url)).json(&body);

    if let Some(key) = api_key {
        request = request.header("Authorization", format!("Bearer {}", key));
    }

    let response = request.send().await?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await?;
        anyhow::bail!("Server error ({}): {}", status, body);
    }

    let result: FeedbackResponse = response.json().await?;
    println!("Feedback submitted (status: {}).", result.status);

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// Freshness
// ═══════════════════════════════════════════════════════════════════════════

async fn show_freshness(server_url: &str, space: Option<&str>, api_key: Option<&str>) -> Result<()> {
    let client = reqwest::Client::new();

    let mut url = format!("{}/api/v1/freshness", server_url);
    if let Some(s) = space {
        url = format!("{}?space={}", url, s);
    }

    let mut request = client.get(&url);
    if let Some(key) = api_key {
        request = request.header("Authorization", format!("Bearer {}", key));
    }

    let response = request.send().await?;
    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await?;
        anyhow::bail!("Server error ({}): {}", status, body);
    }

    let report: FreshnessReportResponse = response.json().await?;
    let summary = &report.summary;

    let scope = report.space.as_deref().unwrap_or("All spaces");
    println!();
    println!("  Freshness Report: {}", scope);
    println!("  {} docs | avg {:.1} | {} fresh | {} review | {} stale | {} outdated",
        summary.total_docs, summary.avg_score, summary.fresh, summary.review, summary.stale, summary.outdated);
    println!();

    if report.documents.is_empty() {
        println!("  No scored documents yet. Run a consolidation pass first.");
        return Ok(());
    }

    println!("  {:<6} {:<9} {:<50} {:<12} URL",
        "Score", "Status", "Title", "Last Edited");
    println!("  {}", "-".repeat(110));

    for doc in &report.documents {
        let status_colored = match doc.status.as_str() {
            "fresh"        => format!("\x1b[32m{:<12}\x1b[0m", doc.status),
            "needs_review" => format!("\x1b[33m{:<12}\x1b[0m", doc.status),
            "stale"        => format!("\x1b[38;5;208m{:<12}\x1b[0m", doc.status),
            "outdated"     => format!("\x1b[31m{:<12}\x1b[0m", doc.status),
            _              => format!("{:<12}", doc.status),
        };

        let edited = doc.last_edited_at.as_deref()
            .and_then(|s| s.get(..10))
            .unwrap_or("unknown");

        let title = if doc.title.chars().count() > 48 {
            let truncated: String = doc.title.chars().take(45).collect();
            format!("{}...", truncated)
        } else {
            doc.title.clone()
        };

        println!("  {:<6.1} {} {:<50} {:<12} {}",
            doc.total_score, status_colored, title, edited, doc.source_url);
    }

    println!();
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// Analytics
// ═══════════════════════════════════════════════════════════════════════════

fn feedback_indicator(avg_feedback: f32) -> &'static str {
    if avg_feedback > 0.0 { "\x1b[32m+\x1b[0m" }
    else if avg_feedback < 0.0 { "\x1b[31m-\x1b[0m" }
    else { " " }
}

fn truncate_display(text: &str, max_chars: usize) -> String {
    if text.chars().count() > max_chars {
        let t: String = text.chars().take(max_chars - 3).collect();
        format!("{}...", t)
    } else {
        text.to_string()
    }
}

fn print_top_queries(queries: &[TopQueryResponse]) {
    if queries.is_empty() {
        return;
    }
    println!("  Top Queries:");
    for (i, q) in queries.iter().take(10).enumerate() {
        let fb = feedback_indicator(q.avg_feedback);
        let display = truncate_display(&q.query_text, 60);
        println!("  {}. {} [{}x] {}", i + 1, fb, q.count, display);
    }
    println!();
}

fn print_doc_gaps(gaps: &[DocGapResponse]) {
    if gaps.is_empty() {
        return;
    }
    println!("  \x1b[33mDoc Gaps (unanswered/negative feedback):\x1b[0m");
    for (i, gap) in gaps.iter().take(10).enumerate() {
        let display = truncate_display(&gap.label, 60);
        println!("  {}. [{}x] {}", i + 1, gap.occurrence_count, display);
    }
    println!();
}

fn print_retrieved_docs(docs: &[RetrievedDocResponse]) {
    if docs.is_empty() {
        return;
    }
    println!("  Most Referenced Docs:");
    for (i, doc) in docs.iter().take(10).enumerate() {
        let fb = feedback_indicator(doc.avg_feedback);
        let display = truncate_display(&doc.title, 45);
        println!("  {}. {} [{}x] {}", i + 1, fb, doc.retrieval_count, display);
    }
    println!();
}

async fn show_analytics(server_url: &str, days: i64, api_key: Option<&str>) -> Result<()> {
    let client = reqwest::Client::new();
    let url = format!("{}/api/v1/analytics?days={}", server_url, days);

    let mut request = client.get(&url);
    if let Some(key) = api_key {
        request = request.header("Authorization", format!("Bearer {}", key));
    }

    let response = request.send().await?;
    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await?;
        anyhow::bail!("Server error ({}): {}", status, body);
    }

    let report: AnalyticsResponse = response.json().await?;

    println!();
    println!("  Analytics Report (last {} days)", days);
    println!("  {} queries | {} users | {:.0}% positive feedback",
        report.total_queries, report.unique_users, report.positive_feedback_pct);
    println!();

    print_top_queries(&report.top_queries);

    if !report.top_intents.is_empty() {
        let intent_parts: Vec<String> = report.top_intents.iter()
            .map(|i| format!("{}: {}", i.intent, i.count))
            .collect();
        println!("  Intents: {}", intent_parts.join(" | "));
        println!();
    }

    print_doc_gaps(&report.doc_gaps);
    print_retrieved_docs(&report.most_retrieved_docs);

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// Autopilot commands
// ═══════════════════════════════════════════════════════════════════════════

async fn handle_autopilot(server_url: &str, action: AutopilotAction, api_key: Option<&str>) -> Result<()> {
    match action {
        AutopilotAction::Summary => autopilot_summary(server_url, api_key).await,
        AutopilotAction::Gaps { limit } => autopilot_gaps(server_url, limit, api_key).await,
        AutopilotAction::Analyze => autopilot_analyze(server_url, api_key).await,
        AutopilotAction::Drafts { status } => autopilot_drafts(server_url, status.as_deref(), api_key).await,
        AutopilotAction::Generate { cluster_id } => autopilot_generate(server_url, &cluster_id, api_key).await,
        AutopilotAction::Dismiss { cluster_id } => autopilot_dismiss(server_url, &cluster_id, api_key).await,
        AutopilotAction::Publish { draft_id, target } => autopilot_publish(server_url, &draft_id, target.as_deref(), api_key).await,
    }
}

async fn autopilot_summary(server_url: &str, api_key: Option<&str>) -> Result<()> {
    let client = reqwest::Client::new();
    let mut request = client.get(format!("{}/api/v1/autopilot/summary", server_url));
    if let Some(key) = api_key {
        request = request.header("Authorization", format!("Bearer {}", key));
    }

    let response = request.send().await?;
    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await?;
        anyhow::bail!("Server error ({}): {}", status, body);
    }

    let summary: AutopilotSummaryResponse = response.json().await?;

    println!();
    println!("  Autopilot Summary");
    println!("  ─────────────────────────────────────");
    println!("  Total gap clusters:  {}", summary.total_gaps);
    println!("  Open gaps:           {}", summary.open_gaps);
    println!("  Critical gaps:       \x1b[31m{}\x1b[0m", summary.critical_gaps);
    println!("  Drafts generated:    {}", summary.drafts_generated);
    println!("  Drafts published:    \x1b[32m{}\x1b[0m", summary.drafts_published);
    if let Some(ref ts) = summary.last_analysis_at {
        println!("  Last analysis:       {}", ts.get(..19).unwrap_or(ts));
    }
    println!();

    Ok(())
}

async fn autopilot_gaps(server_url: &str, limit: i64, api_key: Option<&str>) -> Result<()> {
    let client = reqwest::Client::new();
    let mut request = client.get(format!("{}/api/v1/autopilot/gaps?limit={}", server_url, limit));
    if let Some(key) = api_key {
        request = request.header("Authorization", format!("Bearer {}", key));
    }

    let response = request.send().await?;
    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await?;
        anyhow::bail!("Server error ({}): {}", status, body);
    }

    let gaps: Vec<GapClusterResponse> = response.json().await?;

    println!();
    if gaps.is_empty() {
        println!("  No documentation gaps detected. Autopilot needs usage data (ask questions, give feedback).");
        println!();
        return Ok(());
    }

    println!("  Documentation Gaps ({} clusters)", gaps.len());
    println!();

    for (i, gap) in gaps.iter().enumerate() {
        let severity_colored = match gap.severity.as_str() {
            "critical" => format!("\x1b[31m{}\x1b[0m", gap.severity.to_uppercase()),
            "high"     => format!("\x1b[38;5;208m{}\x1b[0m", gap.severity.to_uppercase()),
            "medium"   => format!("\x1b[33m{}\x1b[0m", gap.severity.to_uppercase()),
            _          => gap.severity.to_uppercase(),
        };

        println!("  {}. [{}] {} ({} queries, avg confidence: {:.2})",
            i + 1, severity_colored, gap.label, gap.query_count, gap.avg_confidence);
        if let Some(description) = gap.description.as_deref().filter(|d| !d.is_empty()) {
            println!("     {}", description);
        }

        if !gap.sample_queries.is_empty() {
            let samples: Vec<String> = gap.sample_queries.iter().take(3)
                .map(|q| format!("\"{}\"", q))
                .collect();
            println!("     Samples: {}", samples.join(", "));
        }
        println!("     ID: {}  |  docbrain autopilot generate {}", gap.id, gap.id);
        println!();
    }

    Ok(())
}

async fn autopilot_analyze(server_url: &str, api_key: Option<&str>) -> Result<()> {
    let client = reqwest::Client::new();
    let mut request = client.post(format!("{}/api/v1/autopilot/analyze", server_url));
    if let Some(key) = api_key {
        request = request.header("Authorization", format!("Bearer {}", key));
    }

    println!("  Running gap analysis...");

    let response = request.send().await?;
    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await?;
        anyhow::bail!("Server error ({}): {}", status, body);
    }

    let result: serde_json::Value = response.json().await?;
    let count = result["new_clusters"].as_i64().unwrap_or(0);

    println!("  Done. {} new gap clusters created.", count);
    if count > 0 {
        println!("  Run `docbrain autopilot gaps` to view them.");
    }
    println!();

    Ok(())
}

async fn autopilot_drafts(server_url: &str, status: Option<&str>, api_key: Option<&str>) -> Result<()> {
    let client = reqwest::Client::new();
    let mut url = format!("{}/api/v1/autopilot/drafts", server_url);
    if let Some(s) = status {
        url = format!("{}?status={}", url, s);
    }

    let mut request = client.get(&url);
    if let Some(key) = api_key {
        request = request.header("Authorization", format!("Bearer {}", key));
    }

    let response = request.send().await?;
    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await?;
        anyhow::bail!("Server error ({}): {}", status, body);
    }

    let drafts: Vec<DraftResponse> = response.json().await?;

    println!();
    if drafts.is_empty() {
        println!("  No drafts yet. Generate one with: docbrain autopilot generate <cluster-id>");
        println!();
        return Ok(());
    }

    println!("  Auto-Generated Drafts ({} total)", drafts.len());
    println!();

    for (i, draft) in drafts.iter().enumerate() {
        let status_colored = match draft.status.as_str() {
            "pending_review" => format!("\x1b[33m{}\x1b[0m", draft.status),
            "approved"       => format!("\x1b[36m{}\x1b[0m", draft.status),
            "published"      => format!("\x1b[32m{}\x1b[0m", draft.status),
            "rejected"       => format!("\x1b[31m{}\x1b[0m", draft.status),
            _                => draft.status.clone(),
        };

        println!("  {}. {} [{}] (type: {}, quality: {:.2})",
            i + 1, draft.title, status_colored, draft.content_type, draft.quality_score.unwrap_or(0.0));
        println!("     ID: {}", draft.id);

        let preview: String = draft.content.lines().take(2)
            .map(|l| {
                if l.chars().count() > 80 {
                    let t: String = l.chars().take(77).collect();
                    format!("{}...", t)
                } else {
                    l.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("
     ");
        if !preview.is_empty() {
            println!("     {}", preview);
        }
        println!();
    }

    Ok(())
}

async fn autopilot_generate(server_url: &str, cluster_id: &str, api_key: Option<&str>) -> Result<()> {
    let client = reqwest::Client::new();
    let mut request = client.post(format!("{}/api/v1/autopilot/generate/{}", server_url, cluster_id));
    if let Some(key) = api_key {
        request = request.header("Authorization", format!("Bearer {}", key));
    }

    println!("  Generating draft for cluster {}...", &cluster_id[..8.min(cluster_id.len())]);

    let response = request.send().await?;
    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await?;
        anyhow::bail!("Server error ({}): {}", status, body);
    }

    let result: serde_json::Value = response.json().await?;
    let title        = result["title"].as_str().unwrap_or("Untitled");
    let content_type = result["content_type"].as_str().unwrap_or("unknown");
    let quality      = result["quality_score"].as_f64().unwrap_or(0.0);

    println!("  Draft generated: \"{}\" (type: {}, quality: {:.2})", title, content_type, quality);
    println!("  View with: docbrain autopilot drafts");
    println!();

    Ok(())
}

async fn autopilot_dismiss(server_url: &str, cluster_id: &str, api_key: Option<&str>) -> Result<()> {
    let client = reqwest::Client::new();
    let mut request = client.post(format!("{}/api/v1/autopilot/gaps/{}/dismiss", server_url, cluster_id));
    if let Some(key) = api_key {
        request = request.header("Authorization", format!("Bearer {}", key));
    }

    let response = request.send().await?;
    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await?;
        anyhow::bail!("Server error ({}): {}", status, body);
    }

    println!("  Gap cluster dismissed.");
    println!();

    Ok(())
}

async fn autopilot_publish(server_url: &str, draft_id: &str, target: Option<&str>, api_key: Option<&str>) -> Result<()> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .build()?;
    let mut url = format!("{}/api/v1/autopilot/drafts/{}/publish", server_url, draft_id);
    if let Some(t) = target {
        url.push_str(&format!("?target={}", t));
    }
    let mut request = client.post(&url);
    if let Some(key) = api_key {
        request = request.header("Authorization", format!("Bearer {}", key));
    }

    println!("  Publishing draft {}...", &draft_id[..draft_id.len().min(8)]);
    let response = request.send().await?;
    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await?;
        anyhow::bail!("Server error ({}): {}", status, body);
    }

    let json: serde_json::Value = response.json().await?;
    let published_url = json["published_url"].as_str().unwrap_or("(unknown)");
    let target_name = target.unwrap_or("auto-routed");

    println!("  \x1b[32m✓\x1b[0m Draft published to {} target", target_name);
    println!("  URL: {}", published_url);
    println!();

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// Admin commands
// ═══════════════════════════════════════════════════════════════════════════

async fn handle_admin(server_url: &str, action: AdminAction, api_key: &str) -> Result<()> {
    match action {
        AdminAction::Ingest { action } => match action {
            AdminIngestAction::Trigger { sources } => {
                admin_ingest_trigger(server_url, sources.as_deref(), api_key).await
            }
        },
        AdminAction::Access { action } => match action {
            AdminAccessAction::Coverage { json } => admin_access_coverage(server_url, json, api_key).await,
        },
    }
}

async fn admin_access_coverage(server_url: &str, json: bool, api_key: &str) -> Result<()> {
    let response = reqwest::Client::new()
        .get(format!("{}/api/v1/access/coverage", server_url))
        .header("X-Api-Key", api_key)
        .send()
        .await
        .context("request access coverage")?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        anyhow::bail!("Server error ({}): {}", status, body);
    }
    let report: serde_json::Value = response.json().await.context("parse access coverage report")?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report).context("render access coverage report")?);
        return Ok(());
    }
    print!("{}", render_access_coverage(&report));
    Ok(())
}

fn render_access_coverage(report: &serde_json::Value) -> String {
    let dash = || "-".to_string();
    let secs = |v: &serde_json::Value| v.as_f64().map(|a| format!("{a:.0}s")).unwrap_or_else(dash);
    let count = |v: &serde_json::Value| v.as_i64().map(|n| n.to_string()).unwrap_or_else(dash);
    // FAILED counts scopes whose latest read failed; MEMBER P99 is the membership evidence age.
    let mut out = format!(
        "  {:<16} {:<12} {:>9} {:>10} {:>10} {:>6} {:>9} {:>10}  {}\n",
        "SOURCE", "MODEL", "DOCUMENTS", "CAPTURED", "UNCAPTURED", "FAILED", "P99 AGE", "MEMBER P99", "NOTE"
    );
    for s in report["sources"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
        let pct = s["captured_pct"].as_f64().map(|p| format!("{p:.2}%")).unwrap_or_else(dash);
        // A source with no evidence model captures nothing, so it has no "uncaptured" count either.
        let uncaptured = if s["captured_pct"].is_null() { dash() } else { count(&s["uncaptured_documents"]) };
        out.push_str(&format!(
            "  {:<16} {:<12} {:>9} {:>10} {:>10} {:>6} {:>9} {:>10}  {}\n",
            s["source"].as_str().unwrap_or("?"),
            s["permission_model"].as_str().unwrap_or("?"),
            s["documents"].as_i64().unwrap_or(0),
            pct,
            uncaptured,
            count(&s["failed_scopes"]),
            secs(&s["measured_age_p99"]),
            secs(&s["membership_age_p99"]),
            s["note"].as_str().unwrap_or(""),
        ));
    }
    out
}

async fn admin_ingest_trigger(
    server_url: &str,
    sources: Option<&str>,
    api_key: &str,
) -> Result<()> {
    #[derive(serde::Serialize)]
    struct Req<'a> {
        #[serde(skip_serializing_if = "Option::is_none")]
        sources: Option<&'a str>,
    }
    #[derive(serde::Deserialize)]
    struct Resp {
        status: String,
        message: String,
    }

    let client = reqwest::Client::new();
    let response = client
        .post(format!("{}/api/v1/admin/ingest/trigger", server_url))
        .header("X-Api-Key", api_key)
        .json(&Req { sources })
        .send()
        .await?;

    let status = response.status();
    if status == reqwest::StatusCode::CONFLICT {
        println!("  An ingest job is already running. Try again later.");
        return Ok(());
    }
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        anyhow::bail!("Server error ({}): {}", status, body);
    }

    let resp: Resp = response.json().await?;
    println!("  Status:  {}", resp.status);
    println!("  {}", resp.message);
    println!();
    println!("  Tip: watch progress with `kubectl logs -f deployment/docbrain-server`");

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// Subscription license status
//
// A dumb HTTP passthrough: GET the server's answer, print it. No
// verification, counting or signing logic belongs here — the server already
// did that and this just relays what it said.
// ═══════════════════════════════════════════════════════════════════════════

#[derive(serde::Deserialize)]
struct LicenseSourceResponse {
    kind: String,
    path: Option<String>,
}

#[derive(serde::Deserialize)]
struct LicenseCertificateResponse {
    org_name: String,
    band: String,
    declared_engineers: i64,
    expires_at: i64,
}

#[derive(serde::Deserialize)]
struct RenewalNoticeResponse {
    days_remaining: i64,
    urgency: String,
}

#[derive(serde::Deserialize)]
struct LicenseResponse {
    state: String,
    source: LicenseSourceResponse,
    warning: Option<String>,
    reason: Option<String>,
    certificate: Option<LicenseCertificateResponse>,
    renewal_notice: Option<RenewalNoticeResponse>,
}

async fn handle_license(server_url: &str, action: LicenseAction, api_key: &str) -> Result<()> {
    match action {
        LicenseAction::Show => license_show(server_url, api_key).await,
        LicenseAction::Attest { export, output } => match (export, output) {
            (true, Some(path)) => attest_export(server_url, api_key, &path).await,
            (true, None) => anyhow::bail!("--export requires -o/--output FILE"),
            (false, _) => attest_show(server_url, api_key).await,
        },
    }
}

/// Prints whatever the server reports. No non-`valid` state is treated as an
/// error here — an absent, expired or invalid certificate is a normal,
/// reportable state, not a CLI failure. This command exits non-zero only for
/// actual failures: unreachable server, non-2xx response, unparseable body.
async fn license_show(server_url: &str, api_key: &str) -> Result<()> {
    use anyhow::Context;

    let client = reqwest::Client::new();
    let response = client
        .get(format!("{}/api/v1/admin/license", server_url))
        .header("Authorization", format!("Bearer {}", api_key))
        .send()
        .await
        .context("failed to reach the DocBrain server")?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        anyhow::bail!("Server error ({}): {}", status, body);
    }

    let license: LicenseResponse = response
        .json()
        .await
        .context("failed to parse license response from server")?;

    let source = match license.source.path.as_deref() {
        Some(path) => format!("{} ({})", license.source.kind, path),
        None => license.source.kind,
    };

    println!();
    println!("  Subscription: {}", license.state);
    if let Some(cert) = &license.certificate {
        let expiry = chrono::DateTime::from_timestamp(cert.expires_at, 0)
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| cert.expires_at.to_string());
        println!("  Org:          {}", cert.org_name);
        println!("  Band:         {}", cert.band);
        println!("  Expires:      {}", expiry);
        println!("  Engineers:    {}", cert.declared_engineers);
    }
    if let Some(reason) = &license.reason {
        println!("  Reason:       {}", reason);
    }
    println!("  Source:       {}", source);
    if let Some(warning) = &license.warning {
        println!("  Warning:      {}", warning);
    }
    if let Some(notice) = &license.renewal_notice {
        println!(
            "  Renewal:      {} days remaining ({} urgency)",
            notice.days_remaining, notice.urgency
        );
    }
    println!();

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// Identity attestation report
//
// A dumb HTTP passthrough, same as license_show above: GET the server's
// answer, print it (or write it to a file for --export). No counting,
// classification or signing logic belongs here — the server computed the
// report and signed the export; this only relays what it said.
//
// Exit 0 for every state the report can describe — never_computed, a stale
// snapshot, a count that disagrees with the declared figure — same reasoning
// as license_show: a non-zero exit here would invite wiring attestation into
// a CI gate or deploy check, which is the exact thing this phase is built not
// to do. Non-zero is reserved for genuine failures: unreachable server,
// non-2xx, unparseable body, or a file-write error for --export.
// ═══════════════════════════════════════════════════════════════════════════

#[derive(serde::Deserialize)]
struct AttestationSourceCountResponse {
    source: String,
    raw: i64,
    bots: i64,
    inactive: i64,
    excluded: i64,
    counted: i64,
}

#[derive(serde::Deserialize)]
struct AttestationSourceNoLongerCountedResponse {
    source: String,
    last_counted_at: String,
    last_counted: i64,
}

#[derive(serde::Deserialize)]
struct AttestationStatusResponse {
    state: String,
    computed_at: Option<String>,
    stale: Option<bool>,
    stale_after_days: Option<i64>,
    per_source: Option<Vec<AttestationSourceCountResponse>>,
    floor_count: Option<i64>,
    ceiling_count: Option<i64>,
    sources_no_longer_counted: Option<Vec<AttestationSourceNoLongerCountedResponse>>,
    declared_engineers: Option<i64>,
    consistent_with_declared: Option<bool>,
    instance_public_key: Option<String>,
}

#[derive(serde::Deserialize)]
struct AttestationExportResponse {
    export: String,
    computed_at: String,
    install_id: String,
}

/// Names every field required when `state == "ok"` that came back `None`.
/// Every field on `AttestationStatusResponse` is `Option<T>` (states other
/// than `"ok"` legitimately omit most of them), so a server-side rename of
/// e.g. `floor_count` would otherwise deserialize silently into `None` and
/// the CLI would just print a shorter report instead of failing — exactly
/// the quiet-truncation risk this function exists to catch. An empty
/// result means the response is well-formed for the `"ok"` state.
fn missing_ok_fields(report: &AttestationStatusResponse) -> Vec<&'static str> {
    if report.state != "ok" {
        return Vec::new();
    }
    let checks: [(&'static str, bool); 7] = [
        ("computed_at", report.computed_at.is_some()),
        ("stale", report.stale.is_some()),
        ("stale_after_days", report.stale_after_days.is_some()),
        ("per_source", report.per_source.is_some()),
        ("floor_count", report.floor_count.is_some()),
        ("ceiling_count", report.ceiling_count.is_some()),
        ("sources_no_longer_counted", report.sources_no_longer_counted.is_some()),
    ];
    checks.into_iter().filter(|(_, present)| !present).map(|(name, _)| name).collect()
}

/// Formats an RFC3339 timestamp the way `license_show` formats an epoch —
/// falls back to the raw string if the server ever sends something this
/// can't parse, since a display glitch isn't worth failing the command over.
fn format_attest_timestamp(iso: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(iso)
        .map(|dt| dt.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|_| iso.to_string())
}

/// Prints whatever the server reports. `never_computed` is a normal,
/// reportable state (a fresh install has nothing to show yet), not a CLI
/// failure — see the module-level exit-code note above.
async fn attest_show(server_url: &str, api_key: &str) -> Result<()> {
    use anyhow::Context;

    let client = reqwest::Client::new();
    let response = client
        .get(format!("{}/api/v1/admin/attestation", server_url))
        .header("Authorization", format!("Bearer {}", api_key))
        .send()
        .await
        .context("failed to reach the DocBrain server")?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        anyhow::bail!("Server error ({}): {}", status, body);
    }

    let report: AttestationStatusResponse = response
        .json()
        .await
        .context("failed to parse attestation response from server")?;

    let missing = missing_ok_fields(&report);
    if !missing.is_empty() {
        anyhow::bail!(
            "Server reported state \"ok\" but is missing expected field(s): {}. This usually \
             means the server renamed a field this CLI does not recognise yet — upgrade the CLI \
             rather than trust a partial report.",
            missing.join(", ")
        );
    }

    println!();

    if let Some(key) = &report.instance_public_key {
        println!("  Instance public key: {}", key);
        println!("    Give this to your vendor so they can verify your exports.");
        println!();
    }

    if report.state == "never_computed" {
        println!("  Attestation: not yet computed.");
        println!("  This is normal on a fresh install — recompute to generate the first snapshot.");
        if let Some(declared) = report.declared_engineers {
            println!("  Declared engineers: {} (nothing counted yet to compare against this)", declared);
        }
        println!();
        return Ok(());
    }

    if let Some(computed_at) = &report.computed_at {
        println!("  Computed at: {}", format_attest_timestamp(computed_at));
    }
    if report.stale == Some(true) {
        println!(
            "  Stale: snapshot is older than {} days — recompute for a current figure.",
            report.stale_after_days.unwrap_or(0)
        );
    }
    println!();

    println!(
        "  {:<20} {:>6} {:>6} {:>10} {:>10} {:>10}",
        "Source", "Raw", "Bots", "Inactive", "Excluded", "Counted"
    );
    println!("  {}", "-".repeat(70));
    for row in report.per_source.unwrap_or_default() {
        println!(
            "  {:<20} {:>6} {:>6} {:>10} {:>10} {:>10}",
            row.source, row.raw, row.bots, row.inactive, row.excluded, row.counted
        );
    }
    println!();

    if let Some(floor) = report.floor_count {
        println!("  Floor (largest single source): {}", floor);
    }
    if let Some(ceiling) = report.ceiling_count {
        println!("  Ceiling (sum across sources):   {}", ceiling);
    }

    if let Some(declared) = report.declared_engineers {
        println!("  Declared engineers:             {}", declared);
        match report.consistent_with_declared {
            Some(true) => println!("  Consistent with the declared figure."),
            Some(false) => println!("  Not consistent with the declared figure."),
            None => {}
        }
    }

    if let Some(sources_no_longer_counted) = &report.sources_no_longer_counted {
        if !sources_no_longer_counted.is_empty() {
            println!();
            println!("  Counted previously, nothing counted now:");
            println!("  (This can mean the source was disconnected, or simply that nothing was seen in the window.)");
            for d in sources_no_longer_counted {
                println!(
                    "    - {} — last counted {}, contributed {}",
                    d.source,
                    format_attest_timestamp(&d.last_counted_at),
                    d.last_counted
                );
            }
        }
    }
    println!();

    Ok(())
}

/// Writes the signed export blob to `path`. The endpoint 409s when no
/// snapshot exists yet (one is never computed inline with the request)
/// — that is reported as a plain message, not a crash, matching
/// the module-level exit-code note above.
async fn attest_export(server_url: &str, api_key: &str, path: &std::path::Path) -> Result<()> {
    use anyhow::Context;

    let client = reqwest::Client::new();
    let response = client
        .get(format!("{}/api/v1/admin/attestation/export", server_url))
        .header("Authorization", format!("Bearer {}", api_key))
        .send()
        .await
        .context("failed to reach the DocBrain server")?;

    if response.status() == reqwest::StatusCode::CONFLICT {
        println!("No attestation snapshot exists yet. Run a recompute, then retry the export.");
        return Ok(());
    }

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        anyhow::bail!("Server error ({}): {}", status, body);
    }

    let export: AttestationExportResponse = response
        .json()
        .await
        .context("failed to parse attestation export response from server")?;

    std::fs::write(path, &export.export)
        .context("writing the attestation export file")?;

    println!(
        "Wrote {} bytes of signed attestation export to {} (computed at {}).",
        export.export.len(),
        path.display(),
        format_attest_timestamp(&export.computed_at)
    );
    // Exports stay attributable to one instance: an operator running more
    // than one instance cannot tell their exports apart without it.
    println!("Instance id: {}", export.install_id);

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// CI/CD Pipeline Capture commands
// ═══════════════════════════════════════════════════════════════════════════

async fn handle_ci(server_url: &str, action: CiAction, api_key: &str) -> Result<()> {
    match action {
        CiAction::Analyze {
            pr_number,
            repo,
            pr_title,
            pr_body,
            diff_stat,
            changed_files,
            labels,
            author,
            space,
        } => {
            ci_analyze(
                server_url, api_key, pr_number, &repo, &pr_title, pr_body.as_deref(),
                diff_stat.as_deref(), changed_files.as_deref(), labels.as_deref(),
                author.as_deref(), space.as_deref(),
            )
            .await
        }
        CiAction::DeployCapture {
            service,
            version,
            environment,
            changelog,
            config_diff,
            space,
        } => {
            ci_deploy_capture(
                server_url, api_key, &service, &version, &environment,
                changelog.as_deref(), config_diff.as_deref(), space.as_deref(),
            )
            .await
        }
    }
}

#[derive(Deserialize)]
struct CiAnalyzeCliResponse {
    fragments_created: usize,
    fragments: Vec<CiFragmentCliSummary>,
    already_analyzed: bool,
}

#[derive(Deserialize)]
struct CiFragmentCliSummary {
    id: String,
    fragment_type: String,
    summary: String,
    confidence: f64,
    /// `indexed` for every returned item since #457 (the server no longer routes).
    status: String,
}

#[allow(clippy::too_many_arguments)]
async fn ci_analyze(
    server_url: &str,
    api_key: &str,
    pr_number: u64,
    repo: &str,
    pr_title: &str,
    pr_body: Option<&str>,
    diff_stat: Option<&str>,
    changed_files: Option<&str>,
    labels: Option<&str>,
    author: Option<&str>,
    space: Option<&str>,
) -> Result<()> {
    let client = reqwest::Client::new();
    let mut body = serde_json::json!({
        "pr_number": pr_number,
        "repo": repo,
        "pr_title": pr_title,
    });

    if let Some(v) = pr_body {
        body["pr_body"] = serde_json::Value::String(v.to_string());
    }
    if let Some(v) = diff_stat {
        body["diff_stat"] = serde_json::Value::String(v.to_string());
    }
    if let Some(v) = changed_files {
        body["changed_files"] = serde_json::Value::String(v.to_string());
    }
    if let Some(v) = labels {
        body["labels"] = serde_json::Value::String(v.to_string());
    }
    if let Some(v) = author {
        body["author"] = serde_json::Value::String(v.to_string());
    }
    // Left out unless given: the server's rule for no space is the general space, and a key with no
    // space limit gets the body it always got.
    if let Some(v) = space {
        body["space"] = serde_json::Value::String(v.to_string());
    }

    let response = client
        .post(format!("{}/api/v1/ci/analyze", server_url))
        .header("Authorization", format!("Bearer {}", api_key))
        .json(&body)
        .send()
        .await?;

    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await?;
        anyhow::bail!("Server error ({}): {}", status, text);
    }

    let result: CiAnalyzeCliResponse = response.json().await?;

    println!();
    if result.already_analyzed {
        println!("  PR already analyzed — no new fragments created.");
    } else if result.fragments_created == 0 {
        println!("  No knowledge fragments extracted (trivial PR).");
    } else {
        println!("  \x1b[32m{}\x1b[0m fragment(s) extracted from PR", result.fragments_created);
        println!();
        for frag in &result.fragments {
            let status_color = match frag.status.as_str() {
                "indexed" => "\x1b[32m", // green
                _ => "\x1b[90m",         // gray
            };
            println!(
                "  [{:<9}] {:.2} {}{}{}",
                frag.fragment_type,
                frag.confidence,
                status_color,
                frag.status,
                "\x1b[0m"
            );
            println!("             {}", frag.summary);
            println!("             id: {}", frag.id);
            println!();
        }
    }

    Ok(())
}

#[derive(Deserialize)]
struct DeployCaptureCliResponse {
    fragment_id: Option<String>,
    summary: String,
}

#[allow(clippy::too_many_arguments)]
async fn ci_deploy_capture(
    server_url: &str,
    api_key: &str,
    service: &str,
    version: &str,
    environment: &str,
    changelog: Option<&str>,
    config_diff: Option<&str>,
    space: Option<&str>,
) -> Result<()> {
    let client = reqwest::Client::new();
    let mut body = serde_json::json!({
        "service": service,
        "version": version,
        "environment": environment,
    });

    if let Some(v) = changelog {
        body["changelog"] = serde_json::Value::String(v.to_string());
    }
    if let Some(v) = config_diff {
        body["config_diff"] = serde_json::Value::String(v.to_string());
    }
    // As in `ci_analyze`: left out unless given.
    if let Some(v) = space {
        body["space"] = serde_json::Value::String(v.to_string());
    }

    let response = client
        .post(format!("{}/api/v1/ci/deploy-capture", server_url))
        .header("Authorization", format!("Bearer {}", api_key))
        .json(&body)
        .send()
        .await?;

    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await?;
        anyhow::bail!("Server error ({}): {}", status, text);
    }

    let result: DeployCaptureCliResponse = response.json().await?;

    println!();
    if let Some(ref id) = result.fragment_id {
        println!("  \x1b[32m✓\x1b[0m Deploy captured: {}", result.summary);
        println!("    fragment id: {}", id);
    } else {
        println!("  {}", result.summary);
    }
    println!();

    Ok(())
}



// ═══════════════════════════════════════════════════════════════════════════
// Evidence bundles — verify / why / tables (OFFLINE) + export (network)
// ═══════════════════════════════════════════════════════════════════════════

use docbrain_evidence::{
    chain_heads_for_bundle, read_records, verify_bundle, RecordHeader, Verdict, VerdictReport,
};

/// CLI-level error exit code (NOT a verdict — 0/1/2 are the three verdicts).
/// A missing/unreadable file, a bad argument, or a failed local write.
const EXIT_CLI_ERROR: i32 = 3;

/// The CI gate. Reads a diff, names the repository it is in, asks the server
/// what it would falsify there, reports, and sets the process exit code.
///
/// # Exit codes — the same vocabulary `generate` established
///
/// - `0` nothing at risk, or `--warn-only` with nothing left uncertain
/// - `2` a POLICY exit: the check ran fine and found something. Fail the step.
/// - `3` [`EXIT_CLI_ERROR`]: the check could not run, or ran and could not
///   tell — no repository name, a repository DocBrain does not read, claims
///   it cannot tie to a repository, an old server. `--warn-only` never turns
///   a 3 into a 0: "could not tell" is never shown as clean.
///
/// The 2/3 split is the point. "Your documentation is now wrong" and "DocBrain
/// was unreachable" must never arrive as the same signal: the first should stop
/// a merge, the second is an infrastructure problem that must not masquerade as
/// a clean build — nor as a documentation failure someone will "fix" by
/// deleting the step.
///
/// stdout carries the report (JSON with `--json`) and nothing else, so it can be
/// piped; diagnostics go to stderr. Same discipline as `generate`.
async fn check_claims(
    server_url: &str,
    diff_arg: &str,
    json: bool,
    warn_only: bool,
    repo_flag: Option<&str>,
    api_key: Option<&str>,
) -> Result<()> {
    use anyhow::Context as _;
    use std::io::Read as _;

    // Reading the diff is part of "could not run", so it exits 3 like every
    // other such failure rather than letting anyhow propagate to 1. Three codes
    // are a contract a CI author can hold in their head; a fourth that appears
    // only for a mistyped path is how `|| true` ends up on the step.
    let read = if diff_arg == "-" {
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .context("read diff from stdin")
            .map(|_| buf)
    } else {
        std::fs::read_to_string(diff_arg)
            .context("read the --diff file")
    };
    let diff = match read {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{e:#}");
            exit_with(EXIT_CLI_ERROR);
        }
    };
    // Nothing at all on stdin is what a FAILED producer looks like in a pipe:
    // `git diff … | check-claims --diff -` without pipefail hands over an empty
    // stream when the base branch was never fetched, and "nothing to check"
    // would be a green build on a diff that was never read. A change with
    // edits or additions still prints lines, so a truly empty diff is rare,
    // and a file says it unambiguously: an empty FILE is "nothing removed".
    if diff_arg == "-" && diff.trim().is_empty() {
        eprintln!(
            "uncheckable: the diff read from stdin is empty. If the command producing it failed (an unfetched base branch is the usual cause: fetch it, or check out with full history), fix that; if this change really touches no file, write the diff to a file and pass that."
        );
        exit_with(EXIT_CLI_ERROR);
    }

    // The name is made here, on the runner; only the canonical name is sent.
    let env = |k: &str| std::env::var(k).ok();
    let runner = repository::Runner {
        env: &env,
        origin: &repository::git_origin,
        ssh_hostname: &repository::ssh_hostname,
    };
    let (repo, from) = match repository::derive(repo_flag, &runner) {
        Ok(found) => found,
        Err(why) => {
            eprintln!("{why}");
            exit_with(EXIT_CLI_ERROR);
        }
    };
    let repo = repo.to_string();
    eprintln!("repository: {repo} (from {})", from.label());

    let client = reqwest::Client::new();
    let mut req = client
        .post(format!("{server_url}/api/v1/premises/check"))
        .json(&serde_json::json!({ "diff": diff, "repository": repo }));
    if let Some(k) = api_key {
        req = req.bearer_auth(k);
    }

    // Any failure to ASK is exit 3, never 2 — see the note above.
    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            eprintln!("could not reach DocBrain at {server_url}: {e}");
            exit_with(EXIT_CLI_ERROR);
        }
    };
    if !resp.status().is_success() {
        let code = resp.status();
        let body = resp.text().await.unwrap_or_default();
        eprintln!("DocBrain returned {code}: {}", body.trim());
        exit_with(EXIT_CLI_ERROR);
    }
    let body: serde_json::Value = match resp.json().await {
        Ok(v) => v,
        Err(e) => {
            eprintln!("could not read DocBrain's answer: {e}");
            exit_with(EXIT_CLI_ERROR);
        }
    };

    // An older server ignores `repository` and answers about every repository.
    // The answer must name, byte for byte, the repository that was sent.
    if body.get("repository").and_then(serde_json::Value::as_str) != Some(repo.as_str()) {
        eprintln!("uncheckable: this DocBrain server does not scope the check to a repository; upgrade it");
        exit_with(EXIT_CLI_ERROR);
    }
    let spaces = match body.get("scoped_to_spaces") {
        None | Some(serde_json::Value::Null) => None,
        Some(v) => Some(v.as_array().map(Vec::len).unwrap_or(0)),
    };
    if spaces == Some(0) {
        if json {
            println!("{}", serde_json::to_string_pretty(&body).unwrap_or_else(|_| "{}".into()));
        }
        eprintln!("uncheckable: this key may see no spaces; nothing was checked");
        exit_with(EXIT_CLI_ERROR);
    }

    let list = |v: Option<&serde_json::Value>| v.and_then(|f| f.as_array()).cloned().unwrap_or_default();
    let findings = list(body.get("findings"));
    let not_checked = body.get("not_checked");
    let could_not_tell = list(not_checked.and_then(|n| n.get("could_not_tell")));
    let others = not_checked
        .and_then(|n| n.get("other_repositories"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let checked = body.get("paths_checked").and_then(serde_json::Value::as_u64).unwrap_or(0);
    let known = body.get("repository_known").and_then(serde_json::Value::as_bool).unwrap_or(false);
    let listed_at = body
        .get("listed_at")
        .and_then(serde_json::Value::as_str)
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.with_timezone(&chrono::Utc).format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|| "an unknown date".to_string());
    let suffix = repository::scope_suffix(spaces);
    let code = repository::exit_code(findings.len(), could_not_tell.len(), known, checked, warn_only);

    if json {
        println!("{}", serde_json::to_string_pretty(&body).unwrap_or_else(|_| "{}".into()));
    } else if checked == 0 {
        // Says which of the two empty cases this is: nothing was checked, or
        // nothing was at risk. A gate that prints "OK" when it examined zero
        // paths teaches a team to trust a check that is not running.
        println!("No removed or renamed paths in this change — nothing to check.");
    } else {
        if !findings.is_empty() {
            println!(
                "{} live documentation claim(s) about {repo} would be falsified by this change{suffix}:\n",
                findings.len()
            );
            for f in &findings {
                let s = |k: &str| f.get(k).and_then(serde_json::Value::as_str).unwrap_or("");
                println!("  {}", s("expression"));
                println!("    claimed by: {}", s("claimed_by"));
                if !s("url").is_empty() {
                    println!("    page:       {}", s("url"));
                }
                match f.get("successor").and_then(serde_json::Value::as_str) {
                    Some(to) => println!("    fix:        this change renames it to {to}"),
                    // Said out loud rather than left blank: a deletion with no
                    // stated destination is a decision for a human, not a gap for
                    // DocBrain to fill with a guess.
                    None => println!("    fix:        not automatic — the change does not say where it went"),
                }
                println!();
            }
        }
        if !could_not_tell.is_empty() && known {
            println!(
                "DocBrain cannot tell whether {} claim(s) on these paths are about {repo}{suffix}:\n",
                could_not_tell.len()
            );
        }
        // One group per reason, each with its one action; every claim named.
        let reason_of = |c: &serde_json::Value| c.get("reason").and_then(serde_json::Value::as_str).unwrap_or("unknown").to_string();
        let mut reasons: Vec<String> = repository::REASON_ORDER.iter().map(|r| r.to_string()).collect();
        for c in &could_not_tell {
            let r = reason_of(c);
            if !reasons.contains(&r) {
                reasons.push(r);
            }
        }
        for reason in &reasons {
            let group: Vec<&serde_json::Value> = could_not_tell.iter().filter(|c| &reason_of(c) == reason).collect();
            if group.is_empty() {
                continue;
            }
            println!("{}", repository::group_line(reason, group.len(), &repo, &listed_at));
            for c in group {
                let s = |k: &str| c.get(k).and_then(serde_json::Value::as_str).unwrap_or("");
                let place = if s("url").is_empty() { s("premise_id") } else { s("url") };
                println!("  {}  {}  ({place})", s("expression"), s("claimed_by"));
            }
            println!();
        }
        if !known && could_not_tell.is_empty() {
            println!("{}", repository::group_line("repository_unknown", 0, &repo, &listed_at));
        }
        if findings.is_empty() && could_not_tell.is_empty() && known {
            println!(
                "Checked {checked} removed path(s) about {repo} (listing from {listed_at}); no live documentation claims affected{suffix}."
            );
        }
        if others > 0 {
            println!("{others} claim(s) about other repositories name these paths{suffix}.");
        }
    }

    match code {
        2 => eprintln!(
            "Documentation claim(s) falsified — exiting non-zero. Pass --warn-only to report without failing."
        ),
        3 if !known => eprintln!("uncheckable: DocBrain reads no repository named {repo}."),
        3 => eprintln!("uncheckable: some claims on these paths could not be tied to {repo}; see above."),
        _ => {}
    }
    exit_with(code);
}

async fn handle_evidence(action: EvidenceAction, server_url: &str, api_key: Option<&str>) -> Result<()> {
    match action {
        EvidenceAction::Verify { bundle, against, json } => {
            // Never returns — sets the process exit code to the verdict.
            evidence_verify(&bundle, against.as_deref(), json);
        }
        EvidenceAction::Why { record, bundle } => {
            evidence_why(&record, &bundle);
        }
        EvidenceAction::Tables { bundle, out } => {
            evidence_tables(&bundle, &out);
        }
        EvidenceAction::Export { range, framework, preset, out } => {
            // The ONLY networked evidence subcommand — returns normally (exit
            // 0 on success, anyhow error → exit 1).
            evidence_export(server_url, api_key, range.as_deref(), framework.as_deref(), preset.as_deref(), &out).await
        }
    }
}

/// Read a `.dbev` file, or print a CLI error to stderr and exit 3. A missing
/// or unreadable file is a CLI-level failure, never a verdict.
fn read_bundle_or_exit(path: &std::path::Path) -> Vec<u8> {
    match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("error: cannot read the bundle: {e}");
            std::process::exit(EXIT_CLI_ERROR);
        }
    }
}

/// Flush stdout (block-buffered when piped) before a hard `process::exit`,
/// which does not run destructors or flush on its own.
fn exit_with(code: i32) -> ! {
    std::io::stdout().flush().ok();
    std::process::exit(code);
}

// ---- verify (verdict-bearing: MUST be perfect) ----

/// The outcome of a `--against` cross-bundle comparison over the overlapping
/// journal range. `Consistent`/`Fork` are only ever computed when BOTH
/// bundles independently verify VALID.
enum AgainstOutcome {
    /// Overlapping positions all agree — the chains are prefix-compatible.
    Consistent { shared: usize },
    /// Same journal (shared genesis identity) and a shared position carries
    /// DIFFERENT heads: cryptographic proof of a forked journal.
    Fork { position: u64 },
    /// No overlapping positions — no claim either way.
    NotComparable,
    /// The two bundles are DIFFERENT journals (distinct genesis signing
    /// keys). A head disagreement here is NOT a fork — it is expected between
    /// unrelated journals — so no consistency claim is made and no adverse
    /// verdict is asserted (e.g. the operator grabbed the wrong earlier file).
    DifferentJournals,
    /// One bundle is not VALID, so no consistency claim can be made.
    NotValid { which: &'static str, verdict: Verdict },
    /// Both VALID but the heads could not be re-derived (structurally
    /// unreachable — a VALID verdict means the bootstrap already succeeded —
    /// but handled rather than unwrapped).
    Error { detail: String },
}

/// Verify `bundle` offline, optionally cross-check against an EARLIER bundle,
/// print the report, and exit with the verdict's code (fork forces exit 1).
/// Never returns.
fn evidence_verify(bundle: &std::path::Path, against: Option<&std::path::Path>, json: bool) -> ! {
    let bytes = read_bundle_or_exit(bundle);
    let report = verify_bundle(&bytes);

    let Some(earlier_path) = against else {
        // Plain verify: output shape is IDENTICAL to the standalone
        // `docbrain-verify` binary.
        if json {
            println!("{}", serde_json::to_string_pretty(&report.to_json()).unwrap_or_default());
        } else {
            print!("{}", report.render_human());
        }
        exit_with(report.verdict.exit_code());
    };

    let earlier_bytes = read_bundle_or_exit(earlier_path);
    let earlier_report = verify_bundle(&earlier_bytes);
    let outcome = compare_against(&bytes, &earlier_bytes, &report, &earlier_report);

    if json {
        let out = serde_json::json!({
            "bundle": report.to_json(),
            "against": against_json(&earlier_report, &outcome),
        });
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
    } else {
        print!("{}", report.render_human());
        print_against_human(earlier_path, &earlier_report, &outcome);
    }

    // A proven fork is cryptographic proof of tampering across the pair — it
    // forces a failing exit even if THIS bundle alone verifies VALID.
    let code = match outcome {
        AgainstOutcome::Fork { .. } => Verdict::Tampered.exit_code(),
        _ => report.verdict.exit_code(),
    };
    exit_with(code);
}

/// Compare two bundles' per-position heads over their overlapping range. The
/// genesis anchor (position 0, all-zero head — a universal constant carrying
/// no journal identity) is excluded, so "consistent" always rests on at least
/// one real shared position. Both bundles must be VALID first; otherwise no
/// claim is made.
fn compare_against(
    bundle_bytes: &[u8],
    earlier_bytes: &[u8],
    report: &VerdictReport,
    earlier_report: &VerdictReport,
) -> AgainstOutcome {
    if report.verdict != Verdict::Valid {
        return AgainstOutcome::NotValid { which: "this bundle", verdict: report.verdict };
    }
    if earlier_report.verdict != Verdict::Valid {
        return AgainstOutcome::NotValid { which: "the --against bundle", verdict: earlier_report.verdict };
    }

    let a = match chain_heads_for_bundle(bundle_bytes) {
        Ok(h) => h,
        Err(e) => return AgainstOutcome::Error { detail: e.to_string() },
    };
    let b = match chain_heads_for_bundle(earlier_bytes) {
        Ok(h) => h,
        Err(e) => return AgainstOutcome::Error { detail: e.to_string() },
    };

    // Identity gate FIRST (the narrowing that keeps FORK an honest accusation):
    // a head disagreement only proves a FORK when both bundles are the SAME
    // journal — i.e. share the genesis signing key (the immutable, self-signed
    // TOFU root). Between DIFFERENT journals a head disagreement is expected,
    // not fraud, so it can never be reported as a fork. A real intra-journal
    // fork still shares the genesis key and is still caught below; a
    // post-compromise successor-genesis lineage is different-genesis → the
    // safe "different journals / not-comparable" answer.
    if a.genesis_identity != b.genesis_identity {
        return AgainstOutcome::DifferentJournals;
    }

    // Map earlier bundle's positions → head, excluding the genesis anchor.
    let earlier_by_pos: std::collections::HashMap<u64, [u8; 32]> =
        b.heads.iter().filter(|(p, _)| *p != 0).copied().collect();

    let mut shared = 0usize;
    let mut fork_at: Option<u64> = None;
    for (pos, head) in a.heads.iter().filter(|(p, _)| *p != 0) {
        if let Some(other) = earlier_by_pos.get(pos) {
            shared += 1;
            if other != head {
                // Report the LOWEST forking position for a stable message.
                fork_at = Some(fork_at.map_or(*pos, |f| f.min(*pos)));
            }
        }
    }

    match (fork_at, shared) {
        (Some(position), _) => AgainstOutcome::Fork { position },
        (None, 0) => AgainstOutcome::NotComparable,
        (None, shared) => AgainstOutcome::Consistent { shared },
    }
}

const AGAINST_CAVEAT: &str =
    "Note: two bundles handed over together can both come from the same clean fork. A \
consistency claim only holds if you (the relying party) retained the earlier bundle \
independently, at the earlier time.";

fn print_against_human(earlier_path: &std::path::Path, earlier_report: &VerdictReport, outcome: &AgainstOutcome) {
    println!("\n--against {} (verdict: {})", earlier_path.display(), earlier_report.verdict.as_str());
    match outcome {
        AgainstOutcome::Consistent { shared } => {
            println!("Cross-check: consistent — {shared} overlapping position(s) agree; the chains are prefix-compatible.");
            println!("{AGAINST_CAVEAT}");
        }
        AgainstOutcome::Fork { position } => {
            println!("Cross-check: FORK DETECTED at position {position} — the two bundles carry different heads for the same position. This is cryptographic proof of a forked journal.");
        }
        AgainstOutcome::NotComparable => {
            println!("Cross-check: not-comparable — the two bundles' exported ranges do not overlap. No consistency claim is made either way.");
        }
        AgainstOutcome::DifferentJournals => {
            println!("Cross-check: different journals — the two bundles have distinct genesis signing keys, so they are not the same journal. not-comparable; no consistency claim is made either way (and this is NOT a fork).");
        }
        AgainstOutcome::NotValid { which, verdict } => {
            println!("Cross-check: skipped — {which} is {} (not VALID). No consistency claim is made.", verdict.as_str());
        }
        AgainstOutcome::Error { detail } => {
            println!("Cross-check: could not compare ({detail}). No consistency claim is made.");
        }
    }
}

fn against_json(earlier_report: &VerdictReport, outcome: &AgainstOutcome) -> serde_json::Value {
    let (result, mut extra) = match outcome {
        AgainstOutcome::Consistent { shared } => ("consistent", serde_json::json!({ "shared_positions": shared, "caveat": AGAINST_CAVEAT })),
        AgainstOutcome::Fork { position } => ("fork_detected", serde_json::json!({ "fork_position": position })),
        AgainstOutcome::NotComparable => ("not_comparable", serde_json::json!({})),
        AgainstOutcome::DifferentJournals => ("different_journals", serde_json::json!({ "note": "distinct genesis signing keys; not the same journal, not a fork" })),
        AgainstOutcome::NotValid { which, verdict } => ("skipped", serde_json::json!({ "reason": format!("{which} is {}", verdict.as_str()) })),
        AgainstOutcome::Error { detail } => ("error", serde_json::json!({ "detail": detail })),
    };
    extra["result"] = serde_json::json!(result);
    extra["earlier_verdict"] = serde_json::json!(earlier_report.verdict.as_str());
    extra
}

// ---- why (offline; refuses non-VALID; lower-criticality rendering) ----

fn evidence_why(record: &str, bundle: &std::path::Path) -> ! {
    let bytes = read_bundle_or_exit(bundle);
    let report = verify_bundle(&bytes);
    if report.verdict != Verdict::Valid {
        eprintln!(
            "refusing to explain a {} bundle — never render record content from an unverified bundle.",
            report.verdict.as_str()
        );
        eprintln!("Reason: {}", report.dominant.detail);
        exit_with(Verdict::CannotVerify.exit_code());
    }

    let records = match read_records(&bytes) {
        Ok(r) => r,
        Err(e) => {
            // Unreachable after a VALID verdict; handled, not unwrapped.
            eprintln!("error: bundle verified VALID but records could not be read: {e}");
            exit_with(EXIT_CLI_ERROR);
        }
    };

    let Some(primary) = find_record(&records, record) else {
        eprintln!("No record in this bundle matches the record given (tried journal position and record-body id).");
        exit_with(0);
    };

    render_why(primary, &records);
    exit_with(0);
}

/// Find the record a `why` selector names: a bare integer matches a journal
/// position; anything else matches a record-body id field (`id`, `premise_id`,
/// `fragment_id`).
fn find_record<'a>(records: &'a [RecordHeader], selector: &str) -> Option<&'a RecordHeader> {
    if let Ok(pos) = selector.parse::<u64>()
        && let Some(r) = records.iter().find(|r| r.position == pos)
    {
        return Some(r);
    }
    records.iter().find(|r| {
        ["id", "premise_id", "fragment_id"]
            .iter()
            .any(|k| body_str(&r.body, k).as_deref() == Some(selector))
    })
}

/// A body string field, if present and a string — the graceful accessor `why`
/// uses everywhere so a missing/mistyped field is skipped, never a panic.
fn body_str(body: &serde_json::Value, key: &str) -> Option<String> {
    body.get(key).and_then(|v| v.as_str()).map(str::to_string)
}

fn render_why(primary: &RecordHeader, all: &[RecordHeader]) {
    println!("Record @position {} — {}/{} at {}", primary.position, primary.class, primary.kind, primary.at);
    println!("  actor: {}", primary.actor);

    // Fields extracted BY NAME from the record body — each printed only if
    // present (decision/fragment-created carry id/fragment_type/summary_hash/
    // routed_status; premise transitions carry the state fields; a discard
    // carries a reason). Unknown shapes simply print nothing extra.
    for (label, key) in [
        ("id", "id"),
        ("type", "fragment_type"),
        ("summary-hash", "summary_hash"),
        ("routed", "routed_status"),
        ("reason", "reason"),
        ("expression", "expression"),
        ("premise-id", "premise_id"),
        ("fragment-id", "fragment_id"),
    ] {
        if let Some(v) = body_str(&primary.body, key) {
            println!("  {label}: {v}");
        }
    }

    // "sources" — extracted by name, rendered if present (a decision may carry
    // a sources array; skipped gracefully when absent).
    if let Some(sources) = primary.body.get("sources") {
        println!("  sources: {sources}");
    }

    // premise state, when this record is itself a transition.
    if let (Some(new_state), old_state) = (body_str(&primary.body, "new_state"), body_str(&primary.body, "old_state")) {
        match old_state {
            Some(old) => println!("  premise state: {old} -> {new_state}"),
            None => println!("  premise state: -> {new_state}"),
        }
    }

    // The record's own id, used to correlate approvals and premise history.
    if let Some(id) = body_str(&primary.body, "id") {
        // approver: an `approved`-kind record whose body id matches — its
        // actor is who approved it.
        if let Some(appr) = all.iter().find(|r| r.kind == "approved" && body_str(&r.body, "id").as_deref() == Some(&id)) {
            println!("  approved by: {}", appr.actor);
        }
        // premise states referencing this record as their fragment.
        let history = premise_history_lines(&id, all);
        if !history.is_empty() {
            println!("  premise transitions ({}):", history.len());
            for line in history {
                println!("    - {line}");
            }
        }
    }
}

/// The premise history of the capture `id`, one line per record in journal order: each
/// `transition` (`old -> new`), and each `retired` record (#323) as its last line (`last ->
/// retired`). Newer records carry no expression (#457), so a line names the premise by id then.
fn premise_history_lines(id: &str, all: &[RecordHeader]) -> Vec<String> {
    all.iter()
        .filter(|r| (r.kind == "transition" || r.kind == "retired") && body_str(&r.body, "fragment_id").as_deref() == Some(id))
        .map(|t| {
            let premise = body_str(&t.body, "expression")
                .or_else(|| body_str(&t.body, "premise_id"))
                .unwrap_or_default();
            let (old, new) = if t.kind == "retired" {
                (body_str(&t.body, "last_state").unwrap_or_else(|| "?".to_string()), "retired".to_string())
            } else {
                (
                    body_str(&t.body, "old_state").unwrap_or_else(|| "?".to_string()),
                    body_str(&t.body, "new_state").unwrap_or_else(|| "?".to_string()),
                )
            };
            format!("{premise}: {old} -> {new}")
        })
        .collect()
}

#[cfg(test)]
mod premise_history_tests {
    use super::{premise_history_lines, RecordHeader};

    fn record(kind: &str, body: serde_json::Value) -> RecordHeader {
        RecordHeader {
            position: 0,
            prev_head: [0; 32],
            class: "premises".into(),
            kind: kind.into(),
            at: String::new(),
            actor: serde_json::Value::Null,
            content_hash: None,
            body,
            backfilled: false,
        }
    }

    /// Review m5: a capture's premise history ends with the claim leaving it, not at "broken".
    #[test]
    fn a_retired_record_is_the_last_line_of_a_premise_history() {
        let all = vec![
            record("transition", serde_json::json!({"premise_id": "p1", "fragment_id": "c1", "old_state": "holds", "new_state": "broken"})),
            record("transition", serde_json::json!({"premise_id": "p9", "fragment_id": "other", "old_state": "holds", "new_state": "broken"})),
            record("retired", serde_json::json!({"premise_id": "p1", "fragment_id": "c1", "last_state": "broken"})),
        ];
        assert_eq!(premise_history_lines("c1", &all), vec!["p1: holds -> broken".to_string(), "p1: broken -> retired".to_string()]);
    }
}

// ---- tables (offline; refuses non-VALID; populations CSV) ----

fn evidence_tables(bundle: &std::path::Path, out: &std::path::Path) -> ! {
    let bytes = read_bundle_or_exit(bundle);
    let report = verify_bundle(&bytes);
    if report.verdict != Verdict::Valid {
        eprintln!(
            "refusing to tabulate a {} bundle — never render record content from an unverified bundle.",
            report.verdict.as_str()
        );
        exit_with(Verdict::CannotVerify.exit_code());
    }

    let records = match read_records(&bytes) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: bundle verified VALID but records could not be read: {e}");
            exit_with(EXIT_CLI_ERROR);
        }
    };

    // Populations: record counts per (class, kind), sorted for a stable file.
    let mut populations: std::collections::BTreeMap<(String, String), u64> = std::collections::BTreeMap::new();
    for r in &records {
        *populations.entry((r.class.clone(), r.kind.clone())).or_insert(0) += 1;
    }

    // Bundle-digest header row: a plain SHA-256 of the whole `.dbev`, so the
    // CSV is tied to one specific bundle. Not a trust hash — a display digest.
    let digest = {
        use sha2::{Digest, Sha256};
        hex::encode(Sha256::digest(&bytes))
    };

    let mut csv = String::new();
    csv.push_str(&format!(
        "# bundle_sha256={digest},verdict={},range=[{},{}],records={}\n",
        report.verdict.as_str(),
        report.scope.range.0,
        report.scope.range.1,
        report.counts.records,
    ));
    csv.push_str("class,kind,count\n");
    for ((class, kind), count) in &populations {
        csv.push_str(&format!("{},{},{}\n", csv_field(class), csv_field(kind), count));
    }

    if let Err(e) = std::fs::write(out, csv.as_bytes()) {
        eprintln!("error: cannot write the CSV file: {e}");
        exit_with(EXIT_CLI_ERROR);
    }
    eprintln!("Wrote {} population row(s) to {}", populations.len(), out.display());
    exit_with(0);
}

/// Minimal RFC-4180 CSV escaping: quote a field containing a comma, quote or
/// newline; double any embedded quotes. `class`/`kind` are closed-vocabulary
/// today, but escaping keeps the CSV well-formed if that ever changes.
fn csv_field(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

// ---- export (the ONLY networked evidence subcommand) ----

async fn evidence_export(
    server_url: &str,
    api_key: Option<&str>,
    range: Option<&str>,
    framework: Option<&str>,
    preset: Option<&str>,
    out: &std::path::Path,
) -> Result<()> {
    use anyhow::Context;
    let key = api_key.ok_or_else(|| anyhow::anyhow!(
        "API key required for export. Run `docbrain login` or set DOCBRAIN_API_KEY. \
         (verify/why/tables need no key — export is the only networked evidence subcommand.)"
    ))?;

    if range.is_some() && preset.is_some() {
        anyhow::bail!("--range and --preset are alternatives; pass at most one.");
    }

    let mut body = serde_json::Map::new();
    if let Some(r) = range {
        let (start, end) = r
            .split_once(',')
            .ok_or_else(|| anyhow::anyhow!("--range must be START,END (e.g. 0,1200)"))?;
        let start: u64 = start.trim().parse().map_err(|_| anyhow::anyhow!("--range START must be a non-negative integer"))?;
        let end: u64 = end.trim().parse().map_err(|_| anyhow::anyhow!("--range END must be a non-negative integer"))?;
        body.insert("range".to_string(), serde_json::json!([start, end]));
    }
    // The API names the compliance framework `profile`.
    if let Some(f) = framework {
        body.insert("profile".to_string(), serde_json::json!(f));
    }
    if let Some(p) = preset {
        body.insert("preset".to_string(), serde_json::json!(p));
    }

    let client = reqwest::Client::new();
    let response = client
        .post(format!("{}/api/v1/evidence/export", server_url))
        .header("Authorization", format!("Bearer {}", key))
        .json(&serde_json::Value::Object(body))
        .send()
        .await
        .context("sending evidence export request to the DocBrain server")?;

    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        anyhow::bail!("evidence export failed ({}): {}", status, text);
    }

    let bytes = response.bytes().await.context("reading the exported .dbev bundle body from the server")?;
    std::fs::write(out, &bytes)
        .map_err(|e| anyhow::anyhow!("cannot write the bundle: {e}"))?;
    eprintln!("Wrote {} bytes to {}. Verify it offline: docbrain-verify {}", bytes.len(), out.display(), out.display());
    Ok(())
}


// ═══════════════════════════════════════════════════════════════════════════
// Knowledge health (kf/1)
// ═══════════════════════════════════════════════════════════════════════════


/// This deployment's kf/1 schema, over the wire.
///
/// Fetched rather than embedded: a validator that carries a schema validates against
/// whatever was true on the day it was built, and — the reason this changed on
/// 2026-09-16 — it carries whoever wrote that schema into every copy of a generic tool.
async fn fetch_kf_schema(server_url: &str, api_key: &str) -> Result<String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()?;
    let response = client
        .get(format!("{}/api/v1/health/kf-schema", server_url))
        .header("Authorization", format!("Bearer {}", api_key))
        .send()
        .await?;
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        anyhow::bail!(
            "Could not fetch the kf/1 schema from {} ({}): {}\n\
             A server older than this command does not serve it; pass `--schema <path>`.",
            server_url,
            status,
            body.trim()
        );
    }
    Ok(body)
}

/// Validate one `kf/1` object, or an array of them.
///
/// `Ok(n)` with the number of findings checked — `n` is part of the answer,
/// not decoration: `[]` is a perfectly valid `kf/1` file, and an empty one is
/// indistinguishable from a full one on the verdict alone, so the count is
/// what tells a reader whether the file they validated carried anything.
///
/// `Err` carries EVERY violation, each prefixed with the index of the finding
/// it came from, rather than stopping at the first: a person fixing a
/// 900-finding export should go round the loop once, and `[417]` is the only
/// thing that says which one to look at.
fn validate_kf_file_contents(text: &str, schema_json: &str) -> Result<usize, Vec<String>> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| vec![format!("not JSON: {e}")])?;
    // The schema now arrives from outside this binary — a file or the server — so a
    // malformed one is a runtime answer to the reader, not a panic. It used to be a
    // constant, and `expect` was right for a constant; it would be a crash here.
    let schema: serde_json::Value = serde_json::from_str(schema_json)
        .map_err(|e| vec![format!("the schema is not JSON: {e}")])?;
    let compiled = jsonschema::JSONSchema::options()
        .with_draft(jsonschema::Draft::Draft202012)
        .compile(&schema)
        .map_err(|e| vec![format!("the schema does not compile: {e}")])?;

    // An array is the export; a bare object is one finding, which is what the
    // single-finding route serves and what a person writes by hand. Anything
    // else is one item that will fail the schema's `type: object` and say so,
    // which is a better message than one this function could invent.
    let items: Vec<&serde_json::Value> = match &value {
        serde_json::Value::Array(a) => a.iter().collect(),
        v => vec![v],
    };

    let mut violations = Vec::new();
    for (i, item) in items.iter().enumerate() {
        if let Err(errs) = compiled.validate(item) {
            for e in errs {
                violations.push(format!("[{i}] {}: {}", e.instance_path, e));
            }
        }
    }
    if violations.is_empty() {
        Ok(items.len())
    } else {
        Err(violations)
    }
}

/// Which route `docbrain health findings` reads, once a format and a state
/// have been reconciled. The kf export takes no state filter, so the
/// combination that would need one cannot be built.
#[derive(Debug, PartialEq, Eq)]
enum FindingsRequest {
    /// `/health/findings/export` — every live finding as `kf/1`, under the
    /// server's own row cap, with no state filter of any kind.
    Export,
    /// `/health/findings?state=…` — the table, narrowed to one state.
    List { state: String },
}

/// Reconcile `--format` and `--state`, or say why they cannot be.
///
/// The two formats are two different endpoints, and that is not an internal
/// detail a caller can be left to discover: the export takes no state filter
/// at all. Passing one through anyway would return findings in states the
/// caller did not ask for while looking like the request had been honoured —
/// a wrong answer with no signal in it. So the pairing is refused here, with
/// the reason and the two ways out, before anything else happens.
fn findings_request(format: HealthFormat, state: Option<&str>) -> Result<FindingsRequest> {
    match (format, state) {
        (HealthFormat::Kf, Some(asked)) => anyhow::bail!(
            "--format kf exports every finding your organisation still has in front of it and \
             cannot be narrowed to one state, so `--state {asked}` would not be honoured. Drop \
             --state to export them all, or use --format table to look at one state."
        ),
        (HealthFormat::Kf, None) => Ok(FindingsRequest::Export),
        // Open is the default because it is the set waiting on someone. The
        // server owns the vocabulary and refuses anything it does not know,
        // naming what it takes — this does not keep a second copy to drift.
        (HealthFormat::Table, s) => Ok(FindingsRequest::List { state: s.unwrap_or("open").to_string() }),
    }
}

/// `docbrain health findings` — the table people read, or the `kf/1` export.
async fn health_findings(server_url: &str, api_key: &str, request: FindingsRequest) -> Result<()> {
    let client = reqwest::Client::new();
    let get = match &request {
        FindingsRequest::Export => {
            client.get(format!("{server_url}/api/v1/health/findings/export"))
        }
        // `.query` rather than a formatted URL: the state is whatever was
        // typed, and a formatted one would put it into the URL unencoded.
        FindingsRequest::List { state } => client
            .get(format!("{server_url}/api/v1/health/findings"))
            .query(&[("state", state.as_str())]),
    };

    let response = get.header("Authorization", format!("Bearer {api_key}")).send().await?;
    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await?;
        anyhow::bail!("Server error ({}): {}", status, body);
    }
    let body: serde_json::Value = response.json().await?;

    let state = match request {
        // The export is served as a bare kf/1 array. Printed as it arrived,
        // so a file written from this command is the format itself — nothing
        // of this CLI's making wrapped around it.
        FindingsRequest::Export => {
            println!("{}", serde_json::to_string_pretty(&body)?);
            return Ok(());
        }
        FindingsRequest::List { state } => state,
    };

    let findings = body["findings"].as_array().cloned().unwrap_or_default();
    if findings.is_empty() {
        println!("no {state} findings");
        return Ok(());
    }

    // `state` is a column rather than a line above the table because
    // `--state all` mixes live findings with dismissed and resolved ones, and
    // a row that does not say which it is reads as work someone still has to do.
    // Severity and reach, never `impact.score`: since #308 the score is an
    // ORDERING (a severity band plus a log-damped position for reach), so
    // printing it would put a number like 787 in front of a person and
    // invite them to compare it with a 305 as if the difference were a
    // quantity of anything. The two facts it is built from are on the wire
    // beside it and are what the rows are actually sorted by.
    println!("  {:<35}  {:<22}  {:<12}  {:<9}  {:>5}  what", "id", "type", "state", "severity", "reach");
    println!("  {}", "-".repeat(110));
    for f in &findings {
        println!(
            "  {:<35}  {:<22}  {:<12}  {:<9}  {:>5}  {}",
            f["id"].as_str().unwrap_or(""),
            f["type"].as_str().unwrap_or(""),
            f["state"].as_str().unwrap_or(""),
            f["impact"]["severity"].as_str().unwrap_or(""),
            f["impact"]["reach"].as_i64().unwrap_or(0),
            f["impact"]["human"].as_str().unwrap_or("")
        );
    }
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// Tests
// ═══════════════════════════════════════════════════════════════════════════

#[cfg(test)]
mod tests {
    /// The payload the SERVER actually sends for `POST /api/v1/auth/login`,
    /// copied from `docbrain-server`'s `LoginResponse` (main.rs:525-533):
    /// `api_key`, `key_id`, `role`, and optional `user_id` / `expires_at`.
    ///
    /// This test is the guard that never existed. The CLI expected `key` and
    /// `id`; the server has sent `api_key` and `key_id` since the day both
    /// were written (2026-02-26, `2599c8a9` and `b41f8405`). Email/password
    /// login therefore failed in every released version with
    /// `missing field 'key'`, and no test could see it because nothing ever
    /// parsed a real server payload.
    ///
    /// If the server renames these fields again, this test fails here rather
    /// than in a user's terminal.
    #[test]
    fn login_parses_the_payload_the_server_actually_sends() {
        let from_server = serde_json::json!({
            "api_key": "db_live_example_key",
            "key_id": "6f1c9c4e-0000-4000-8000-000000000001",
            "role": "editor",
            "user_id": "6f1c9c4e-0000-4000-8000-000000000002",
            "expires_at": "2026-12-31T23:59:59Z"
        });
        let parsed: super::LoginResponse =
            serde_json::from_value(from_server).expect("the server's own payload must parse");
        assert_eq!(parsed.key, "db_live_example_key");
    }

    /// `role`, `user_id` and `expires_at` are not read by the CLI, and
    /// `user_id`/`expires_at` are `skip_serializing_if` on the server — so a
    /// payload carrying only the key must still parse. Requiring a field the
    /// CLI never reads is how a client breaks for no benefit.
    #[test]
    fn login_needs_only_the_key_it_actually_uses() {
        let minimal = serde_json::json!({ "api_key": "k", "key_id": "ignored", "role": "viewer" });
        let parsed: super::LoginResponse =
            serde_json::from_value(minimal).expect("only api_key is required");
        assert_eq!(parsed.key, "k");
    }

    /// The gap the server sends a key below admin (#1207): docbrain-server's `GapClusterResponse`
    /// flattens `GapClusterPublic` and leaves out `sample_queries` and `top_feedback_notes`,
    /// which are always empty for a non-admin. Before the fix every viewer and editor got
    /// "missing field `sample_queries`". Synthetic values; the keys are the server's.
    #[test]
    fn a_gap_without_its_admin_only_fields_parses() {
        let from_server = serde_json::json!([{
            "id": "6f1c9c4e-0000-4000-8000-0000000000a1",
            "label": "Rotating the signing key",
            "description": "Questions about rotating the release signing key.",
            "query_count": 4,
            "avg_confidence": 0.31,
            "severity": "high",
            "status": "open",
            "gap_type": "missing_doc",
            "unique_users": 3,
            "negative_ratio": 0.5,
            "created_at": "2026-12-01T10:00:00Z",
            "updated_at": "2026-12-18T10:00:00Z",
            "trend": "recurring",
            "category": "Security",
            "parent_category": "Operations",
            "target_needs_human_pick": false,
            "owner_state": "attribution_off",
            "owner_gate_open": false
        }]);
        let gaps: Vec<super::GapClusterResponse> =
            serde_json::from_value(from_server).expect("a non-admin's gap must parse");
        assert_eq!(gaps.len(), 1);
        assert_eq!(gaps[0].label, "Rotating the signing key");
        assert!(gaps[0].sample_queries.is_empty());
    }

    /// An admin's gap carries the askers' questions, and the CLI keeps them.
    #[test]
    fn an_admins_gap_keeps_its_sample_queries() {
        let from_server = serde_json::json!({
            "id": "6f1c9c4e-0000-4000-8000-0000000000a2",
            "label": "Rotating the signing key",
            "description": "Questions about rotating the release signing key.",
            "query_count": 4,
            "avg_confidence": 0.31,
            "severity": "high",
            "status": "open",
            "sample_queries": ["how do I rotate the signing key", "where is the signing key kept"],
            "owner_gate_open": false
        });
        let gap: super::GapClusterResponse =
            serde_json::from_value(from_server).expect("an admin's gap must parse");
        assert_eq!(gap.sample_queries, vec!["how do I rotate the signing key", "where is the signing key kept"]);
    }

    /// A gap row's `description` column is nullable, and the server sends `null` for a row
    /// without one (#1209). Before the fix the decode failed for every role. Synthetic values.
    #[test]
    fn a_gap_with_a_null_or_missing_description_parses() {
        let with_null = serde_json::json!({
            "id": "6f1c9c4e-0000-4000-8000-0000000000a3",
            "label": "Rotating the signing key",
            "description": null,
            "query_count": 4,
            "avg_confidence": 0.31,
            "severity": "high",
            "status": "open"
        });
        let gap: super::GapClusterResponse =
            serde_json::from_value(with_null).expect("a gap with a null description must parse");
        assert_eq!(gap.label, "Rotating the signing key");
        assert!(gap.description.is_none());

        let without = serde_json::json!({
            "id": "6f1c9c4e-0000-4000-8000-0000000000a4",
            "label": "Rotating the signing key",
            "query_count": 4,
            "avg_confidence": 0.31,
            "severity": "high",
            "status": "open"
        });
        let gap: super::GapClusterResponse =
            serde_json::from_value(without).expect("a gap with no description must parse");
        assert_eq!(gap.label, "Rotating the signing key");
        assert!(gap.description.is_none());
    }

    use super::*;

    // ── Output policy (ProgressStyle::decide) ─────────────────────────
    //
    // Transient progress used to be printed to STDOUT with unconditional
    // ANSI: `print!("  \x1b[36m◆\x1b[0m ...")` plus `\r\x1b[2K` in-place
    // rewrites. Progress and the answer therefore shared one stream and
    // interleaved, splitting the answer mid-word — reproduced with stdout
    // redirected to a file and both NO_COLOR=1 and TERM=dumb set:
    //
    //   The AWS to GCP migration approach is ... GKE microservices ap
    //     ✓ Synthesizing (16808ms, 5 results)
    //   proach only.
    //
    // Progress is UI and belongs on stderr; stdout carries the answer.

    /// Machine-readable output means no progress noise at all.
    #[test]
    fn json_output_silences_progress() {
        assert_eq!(
            ProgressStyle::decide(true, false, false, true),
            ProgressStyle::Silent
        );
    }

    /// A pipe or file is not a terminal — no cursor games.
    #[test]
    fn non_terminal_gets_plain_progress() {
        assert_eq!(
            ProgressStyle::decide(false, false, false, false),
            ProgressStyle::Plain
        );
    }

    /// NO_COLOR suppresses escapes but not progress itself.
    #[test]
    fn no_color_gets_plain_progress() {
        assert_eq!(
            ProgressStyle::decide(false, true, false, true),
            ProgressStyle::Plain
        );
    }

    #[test]
    fn dumb_terminal_gets_plain_progress() {
        assert_eq!(
            ProgressStyle::decide(false, false, true, true),
            ProgressStyle::Plain
        );
    }

    #[test]
    fn interactive_terminal_gets_animated_progress() {
        assert_eq!(
            ProgressStyle::decide(false, false, false, true),
            ProgressStyle::Animated
        );
    }

    // ── What a running step is called (started_heading) ───────────────
    //
    // Every step of a phase used to be headed by the phase label, so a
    // question that called three different connectors showed the same
    // heading three times — and the heading is what a reader sees while
    // the call is still running.

    /// A step is headed by what the server called it, so two steps of one
    /// phase read as the two different things they are.
    #[test]
    fn a_step_is_headed_by_what_the_server_called_it() {
        assert_eq!(
            started_heading("live_tools", "Calling tickets/search_issues"),
            "Calling tickets/search_issues"
        );
        assert_eq!(
            started_heading("live_tools", "Calling docs/search_pages"),
            "Calling docs/search_pages"
        );
    }

    /// The same words the other surfaces show: whatever the server sends is
    /// relayed as it came, never reworded or prefixed.
    #[test]
    fn the_servers_words_are_relayed_unchanged() {
        for description in [
            "Selecting tools for this question",
            "Resolving __ownership",
            "Generating answer",
        ] {
            assert_eq!(started_heading("live_tools", description), description);
        }
    }

    /// A server that sends no words for a step still gets a heading — the
    /// phase label, which is what every step showed before.
    #[test]
    fn a_step_with_no_words_falls_back_to_the_phase_label() {
        for blank in ["", "   "] {
            assert_eq!(started_heading("live_tools", blank), "Calling live tools");
            assert_eq!(started_heading("synthesize", blank), "Synthesizing");
        }
    }

    /// Freshness markers are printed as part of the sources list on stdout, so
    /// they must be plain when colour is off — a redirected answer carrying
    /// escape codes is the same scriptability problem as the spinner, just
    /// quieter.
    /// #412: a source the server still describes as "outdated" (a released
    /// server, or an old cached answer) prints as a plain numbered line.
    #[test]
    fn a_source_line_carries_no_age_tag() {
        let s: SourceResponse = serde_json::from_value(serde_json::json!({
            "heading": null, "score": 0.5, "source_url": "https://example.invalid/p", "title": "A page",
            "freshness_status": "outdated", "freshness_score": 12.0
        }))
        .unwrap();
        assert_eq!(source_line(0, &s), "  [1] A page (score: 0.50)");
    }

    /// `--json` re-serialises each source rather than forwarding the server's
    /// bytes, so a field `SourceResponse` does not hold is dropped from the
    /// document a script parses. The capture label is the load-bearing one: it
    /// is how a reader tells a note (and how checked it is) from a document,
    /// and `evidence` already keeps it. Every key here is one the server's
    /// source entry sends; a document source carries none of the optional ones,
    /// and an absent key (even `content`, from a payload that omits it) must
    /// stay absent rather than arrive as `null`.
    #[test]
    fn every_field_a_source_arrives_with_reaches_json() {
        let wire = serde_json::json!({
            "answer": "a",
            "sources": [
                {
                    "content": "the note's words",
                    "heading": null,
                    "score": 0.5,
                    "source_url": "",
                    "title": "A note",
                    "document_id": "fragment:00000000-0000-0000-0000-0000000000a1",
                    "space": "ENG",
                    "contradiction_score": 40.0,
                    "source_edited_since_index": "2026-10-01T12:00:00Z",
                    "capture": {
                        "fragment_id": "00000000-0000-0000-0000-0000000000a1",
                        "attribution": { "writer": "summary", "from": "#ops", "link": null, "capturer": null },
                        "check": "not_checked_against_code",
                        "attribution_line": "Summarised by DocBrain from #ops",
                        "check_label": "Not checked against code"
                    }
                },
                {
                    "content": "a page's words",
                    "heading": "Setup",
                    "score": 0.25,
                    "source_url": "https://docs.example/p",
                    "title": "A page",
                    "document_id": "docs/p.md"
                },
                { "heading": null, "score": 0.1, "source_url": "https://docs.example/q", "title": "Sent without its text", "document_id": "" }
            ]
        });
        let resp: AskResponse = serde_json::from_value(wire.clone()).expect("parse");
        // The bytes `--json` prints, read back.
        let printed = serde_json::to_string_pretty(&resp).expect("serialise");
        let out: serde_json::Value = serde_json::from_str(&printed).expect("--json output parses");
        assert_eq!(out["sources"][0]["capture"]["check_label"], "Not checked against code", "--json keeps a capture's label");
        assert_eq!(out["sources"], wire["sources"], "a source reaching --json differs from the one the server sent");
    }

    /// --json wins over an interactive terminal: the caller asked for data.
    #[test]
    fn json_wins_over_interactive_terminal() {
        assert_eq!(
            ProgressStyle::decide(true, false, false, true),
            ProgressStyle::Silent
        );
    }

    #[test]
    fn admin_access_coverage_parses_with_and_without_json() {
        let cli = Cli::try_parse_from(["docbrain", "admin", "access", "coverage", "--json"]).expect("parses");
        match cli.command {
            Commands::Admin { action: AdminAction::Access { action: AdminAccessAction::Coverage { json } } } => {
                assert!(json)
            }
            _ => panic!("expected admin access coverage"),
        }
        assert!(Cli::try_parse_from(["docbrain", "admin", "access", "coverage"]).is_ok());
    }

    #[test]
    fn access_coverage_table_shows_dashes_for_sources_without_evidence() {
        let report = serde_json::json!({"sources": [
            {"source": "confluence", "permission_model": "snapshot", "documents": 3, "captured_pct": 66.67,
             "measured_age_p99": 120.4, "membership_age_p99": 95.2, "uncaptured_documents": 1, "failed_scopes": 2,
             "note": null},
            {"source": "local", "permission_model": "org_visible", "documents": 1, "captured_pct": null,
             "measured_age_p99": null, "membership_age_p99": null, "uncaptured_documents": 0, "failed_scopes": 0,
             "note": null}
        ]});
        let out = render_access_coverage(&report);
        let cells = |needle: &str| -> Vec<String> {
            let line = out.lines().find(|l| l.contains(needle)).unwrap_or_else(|| panic!("no {needle} row in {out}"));
            line.split_whitespace().map(str::to_string).collect()
        };
        assert_eq!(
            out.lines().next().expect("header").split_whitespace().collect::<Vec<_>>(),
            ["SOURCE", "MODEL", "DOCUMENTS", "CAPTURED", "UNCAPTURED", "FAILED", "P99", "AGE", "MEMBER", "P99", "NOTE"]
        );
        assert_eq!(cells("confluence"), ["confluence", "snapshot", "3", "66.67%", "1", "2", "120s", "95s"]);
        // No evidence model: nothing to capture, so nothing is "uncaptured" either.
        assert_eq!(cells("local"), ["local", "org_visible", "1", "-", "-", "0", "-", "-"]);
    }

    /// A report from a server that predates the newer fields still renders.
    #[test]
    fn access_coverage_table_renders_a_report_without_the_newer_fields() {
        let report = serde_json::json!({"sources": [
            {"source": "jira", "permission_model": "snapshot", "documents": 4, "captured_pct": 100.0,
             "measured_age_p99": 30.0, "note": "n"}
        ]});
        let out = render_access_coverage(&report);
        let row: Vec<&str> = out.lines().nth(1).expect("row").split_whitespace().collect();
        assert_eq!(row, ["jira", "snapshot", "4", "100.00%", "-", "-", "30s", "-", "n"]);
    }

    // R3 / #443: a bare `ask` is a new conversation; only `--continue` or
    // `--session <id>` follow up. `--new` is accepted and changes nothing.
    fn ask_session(args: &[&str], saved: Option<&str>) -> Option<String> {
        let mut argv = vec!["docbrain", "ask", "q"];
        argv.extend_from_slice(args);
        let cli = Cli::try_parse_from(argv).expect("ask parses");
        match cli.command {
            Commands::Ask { session, cont, .. } => {
                session_for_ask(session.as_deref(), cont, || saved.map(str::to_string))
            }
            _ => panic!("expected Commands::Ask"),
        }
    }

    #[test]
    fn a_bare_ask_starts_a_new_conversation_even_with_a_saved_one() {
        assert_eq!(ask_session(&[], Some("saved")), None);
        assert_eq!(ask_session(&["--new"], Some("saved")), None, "--new is a no-op");
    }

    #[test]
    fn continue_resends_the_saved_conversation() {
        assert_eq!(ask_session(&["--continue"], Some("saved")), Some("saved".into()));
        assert_eq!(ask_session(&["--continue"], None), None, "nothing saved: a new one");
    }

    #[test]
    fn session_continues_the_named_conversation() {
        assert_eq!(ask_session(&["--session", "abc"], Some("saved")), Some("abc".into()));
    }

    #[test]
    fn continue_and_session_cannot_be_combined() {
        assert!(
            Cli::try_parse_from(["docbrain", "ask", "q", "--continue", "--session", "abc"]).is_err()
        );
    }

    #[test]
    fn an_expired_conversation_says_how_to_start_a_new_one() {
        let msg = ask_error_message(reqwest::StatusCode::CONFLICT, "conversation expired, start a new one");
        assert!(msg.contains("without --continue"), "{msg}");
    }

    /// Whether an `ask` command line turns tools off, or the parse error.
    fn tools_off_for(args: &[&str]) -> Result<bool, clap::Error> {
        let mut argv = vec!["docbrain", "ask", "how do I deploy?"];
        argv.extend_from_slice(args);
        match Cli::try_parse_from(argv)?.command {
            Commands::Ask { tools, docs_only, .. } => Ok(tools_off(tools, docs_only)),
            _ => panic!("expected Commands::Ask"),
        }
    }

    /// `--tools on|off` is the Ask switch the console shows as "Tools on" /
    /// "Tools off" (#729). No flag leaves the choice to the server.
    #[test]
    fn ask_parses_the_tools_switch() {
        assert!(tools_off_for(&["--tools", "off"]).expect("--tools off parses"));
        assert!(tools_off_for(&["--tools=off"]).expect("--tools=off parses"));
        assert!(tools_off_for(&["--tools", "OFF"]).expect("case does not matter"));
        assert!(!tools_off_for(&["--tools", "on"]).expect("--tools on parses"));
        assert!(!tools_off_for(&[]).expect("no flag parses"), "tools are not off by default");
    }

    #[test]
    fn ask_refuses_a_tools_value_that_is_not_on_or_off() {
        for bad in [&["--tools", "maybe"][..], &["--tools", ""], &["--tools"], &["--tools", "true"]] {
            assert!(tools_off_for(bad).is_err(), "{bad:?} must be refused, not guessed");
        }
    }

    /// `--docs-only` was the first name of the same switch: scripts that pass
    /// it keep working, it is no longer advertised, and it cannot be combined
    /// with `--tools` to say two things at once.
    #[test]
    fn docs_only_still_turns_tools_off_and_is_hidden() {
        assert!(tools_off_for(&["--docs-only"]).expect("--docs-only parses"));
        assert!(tools_off_for(&["--docs-only", "--tools", "on"]).is_err());
        let help = <Cli as clap::CommandFactory>::command()
            .find_subcommand_mut("ask")
            .expect("ask subcommand")
            .render_long_help()
            .to_string();
        assert!(help.contains("--tools"), "{help}");
        assert!(!help.contains("--docs-only"), "{help}");
    }

    /// `apply_tools_off` turns the switch into the `/api/v1/ask` body's
    /// `tools_enabled` key — mirrors `buildAskBody` on the web side
    /// (web/src/lib/api.ts). Tools on must OMIT the key (never send `true`) so
    /// the server's own default and any admin master switch stay authoritative.
    #[test]
    fn apply_tools_off_omits_the_key_when_tools_are_on() {
        let mut body = serde_json::json!({ "question": "q", "stream": true });
        apply_tools_off(&mut body, false);
        assert!(body.get("tools_enabled").is_none());
    }

    #[test]
    fn apply_tools_off_sets_false_when_tools_are_off() {
        let mut body = serde_json::json!({ "question": "q", "stream": true });
        apply_tools_off(&mut body, true);
        assert_eq!(body["tools_enabled"], serde_json::Value::Bool(false));
    }

    #[test]
    fn evidence_is_asked_for_only_with_the_flag() {
        let mut body = serde_json::json!({ "question": "q", "stream": false });
        apply_evidence(&mut body, false);
        assert!(body.get("include_evidence").is_none());
        apply_evidence(&mut body, true);
        assert_eq!(body["include_evidence"], serde_json::Value::Bool(true));
    }

    #[test]
    fn a_server_that_ignored_the_evidence_flag_is_an_error_not_an_empty_list() {
        let parse = |v: serde_json::Value| serde_json::from_value::<AskResponse>(v).expect("parses");
        let older = parse(serde_json::json!({ "answer": "a" }));
        assert!(require_evidence(&older, true).is_err(), "no key while asked: refuse");
        assert!(require_evidence(&older, false).is_ok(), "not asked: nothing to check");
        let empty = parse(serde_json::json!({ "answer": "a", "evidence": [] }));
        assert!(require_evidence(&empty, true).is_ok(), "an empty list is a real answer");
        let full = parse(serde_json::json!({ "answer": "a", "evidence": [
            { "document_id": "d1", "title": "t", "source_url": "https://docs.example/d1", "text": "window" } ] }));
        let round = serde_json::to_value(&full).expect("serialise");
        assert_eq!(round["evidence"][0]["text"], "window", "--json keeps evidence when it re-serialises");
        let labelled = parse(serde_json::json!({ "answer": "a", "evidence": [
            { "document_id": "fragment:x", "title": "t", "source_url": "", "text": "note",
              "capture": { "check_label": "Not checked against code", "attribution_line": "Recorded by Ana" } } ] }));
        let round = serde_json::to_value(&labelled).expect("serialise");
        assert_eq!(round["evidence"][0]["capture"]["check_label"], "Not checked against code", "--json keeps a capture's label");
        assert!(serde_json::to_value(&full).expect("serialise")["evidence"][0].get("capture").is_none(), "a document entry has none");
        assert!(serde_json::to_value(&older).expect("serialise").get("evidence").is_none());
    }

    #[test]
    fn apply_tools_off_never_sets_true() {
        for off in [true, false] {
            let mut body = serde_json::json!({ "question": "q" });
            apply_tools_off(&mut body, off);
            assert_ne!(body.get("tools_enabled"), Some(&serde_json::Value::Bool(true)));
        }
    }

    /// The `generate` subcommand parses the full documented flag surface, and
    /// the destructured fields match what `main`'s dispatch arm reads. This is a
    /// pure arg-parse contract test — it does not hit the network.
    #[test]
    fn generate_parses_full_flag_surface() {
        let cli = Cli::try_parse_from([
            "docbrain",
            "generate",
            "runbook for cert rotation",
            "--source",
            "notes.md",
            "--source",
            "incident.log",
            "--stdin",
            "--type",
            "runbook",
            "--space",
            "OPS",
            "--target",
            "https://wiki/existing",
            "--template",
            "team.tmpl",
            "--out",
            "out.md",
            "--force",
            "--no-enrich",
            "--allow-violations",
        ])
        .expect("full generate invocation parses");

        match cli.command {
            Commands::Generate {
                ask,
                sources,
                source_urls,
                stdin,
                target,
                template,
                doc_type,
                space,
                out,
                force,
                no_enrich,
                allow_violations,
                max_regen_rounds,
            } => {
                assert_eq!(ask, "runbook for cert rotation");
                assert_eq!(
                    sources,
                    vec![PathBuf::from("notes.md"), PathBuf::from("incident.log")]
                );
                assert!(source_urls.is_empty());
                assert!(stdin);
                assert_eq!(target.as_deref(), Some("https://wiki/existing"));
                assert_eq!(template, Some(PathBuf::from("team.tmpl")));
                assert_eq!(doc_type.as_deref(), Some("runbook"));
                assert_eq!(space.as_deref(), Some("OPS"));
                assert_eq!(out, Some(PathBuf::from("out.md")));
                assert!(force);
                assert!(no_enrich);
                assert!(allow_violations);
                // Default auto-review rounds when --max-regen-rounds is
                // not passed.
                assert_eq!(max_regen_rounds, 2);
            }
            _ => panic!("expected Commands::Generate"),
        }
    }

    /// The minimal invocation: just the ask. Every optional flag defaults off /
    /// empty, matching the server's `#[serde(default)]` paths.
    #[test]
    fn generate_parses_minimal_invocation() {
        let cli = Cli::try_parse_from(["docbrain", "generate", "write the X guide"])
            .expect("minimal generate invocation parses");

        match cli.command {
            Commands::Generate {
                ask,
                sources,
                source_urls,
                stdin,
                target,
                template,
                doc_type,
                space,
                out,
                force,
                no_enrich,
                allow_violations,
                max_regen_rounds,
            } => {
                assert_eq!(ask, "write the X guide");
                assert!(sources.is_empty());
                assert!(source_urls.is_empty());
                assert!(!stdin);
                assert!(target.is_none());
                assert!(template.is_none());
                assert!(doc_type.is_none());
                assert!(space.is_none());
                assert!(out.is_none());
                assert!(!force, "force defaults off");
                assert!(!no_enrich);
                assert!(!allow_violations);
                assert_eq!(max_regen_rounds, 2, "default auto-review rounds");
            }
            _ => panic!("expected Commands::Generate"),
        }
    }

    // ── — the CLI auto-review loop's pure helpers ──────────────────────
    fn flag(claim: &str, evidence: &[&str]) -> DraftFreshnessFlagResponse {
        DraftFreshnessFlagResponse {
            claim: claim.to_string(),
            evidence_cited: evidence.iter().map(|s| s.to_string()).collect(),
            note: None,
        }
    }

    #[test]
    fn flag_keys_are_evidence_order_independent() {
        // Two flags citing the same evidence in different order have the SAME
        // identity (the key sorts evidence). So a reworded claim over the same
        // evidence does NOT look like a new flag.
        let a = regen_flag_keys(&[flag("X uses LastPass", &["doc-2", "doc-1"])]);
        let b = regen_flag_keys(&[flag("LastPass is used by X", &["doc-1", "doc-2"])]);
        assert_eq!(a, b, "same evidence (any order) ⇒ same flag identity");
    }

    #[test]
    fn convergence_detects_a_resolved_flag() {
        // Round prior had {ev=[d1]} and {ev=[d2]}; next has only {ev=[d2]}. The
        // first flag resolved ⇒ progress (resolved_any = true).
        let prior = regen_flag_keys(&[flag("c1", &["d1"]), flag("c2", &["d2"])]);
        let next = regen_flag_keys(&[flag("c2 reworded", &["d2"])]);
        let resolved_any = prior.iter().any(|k| !next.contains(k));
        assert!(resolved_any, "a previously-flagged claim cleared");
    }

    #[test]
    fn convergence_plateau_when_nothing_resolved() {
        // Next round still flags the SAME evidence (plus a NEW one). No prior key
        // cleared ⇒ plateau (resolved_any = false), even though the count grew.
        let prior = regen_flag_keys(&[flag("c1", &["d1"])]);
        let next = regen_flag_keys(&[flag("c1 reworded", &["d1"]), flag("c3", &["d3"])]);
        let resolved_any = prior.iter().any(|k| !next.contains(k));
        assert!(!resolved_any, "no prior flag cleared ⇒ plateau, despite a new flag appearing");
    }

    #[test]
    fn regen_feedback_is_bounded_and_lists_claims() {
        // Many long flags ⇒ feedback enumerates a capped subset, summarizes the
        // rest, and never exceeds the server's 2000-byte bound.
        let long = "claim ".repeat(100);
        let flags: Vec<_> = (0..20).map(|i| flag(&format!("{long} {i}"), &["d"])).collect();
        let fb = build_regen_feedback(&flags);
        assert!(fb.len() <= 2_000, "feedback stays under the server bound, got {}", fb.len());
        assert!(fb.contains("CONTRADICTS"), "feedback frames the task");
        assert!(fb.contains("more flagged claim"), "summarizes the overflow");
    }

    #[test]
    fn regen_feedback_lists_each_claim_when_few() {
        let flags = vec![flag("GitHub uses LastPass TOTP", &["d1"]), flag("Port is 8080", &["d2"])];
        let fb = build_regen_feedback(&flags);
        assert!(fb.contains("GitHub uses LastPass TOTP"));
        assert!(fb.contains("Port is 8080"));
        assert!(!fb.contains("more flagged claim"), "no overflow summary when few");
    }

    // ── / — the --target wrong-flag guard host check ──────
    #[test]
    fn non_augmentable_source_urls_are_recognized() {
        // Slack threads + GitHub PR/file CANNOT be augmented in place — passing one
        // to --target with no --source is the mistake the guard catches.
        assert!(is_non_augmentable_source_url(
            "https://example.slack.com/archives/C036KEST91A/p1781281610117499"
        ));
        assert!(is_non_augmentable_source_url("https://github.com/acme/repo/pull/42"));
        assert!(is_non_augmentable_source_url("https://www.github.com/acme/repo/blob/main/x.md"));
        // Case + port + query tolerated (host parsed up to / : ?).
        assert!(is_non_augmentable_source_url("HTTPS://Acme.Slack.com:443/archives/C1/p1?x=2"));
    }

    #[test]
    fn augmentable_and_plain_targets_are_left_alone() {
        // A Confluence/Atlassian page IS the augment target —
        // `--target <confluence>` with no sources is the PRIMARY augment-by-corpus
        // flow and must NEVER be flagged. (These previously asserted the OPPOSITE.)
        assert!(!is_non_augmentable_source_url("https://acme.atlassian.net/browse/PROJ-1"));
        assert!(!is_non_augmentable_source_url(
            "https://acme.atlassian.net/wiki/spaces/X/pages/123/Title"
        ));
        // A plain reference, a wiki shortname, or an unknown host → legit augment
        // target, guard must NOT fire.
        assert!(!is_non_augmentable_source_url("runbooks/cert-rotation")); // plain ref
        assert!(!is_non_augmentable_source_url("https://wiki.internal.example/x")); // unknown host
        assert!(!is_non_augmentable_source_url("CERT-ROTATION")); // doc key
        assert!(!is_non_augmentable_source_url("")); // empty
        assert!(!is_non_augmentable_source_url("ftp://github.com/x")); // not http(s)
        // A host that merely CONTAINS a known token but isn't it → no match.
        assert!(!is_non_augmentable_source_url("https://github.com.evil.example/x"));
        assert!(!is_non_augmentable_source_url("https://notslack.com/x"));
    }

    /// The ask is a required positional — omitting it is a parse error, not a
    /// silent empty-ask request.
    #[test]
    fn generate_requires_the_ask() {
        let err = Cli::try_parse_from(["docbrain", "generate"]);
        assert!(err.is_err(), "generate with no ask must fail to parse");
    }

    /// A `GeneratedArtifact` JSON from the server (snake_case, all fields)
    /// round-trips into the CLI's response struct, including the precomputed
    /// `has_error_severity` flag that drives the exit code.
    #[test]
    fn artifact_response_deserializes_server_shape() {
        let json = serde_json::json!({
            "markdown": "# Title body",
            "doc_type": "runbook",
            "provenance": [{"section": "Overview", "source_ids": ["c1", "c2"]}],
            "needs_input": ["what is the rollback step?"],
            "skipped_sources": [{"label": "jira", "reason": "tool not connected"}],
            "quality": {
                "score": 0.42,
                "violations": [
                    {"rule_name": "missing_section", "severity": "error", "message": "no Steps section"}
                ],
                "has_error_severity": true
            }
        });
        let artifact: GeneratedArtifactResponse =
            serde_json::from_value(json).expect("artifact deserializes");
        assert_eq!(artifact.doc_type, "runbook");
        assert!((artifact.quality.score.expect("score present") - 0.42).abs() < f64::EPSILON);
        assert_eq!(artifact.needs_input.len(), 1);
        assert_eq!(artifact.skipped_sources[0].label, "jira");
        assert_eq!(artifact.quality.violations[0].rule_name, "missing_section");
        assert!(artifact.quality.has_error_severity);
    }

    // ── Coverage + honest trust headline ────────────────────────────

    /// The MOAT wire fields (coverage rows, distinct_sources, unverified_live_only,
    /// and the grounding count fields incl. supported_high_count + degraded) all
    /// deserialize off the server's snake_case artifact JSON.
    #[test]
    fn artifact_response_deserializes_moat_fields() {
        let json = serde_json::json!({
            "markdown": "# Title",
            "doc_type": "runbook",
            "quality": {"score": 0.9, "violations": [], "has_error_severity": false},
            "distinct_sources": 11,
            "unverified_live_only": false,
            "coverage": [
                {"tool": "confluence_search", "status": "hit", "doc_count": 7},
                {"tool": "jira_search", "status": "hit", "doc_count": 2},
                {"tool": "github_search", "status": "not_connected", "doc_count": 0}
            ],
            "grounding": {
                "checked_count": 11,
                "supported_count": 9,
                "supported_high_count": 8,
                "total_blocks": 14,
                "unchecked_count": 3,
                "degraded": []
            }
        });
        let a: GeneratedArtifactResponse =
            serde_json::from_value(json).expect("moat artifact deserializes");
        assert_eq!(a.distinct_sources, 11);
        assert!(!a.unverified_live_only);
        assert_eq!(a.coverage.len(), 3);
        assert_eq!(a.coverage[0].status, "hit");
        assert_eq!(a.coverage[0].doc_count, 7);
        let g = a.grounding.expect("grounding present");
        assert_eq!(g.supported_high_count, Some(8));
        assert_eq!(g.total_blocks, 14);
        assert_eq!(g.unchecked_count, 3);
        assert!(g.degraded.is_empty());
    }

    /// BlindSpot HIGH regression: a grounding report that is PRESENT and NON-degraded
    /// but OMITS `supported_high_count` (an old/persisted server predating the
    /// tier-split) must render "verification unavailable", NEVER a false
    /// "0 of N verified". The bug was `supported_high_count: usize` + serde-default,
    /// which collapsed an absent field to a genuine-looking `0`. Now `Option` →
    /// absent deserializes to `None` → the unavailable branch.
    #[test]
    fn pre_tier_split_grounding_renders_unavailable_not_zero_verified() {
        let json = serde_json::json!({
            "markdown": "# Title",
            "doc_type": "runbook",
            "quality": {"score": 0.9, "violations": [], "has_error_severity": false},
            "grounding": {
                "checked_count": 11,
                "supported_count": 9,
                // supported_high_count INTENTIONALLY ABSENT (old server)
                "degraded": []
            }
        });
        let a: GeneratedArtifactResponse =
            serde_json::from_value(json).expect("pre-tier-split artifact deserializes");
        let g = a.grounding.as_ref().expect("grounding present");
        assert_eq!(
            g.supported_high_count, None,
            "absent supported_high_count must deserialize to None, not Some(0)"
        );
        // The non-degraded arm now propagates the Option directly: None → unavailable.
        let verified = match a.grounding.as_ref() {
            Some(g) if !g.degraded.is_empty() => None,
            Some(g) => g.supported_high_count,
            None => None,
        };
        assert_eq!(verified, None, "old-server grounding → verification unavailable");
        let out = render_trust_summary(0, 0, 0, verified, 11, 0, 0, false);
        assert!(
            !out.contains("0 of 11"),
            "must NOT render a false '0 of N verified' for an old-server report: {out}"
        );
        assert!(out.to_lowercase().contains("unavailable"), "expected 'unavailable': {out}");
    }

    /// An OLD server that omits the MOAT fields still deserializes — serde-default
    /// leaves coverage empty, scalars 0, the bool false. (Break-lens case ii.)
    #[test]
    fn artifact_response_old_server_no_moat_fields() {
        let json = serde_json::json!({
            "markdown": "# Title",
            "doc_type": "runbook",
            "quality": {"score": 0.9, "violations": [], "has_error_severity": false}
        });
        let a: GeneratedArtifactResponse =
            serde_json::from_value(json).expect("old-shape artifact deserializes");
        assert!(a.coverage.is_empty());
        assert_eq!(a.distinct_sources, 0);
        assert!(!a.unverified_live_only);
    }

    /// Happy path: a coverage line ("Searched N sources across M tools") AND a real
    /// verified count ("8 of 11 ... verified").
    #[test]
    fn cli_trust_summary_shows_coverage_and_verified() {
        let out = render_trust_summary(
            /* distinct_sources */ 11,
            /* contributed_tools */ 4,
            /* searched_tools */ 6,
            /* verified */ Some(8),
            /* checked */ 11,
            /* total_blocks */ 14,
            /* needs_input */ 0,
            /* unverified_live_only */ false,
        );
        assert!(out.contains("Searched"), "coverage verb: {out}");
        assert!(out.contains("11 sources"), "distinct sources: {out}");
        assert!(out.contains("4 tools"), "contributed tools: {out}");
        assert!(out.contains("8 of 11"), "verified ratio: {out}");
        assert!(out.contains("verified"), "verified label: {out}");
    }

    /// Honesty invariant: verified=None (degraded/absent critic) renders
    /// "verification unavailable" and emits NO fabricated number on that line.
    #[test]
    fn cli_trust_summary_unavailable_when_degraded() {
        let out = render_trust_summary(11, 4, 6, None, 0, 0, 0, false);
        assert!(
            out.contains("verification unavailable"),
            "unavailable wording: {out}"
        );
        // No fabricated "N of M ... verified" number on the verification line.
        assert!(
            !out.contains("of 0 checkable") && !out.contains("0 of"),
            "must not fabricate a verified number: {out}"
        );
    }

    /// The unverified-live-only banner appears when the flag is set.
    #[test]
    fn cli_trust_summary_unverified_live_only_banner() {
        let out = render_trust_summary(3, 1, 2, Some(0), 4, 4, 0, true);
        let lower = out.to_lowercase();
        assert!(lower.contains("unverified"), "unverified word: {out}");
        assert!(lower.contains("live"), "live word: {out}");
    }

    /// Break-lens case ii: searched_tools == 0 ⇒ the coverage line is OMITTED
    /// (no meaningless "Searched 0 sources across 0 tools").
    #[test]
    fn cli_trust_summary_omits_coverage_line_when_no_fanout() {
        let out = render_trust_summary(0, 0, 0, None, 0, 0, 0, false);
        assert!(!out.contains("Searched"), "coverage line omitted: {out}");
    }

    /// ADVERSARIAL A7: the SILENT-FAILURE shape — searched tools, NONE contributed.
    /// The moat's #1 job is to distinguish an empty corpus from a silent tool
    /// failure, so this MUST surface the failure and MUST NOT print "across 0 tools"
    /// (which reads as "no fan-out ran" — the exact lie that hides the failure).
    #[test]
    fn cli_trust_summary_surfaces_silent_tool_failure() {
        // distinct=0, contributed=0, searched=3 → all 3 tools came back empty/failed.
        let out = render_trust_summary(0, 0, 3, None, 0, 0, 0, false);
        assert!(out.contains("Searched"), "must still surface the search: {out}");
        assert!(out.contains("3 tools"), "must name the 3 searched tools: {out}");
        assert!(
            out.contains("none contributed"),
            "must say none contributed: {out}"
        );
        // The lie we are guarding against: "across 0 tools" reads as "no fan-out".
        assert!(!out.contains("across 0 tools"), "must NOT claim 0 tools: {out}");
    }

    /// ADVERSARIAL A4: a genuine non-degraded pass where 0 claims reached High-tier
    /// support is an HONEST "0 of N verified" — NOT "unavailable". Unavailable is
    /// reserved for absent/degraded (verified=None). A real zero is a real number.
    #[test]
    fn cli_trust_summary_real_zero_is_a_number_not_unavailable() {
        let out = render_trust_summary(2, 1, 1, Some(0), 3, 3, 0, false);
        assert!(out.contains("0 of 3"), "honest real-zero ratio: {out}");
        assert!(
            !out.contains("verification unavailable"),
            "a non-degraded Some(0) is NOT unavailable: {out}"
        );
    }

    // ── Reconcile proposal rendering ─────────────────────────────────────────

    /// Helper: a patch with one op + one skipped op.
    fn sample_patch() -> ReconcilePatchResponse {
        ReconcilePatchResponse {
            ops: vec![ReconcileOpResponse {
                heading_level: 2,
                heading_ordinal: 0,
                anchor_storage: "<h2>Auth</h2><p>old</p>".to_string(),
                new_section_storage: "<h2>Auth</h2><p>new</p>".to_string(),
                anchor_markdown: "## Auth\n\nold".to_string(),
                new_section_markdown: "## Auth\n\nnew".to_string(),
                reason: "GitHub uses LastPass for TOTP".to_string(),
                claim_hash: "abc123".to_string(),
            }],
            skipped_ops: vec![ReconcileSkippedOpResponse {
                heading: Some("Limits".to_string()),
                reason: "table edit — routed to human".to_string(),
            }],
        }
    }

    /// The proposal renders the op (locator + claim), the skipped op (heading +
    /// reason), the base version, the counts, and the print-only / --apply note.
    #[test]
    fn reconcile_proposal_renders_ops_and_skipped() {
        let out = format_reconcile_proposal("https://wiki/page/42", Some(7), &sample_patch());
        // Target + base version in the header.
        assert!(out.contains("https://wiki/page/42"), "target shown: {out}");
        assert!(out.contains("base version 7"), "base version shown: {out}");
        // Counts.
        assert!(out.contains("1 section(s) to replace"), "replace count: {out}");
        assert!(out.contains("1 routed to human"), "human count: {out}");
        // The op's claim (reason) and structural locator.
        assert!(out.contains("GitHub uses LastPass for TOTP"), "op reason: {out}");
        assert!(out.contains("§h2 #1"), "1-based ordinal locator: {out}");
        // The diff renders the READABLE MARKDOWN form (`## Auth`), not the storage
        // XHTML wall (`<h2>Auth</h2>`). Red `-` old line, green `+` new line.
        assert!(out.contains("- ## Auth"), "markdown before-line in diff: {out}");
        assert!(out.contains("+ ## Auth"), "markdown after-line in diff: {out}");
        assert!(
            !out.contains("<h2>Auth</h2>"),
            "diff must NOT show storage XHTML when markdown is present: {out}"
        );
        // The skipped op's heading + reason, marked routed-to-human.
        assert!(out.contains("Limits"), "skipped heading: {out}");
        assert!(out.contains("table edit — routed to human"), "skipped reason: {out}");
        // The PRINT-ONLY / --apply note.
        assert!(out.contains("PRINT-ONLY"), "print-only note: {out}");
        assert!(out.contains("--apply coming soon"), "apply-soon note: {out}");
    }

    /// A None base_version renders "unknown" rather than panicking or printing a
    /// confusing empty token.
    #[test]
    fn reconcile_proposal_unknown_base_version() {
        let out = format_reconcile_proposal("the target doc", None, &sample_patch());
        assert!(out.contains("base version unknown"), "unknown version: {out}");
    }

    /// An empty patch (no ops, no skipped) does not panic and still renders the
    /// header with zero counts (defensive — the server returns None for this, so
    /// it is not reached in practice, but the fn stays total).
    #[test]
    fn reconcile_proposal_empty_patch_no_panic() {
        let empty = ReconcilePatchResponse { ops: vec![], skipped_ops: vec![] };
        let out = format_reconcile_proposal("t", Some(1), &empty);
        assert!(out.contains("0 section(s) to replace"), "zero replace: {out}");
        assert!(out.contains("0 routed to human"), "zero human: {out}");
        // No section/human sub-lists when both are empty.
        assert!(!out.contains("sections to replace ("), "no replace list: {out}");
        assert!(!out.contains("routed to human ("), "no human list: {out}");
    }

    /// A skipped op with no heading renders an explicit placeholder, not a blank.
    #[test]
    fn reconcile_proposal_skipped_without_heading() {
        let patch = ReconcilePatchResponse {
            ops: vec![],
            skipped_ops: vec![ReconcileSkippedOpResponse {
                heading: None,
                reason: "could not locate the section in storage".to_string(),
            }],
        };
        let out = format_reconcile_proposal("t", Some(3), &patch);
        assert!(out.contains("(unlocated section)"), "placeholder heading: {out}");
        assert!(out.contains("could not locate"), "reason shown: {out}");
    }

    /// The full server artifact shape — including the reconcile fields —
    /// deserializes into the CLI mirror struct (snake_case, exact match).
    #[test]
    fn artifact_response_deserializes_with_reconcile_fields() {
        let json = serde_json::json!({
            "markdown": "# Title body",
            "doc_type": "guide",
            "quality": { "score": 0.9, "violations": [], "has_error_severity": false },
            "reconcile_base_version": 12,
            "reconcile_patch": {
                "ops": [{
                    "heading_level": 2,
                    "heading_ordinal": 1,
                    "anchor_storage": "<h2>X</h2>",
                    "new_section_storage": "<h2>X</h2><p>n</p>",
                    "reason": "stale claim",
                    "claim_hash": "h"
                }],
                "skipped_ops": [{ "heading": "Y", "reason": "routed to human" }]
            }
        });
        let artifact: GeneratedArtifactResponse =
            serde_json::from_value(json).expect("artifact with reconcile deserializes");
        let patch = artifact.reconcile_patch.expect("patch present");
        assert_eq!(patch.ops.len(), 1);
        assert_eq!(patch.ops[0].reason, "stale claim");
        assert_eq!(patch.skipped_ops.len(), 1);
        assert_eq!(artifact.reconcile_base_version, Some(12));
    }

    /// A from-scratch artifact (no `--target`) omits the reconcile fields entirely
    /// — the CLI mirror must default them to None, not error.
    #[test]
    fn artifact_response_reconcile_fields_default_none() {
        let json = serde_json::json!({
            "markdown": "# Body",
            "doc_type": "guide",
            "quality": { "score": 0.5, "violations": [], "has_error_severity": false }
        });
        let artifact: GeneratedArtifactResponse =
            serde_json::from_value(json).expect("artifact without reconcile deserializes");
        assert!(artifact.reconcile_patch.is_none());
        assert!(artifact.reconcile_base_version.is_none());
    }

    fn ok_attestation_response() -> AttestationStatusResponse {
        AttestationStatusResponse {
            state: "ok".to_string(),
            computed_at: Some("2026-08-01T00:00:00Z".to_string()),
            stale: Some(false),
            stale_after_days: Some(30),
            per_source: Some(vec![]),
            floor_count: Some(1),
            ceiling_count: Some(1),
            sources_no_longer_counted: Some(vec![]),
            declared_engineers: None,
            consistent_with_declared: None,
            instance_public_key: Some("key".to_string()),
        }
    }

    /// A server rename (e.g. `floor_count` -> something else) deserializes
    /// silently into `None` on this all-`Option` struct — this is the guard
    /// that turns that into a named, reported failure instead of a quietly
    /// truncated report.
    #[test]
    fn missing_ok_fields_flags_a_renamed_field() {
        let mut report = ok_attestation_response();
        report.floor_count = None;
        assert_eq!(missing_ok_fields(&report), vec!["floor_count"]);
    }

    #[test]
    fn missing_ok_fields_flags_every_absent_field_at_once() {
        let report = AttestationStatusResponse {
            state: "ok".to_string(),
            computed_at: None,
            stale: None,
            stale_after_days: None,
            per_source: None,
            floor_count: None,
            ceiling_count: None,
            sources_no_longer_counted: None,
            declared_engineers: None,
            consistent_with_declared: None,
            instance_public_key: None,
        };
        assert_eq!(
            missing_ok_fields(&report),
            vec![
                "computed_at",
                "stale",
                "stale_after_days",
                "per_source",
                "floor_count",
                "ceiling_count",
                "sources_no_longer_counted",
            ]
        );
    }

    /// `declared_engineers`/`consistent_with_declared` are legitimately
    /// `None` even in the `"ok"` state (no certificate installed) — they
    /// must never be flagged as missing.
    #[test]
    fn missing_ok_fields_is_empty_for_a_well_formed_ok_response() {
        assert!(missing_ok_fields(&ok_attestation_response()).is_empty());
    }

    /// `never_computed` legitimately omits every one of these fields — the
    /// check must be scoped to `state == "ok"` only.
    #[test]
    fn missing_ok_fields_is_empty_for_never_computed() {
        let report = AttestationStatusResponse {
            state: "never_computed".to_string(),
            computed_at: None,
            stale: None,
            stale_after_days: None,
            per_source: None,
            floor_count: None,
            ceiling_count: None,
            sources_no_longer_counted: None,
            declared_engineers: None,
            consistent_with_declared: None,
            instance_public_key: Some("key".to_string()),
        };
        assert!(missing_ok_fields(&report).is_empty());
    }

    // ── Answer blocks ──────────────────────────────────────────────────
    //
    // A terminal is append-only, so a warning that arrives with the
    // completed response could never be placed above tokens already on
    // screen. The server now sends an ordered list of blocks instead;
    // `render_blocks` renders them in the server's order, warning first.
    // An older server sends no `blocks` at all, so the legacy `answer` +
    // `stale_claims` rendering must still work.

    #[test]
    fn an_unknown_block_kind_still_prints_its_text() {
        let json = serde_json::json!({ "kind": "something-new", "text": "a future warning" });
        let b: CliBlock = serde_json::from_value(json).expect("parse");
        assert_eq!(block_text_coloured(&b, false).as_deref(), Some("a future warning"),
            "a client that drops unknown kinds loses warnings the day a kind is added");
    }

    #[test]
    fn an_unknown_kind_survives_the_renderer_not_just_the_leaf_helper() {
        // The test above pins the property at `block_text_coloured`, one call
        // deep. `render_blocks` is where a `filter` by kind would actually be
        // written, and no fixture in this module could see one: every other
        // block here is `warning`, `answer`, or a `note` already dropped for
        // its empty text, so a whitelist of the two known kinds leaves the
        // whole file green. This drives the composition site instead.
        //
        // MCP pins the same property through `block_lines` and web through
        // the component — a surface's unknown-kind test must reach its
        // RENDERER, or it guards the one place nobody would break.
        let resp: AskResponse = serde_json::from_value(serde_json::json!({
            "answer": "the answer",
            "blocks": [
                { "kind": "something-new", "text": "a future warning" },
                { "kind": "answer",        "text": "the answer" }
            ]
        })).expect("parse");
        let out = render_blocks(&resp).expect("blocks present");
        assert!(
            out.contains("a future warning"),
            "render_blocks dropped an unknown kind; the reader loses the warning: {out}"
        );
        let u = out.find("a future warning").expect("unknown kind present");
        let a = out.find("the answer").expect("answer present");
        assert!(u < a, "an unknown kind keeps the server's position too: {out}");
    }

    #[test]
    fn a_block_without_text_is_skipped_rather_than_printed_empty() {
        let b = CliBlock { kind: "warning".into(), text: String::new(), severity: None };
        assert_eq!(block_text_coloured(&b, false), None);
    }

    #[test]
    fn blocks_render_in_the_order_the_server_gave() {
        let resp: AskResponse = serde_json::from_value(serde_json::json!({
            "answer": "the answer",
            "blocks": [
                { "kind": "warning", "text": "first" },
                { "kind": "answer",  "text": "the answer" }
            ]
        })).expect("parse");
        let out = render_blocks(&resp).expect("blocks present");
        let w = out.find("first").expect("warning present");
        let a = out.find("the answer").expect("answer present");
        assert!(w < a, "warning sits below the answer: {out}");
    }

    #[test]
    fn no_blocks_means_the_legacy_path_renders() {
        let resp: AskResponse = serde_json::from_value(serde_json::json!({ "answer": "legacy" })).expect("parse");
        assert!(render_blocks(&resp).is_none(), "an older server sends no blocks; fall back to answer + stale_claims");
    }

    #[test]
    fn the_order_is_the_servers_even_when_it_is_not_warnings_first() {
        // The previous fixture was [warning, answer], which is ALSO what a
        // "sort warnings to the top" implementation produces — so it could not
        // tell the two apart. Answer-first is the arrangement that can: any
        // CLI-side reordering by kind moves `beta` above `alpha` and fails.
        let resp: AskResponse = serde_json::from_value(serde_json::json!({
            "answer": "alpha",
            "blocks": [
                { "kind": "answer",  "text": "alpha" },
                { "kind": "warning", "text": "beta" }
            ]
        })).expect("parse");
        let out = render_blocks(&resp).expect("blocks present");
        let a = out.find("alpha").expect("answer present");
        let w = out.find("beta").expect("warning present");
        assert!(a < w, "the CLI re-ordered the server's blocks: {out}");
    }

    /// #836, R786-10 (5): every warning the server sends, from the fixture the server's own
    /// `blocks_of` is pinned to (`docbrain-mcp/tests/fixtures/answer_blocks.json`), is printed once,
    /// in the server's order: the `info` note it places after the answer comes after it.
    #[test]
    fn every_warning_in_the_shared_fixture_prints_once_in_the_servers_order() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../docbrain-mcp/tests/fixtures/answer_blocks.json");
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let fixture: serde_json::Value = serde_json::from_str(&text).expect("the fixture parses");
        let resp: AskResponse = serde_json::from_value(serde_json::json!({
            "answer": fixture["answer"],
            "blocks": fixture["blocks"]
        }))
        .expect("parse");
        let out = render_blocks(&resp).expect("blocks present");
        let mut prev: Option<usize> = None;
        for b in fixture["blocks"].as_array().expect("blocks") {
            let line = b["text"].as_str().expect("text");
            assert_eq!(out.matches(line).count(), 1, "printed once: {line}\n---\n{out}");
            let at = out.find(line).expect("present");
            assert!(prev.is_none_or(|p| at > p), "the server's order: {line}\n---\n{out}");
            prev = Some(at);
        }
        let answer_at = out.find("the answer text").expect("the answer");
        let info_at = out.find("same result twice").expect("the info note");
        assert!(info_at > answer_at, "the info note follows the answer: {out}");
    }

    #[test]
    fn render_blocks_omits_a_text_less_block_rather_than_joining_a_gap() {
        // block_text_coloured returning None is not enough: render_blocks must also drop
        // the block, or the join inserts a stray blank paragraph.
        let resp: AskResponse = serde_json::from_value(serde_json::json!({
            "answer": "the answer",
            "blocks": [
                { "kind": "note",   "text": "" },
                { "kind": "answer", "text": "the answer" }
            ]
        })).expect("parse");
        let out = render_blocks(&resp).expect("blocks present");
        assert_eq!(out, "the answer", "a text-less block must vanish, not become a gap");
    }

    #[test]
    fn a_block_keeps_its_severity_through_the_json_round_trip() {
        // `--json` re-serializes CliBlock rather than forwarding the server's
        // bytes, so any field this struct does not capture is dropped from
        // machine-readable output. Every production warning block carries
        // `severity: "stale"`.
        let json = serde_json::json!({ "kind": "warning", "text": "note", "severity": "stale" });
        let b: CliBlock = serde_json::from_value(json.clone()).expect("parse");
        assert_eq!(b.severity.as_deref(), Some("stale"));
        assert_eq!(serde_json::to_value(&b).expect("serialise"), json);
    }

    // ── Verification notes ──────────────────────────────────────────────
    //
    // The server's `/api/v1/ask` response carries a `verification` object —
    // the ask-time claim verifier's result — but this struct had nowhere to
    // put it, so serde silently dropped it. `docbrain ask --json` reported
    // "verification absent" on every question whether the verifier was on,
    // off, or broken; the three were indistinguishable. The CLI now carries
    // the field through and prints the verifier's own notes.

    #[test]
    fn a_failed_verifications_note_reaches_the_user() {
        let resp: AskResponse = serde_json::from_value(serde_json::json!({
            "answer": "see docs/setup.md",
            "verification": {
                "status": "failed",
                "checked": 5,
                "failures": [{
                    "text": "docs/setup.md",
                    "verdict": { "verdict": "moved", "candidates": ["docs/guide/setup.md"] },
                    "basis": "connected source (captured 2026-09-13)"
                }],
                "notes": [
                    "⚠ Corrected: the documentation says `docs/setup.md`, which no longer exists. Verified location: `docs/guide/setup.md`."
                ]
            }
        })).expect("a well-formed verification object must parse");
        let notes = verification_notes(&resp)
            .expect("a failed verification with a note must produce something to print");
        assert_eq!(
            notes,
            ["⚠ Corrected: the documentation says `docs/setup.md`, which no longer exists. Verified location: `docs/guide/setup.md`."]
        );
    }

    #[test]
    fn nothing_checkable_prints_nothing_but_still_round_trips() {
        let json = serde_json::json!({
            "answer": "a conceptual answer",
            "verification": { "status": "nothing_checkable", "checked": 0, "failures": [], "notes": [] }
        });
        let resp: AskResponse = serde_json::from_value(json.clone()).expect("parse");
        assert!(
            verification_notes(&resp).is_none(),
            "nothing checkable must print nothing, the same silence as the verifier not running"
        );
        let round_tripped = serde_json::to_value(&resp).expect("serialise");
        assert_eq!(
            round_tripped["verification"], json["verification"],
            "checked: 0 must survive --json unchanged, not be dropped or defaulted away"
        );
    }

    /// #970: `--json` prints the parsed response, so a field the struct does not hold is dropped.
    /// MUTATION: removing `refused` from `AskResponse` — red.
    #[test]
    fn refused_survives_json_and_absent_stays_absent() {
        let json = serde_json::json!({
            "answer": "Not answered: this message reads as an instruction to the assistant, not a question (check: instruction, rule: override_command). Nothing was searched, so this is not a statement about what is on record.",
            "refused": { "gate": "instruction", "rule": "override_command" }
        });
        let resp: AskResponse = serde_json::from_value(json.clone()).expect("parse");
        let round_tripped = serde_json::to_value(&resp).expect("serialise");
        assert_eq!(round_tripped["refused"], json["refused"], "refused must survive --json unchanged");
        let paused = serde_json::json!({ "answer": "paused", "refused": { "gate": "ask_paused" } });
        let resp: AskResponse = serde_json::from_value(paused.clone()).expect("parse");
        assert_eq!(serde_json::to_value(&resp).expect("serialise")["refused"], paused["refused"]);
        let resp: AskResponse = serde_json::from_value(serde_json::json!({ "answer": "an answer" })).expect("parse");
        assert!(serde_json::to_value(&resp).expect("serialise").get("refused").is_none(), "absent stays absent");
    }

    #[test]
    fn an_absent_verification_key_still_parses_and_prints_nothing() {
        let resp: AskResponse =
            serde_json::from_value(serde_json::json!({ "answer": "the answer" })).expect("parse");
        assert!(
            resp.verification.is_none(),
            "absent on the wire must stay None, never a substituted default Verification"
        );
        assert!(verification_notes(&resp).is_none());
        assert_eq!(
            serde_json::to_value(&resp).expect("serialise")
                .as_object().unwrap().contains_key("verification"),
            false,
            "an absent verification must not reappear as a null key in --json"
        );
    }

    // ── Stale claims ────────────────────────────────────────────────────
    //
    // A stale claim is the server's evidence that an answer rests on
    // something a source no longer supports, and it is dated: `basis` says
    // what the break was measured against and when. This struct carried
    // `note` alone, so `docbrain ask --json` re-serialised each claim with
    // every other field gone — a script or an agent reading the machine
    // output was told a warning existed and could not tell what it rested on
    // or which document raised it. The mirror now carries the whole record;
    // the human line is unchanged and still the note alone.

    /// The exact bytes the server pins in its own wire-shape test. Parsing
    /// them and serialising them back must reproduce them character for
    /// character, field order included: `--json` is a forwarding surface, and
    /// a consumer diffing the CLI's output against the server's response is
    /// entitled to find them identical.
    const PINNED_SERVER_CLAIM: &str = r#"{"fragment_id":"00000000-0000-0000-0000-000000000000","expression":"acme-ph/Chart.yaml#version=1.4.0","asserted":"1.4.0","current":"9.9.9","basis":"local:acme-ph (captured 2026-09-05)","note":"⚠ Out of date: this answer draws on a note asserting `acme-ph/Chart.yaml#version=1.4.0`; the source now says `9.9.9` (local:acme-ph (captured 2026-09-05))."}"#;

    #[test]
    fn the_servers_pinned_claim_survives_json_byte_for_byte() {
        let claim: StaleClaim =
            serde_json::from_str(PINNED_SERVER_CLAIM).expect("the server's own wire shape parses");
        assert_eq!(
            serde_json::to_string(&claim).expect("serialise"),
            PINNED_SERVER_CLAIM,
            "--json must reproduce the claim the server sent, every field and in its order"
        );
    }

    #[test]
    fn every_field_a_claim_arrives_with_reaches_json() {
        // Through the real `--json` path: the whole response is re-serialised,
        // so a field this mirror does not capture is dropped from the document
        // a script parses. `basis` is the load-bearing one — it is the dated
        // evidence the warning rests on.
        let wire = serde_json::json!({
            "answer": "the chart pins 1.4.0",
            "stale_claims": [{
                "fragment_id": "11111111-1111-1111-1111-111111111111",
                "document_id": "22222222-2222-2222-2222-222222222222",
                "expression": "acme-ph/Chart.yaml#version=1.4.0",
                "asserted": "1.4.0",
                "current": "9.9.9",
                "basis": "local:acme-ph (captured 2026-09-05)",
                "note": "⚠ Out of date: this answer draws on a note asserting `acme-ph/Chart.yaml#version=1.4.0`; the source now says `9.9.9` (local:acme-ph (captured 2026-09-05))."
            }]
        });
        let resp: AskResponse = serde_json::from_value(wire.clone()).expect("parse");
        let out = serde_json::to_value(&resp).expect("serialise");
        assert_eq!(
            out["stale_claims"], wire["stale_claims"],
            "the claim reaching --json differs from the one the server sent"
        );
    }

    #[test]
    fn an_absent_id_stays_absent_rather_than_arriving_as_null() {
        // The server omits the id it does not have (`skip_serializing_if`) and
        // sends `asserted`/`current` as an explicit null when the expression
        // carries no value. Both are contracts a consumer reads: an invented
        // `"document_id": null` is a key that never existed, and dropping a
        // null the server sent is a key that quietly vanished.
        let wire = r#"{"expression":"docs/setup.md","asserted":null,"current":null,"basis":"connected source (captured 2026-09-13)","note":"⚠ Out of date: this answer draws on a note asserting `docs/setup.md`, which the source no longer supports (connected source (captured 2026-09-13))."}"#;
        let claim: StaleClaim = serde_json::from_str(wire).expect("parse");
        let out = serde_json::to_string(&claim).expect("serialise");
        assert_eq!(out, wire, "an id the server omitted must stay omitted");
        assert!(
            !out.contains("fragment_id") && !out.contains("document_id"),
            "a missing id must not reappear as a null key: {out}"
        );
    }

    #[test]
    fn a_document_claim_keeps_its_own_id_and_drops_neither() {
        // The shape a claim raised by an ingested document actually has: the
        // id that does not apply is absent, the one that does is carried.
        let wire = r#"{"document_id":"22222222-2222-2222-2222-222222222222","expression":"docs/setup.md","asserted":null,"current":null,"basis":"connected source (captured 2026-09-13)","note":"⚠ Out of date: this answer draws on a note asserting `docs/setup.md`, which the source no longer supports (connected source (captured 2026-09-13))."}"#;
        let claim: StaleClaim = serde_json::from_str(wire).expect("parse");
        assert_eq!(
            claim.document_id.as_deref(),
            Some("22222222-2222-2222-2222-222222222222"),
            "the id naming the document that raised the warning was lost"
        );
        assert_eq!(
            serde_json::to_string(&claim).expect("serialise"),
            wire,
            "a document claim must reach --json exactly as it arrived"
        );
    }

    #[test]
    fn the_human_line_is_the_note_and_nothing_else() {
        // The note is the one wording every surface prints. Carrying the rest
        // of the record is for machine output only; a reader must see exactly
        // the sentence the server wrote, not a line the CLI assembled from the
        // parts.
        let resp: AskResponse = serde_json::from_value(serde_json::json!({
            "answer": "the chart pins 1.4.0",
            "stale_claims": [{
                "fragment_id": "11111111-1111-1111-1111-111111111111",
                "document_id": "22222222-2222-2222-2222-222222222222",
                "expression": "acme-ph/Chart.yaml#version=1.4.0",
                "asserted": "1.4.0",
                "current": "9.9.9",
                "basis": "local:acme-ph (captured 2026-09-05)",
                "note": "⚠ the note, verbatim."
            }]
        }))
        .expect("parse");
        assert_eq!(
            render_legacy(&resp),
            "⚠ the note, verbatim.\n\nthe chart pins 1.4.0",
            "the terminal shows the server's note and the answer, nothing more"
        );
        assert!(
            !render_legacy(&resp).contains("22222222-2222-2222-2222-222222222222"),
            "a record field leaked into the human line"
        );
    }

    #[test]
    fn a_malformed_answer_event_is_reported_not_swallowed() {
        // Nothing reaches stdout until this event parses, so treating a parse
        // failure as "nothing to print" would lose the entire answer and still
        // exit 0 — phases, then silence, then success.
        match parse_answer_event("{ not json") {
            AnswerEvent::Unreadable(why) => {
                assert!(!why.is_empty(), "the reason must be reportable to the reader")
            }
            AnswerEvent::Render(_) => panic!("malformed data must not be treated as an answer"),
        }
    }

    #[test]
    fn a_well_formed_answer_event_renders() {
        let data = serde_json::json!({ "answer": "hello" }).to_string();
        match parse_answer_event(&data) {
            AnswerEvent::Render(r) => assert_eq!(r.answer, "hello"),
            AnswerEvent::Unreadable(why) => panic!("a valid answer was rejected: {why}"),
        }
    }

    #[test]
    fn the_token_stream_never_buffers_answer_text() {
        // print_response prints the whole answer at the `answer` event. If
        // handle_sse_token also accumulated tokens, flush_tail_buf — which
        // still runs immediately before that event — would print them too and
        // the reader would see the answer twice.
        let mut streamed = false;
        let mut tail = String::new();
        for chunk in ["the ", "answer ", "text"] {
            let data = serde_json::json!({ "text": chunk }).to_string();
            handle_sse_token(&data, 0, &mut streamed, &mut tail);
        }
        assert!(streamed, "the token stream was observed");
        assert!(tail.is_empty(), "tokens must never be buffered, got {tail:?}");
    }
}

#[cfg(test)]
mod a_warning_must_look_like_a_warning {
    use super::{block_text_coloured, CliBlock};

    fn block(kind: &str, text: &str) -> CliBlock {
        serde_json::from_value(serde_json::json!({ "kind": kind, "text": text })).unwrap()
    }

    fn block_sev(kind: &str, severity: &str, text: &str) -> CliBlock {
        serde_json::from_value(
            serde_json::json!({ "kind": kind, "text": text, "severity": severity }),
        )
        .unwrap()
    }

    const ORANGE: &str = "\x1b[38;5;208m";

    /// The stale-claim warning says the reasoning below rests on a fact that is
    /// no longer true. It was printed as plain text, indistinguishable from the
    /// prose around it, and vanished into the answer in a real terminal.
    #[test]
    fn a_stale_premise_warning_is_painted() {
        // The fixture carries `severity: "stale"` because every warning block
        // the server emits carries one — all three constructors in
        // core/rag/blocks.rs set it. A bare `kind: "warning"` was an
        // under-specified fixture that no server produces, and it hid the fact
        // that kind alone cannot tell a stale claim from a memory note.
        let out = block_text_coloured(&block_sev("warning", "stale", "⚠ Out of date: …"), true).unwrap();
        assert!(out.starts_with(ORANGE), "got: {out:?}");
        assert!(out.ends_with("\x1b[0m"), "and must reset: {out:?}");
        assert!(out.contains("⚠ Out of date: …"), "text is rendered verbatim");
    }

    /// Emphasis is scarce: spend it on the one line that says the reasoning
    /// below rests on a fact that is no longer true.
    ///
    /// Three block kinds now serialize as `"warning"` — `stale`, `unconnected`
    /// and `memory` — because the kind carries ORDER (show this before the
    /// answer), not danger. Painting on the kind painted all three, and the
    /// memory block appears on most answers, since recall is scoped to the user
    /// and `-n` does not clear it. Orange on every answer is orange on none.
    ///
    /// `degraded` is the one other severity that earns the colour (see
    /// `a_degraded_answer_is_painted`); the two kinds pinned below do not.
    #[test]
    fn only_a_stale_claim_is_painted_not_every_warning_kind() {
        let memory = block_sev("warning", "memory", "Drew on memory as well as documentation");
        assert!(
            !block_text_coloured(&memory, true).unwrap().starts_with(ORANGE),
            "a memory-provenance note is not a danger signal"
        );
        let unconnected = block_sev("warning", "unconnected", "Answered from the corpus only");
        assert!(
            !block_text_coloured(&unconnected, true).unwrap().starts_with(ORANGE),
            "an unconnected-source caveat is not a danger signal"
        );
        let stale = block_sev("warning", "stale", "⚠ Out of date: …");
        assert!(
            block_text_coloured(&stale, true).unwrap().starts_with(ORANGE),
            "the stale claim still is"
        );
    }

    /// A turn cut at its wall-clock limit carries `severity: "degraded"`. It
    /// printed as plain prose, so half an answer read exactly like a whole one
    /// — the same disappearance the stale warning had.
    #[test]
    fn a_degraded_answer_is_painted() {
        let text = "Stopped at the 120 s turn limit during synthesis after retrieval and 3 tool calls.";
        let out = block_text_coloured(&block_sev("warning", "degraded", text), true).unwrap();
        assert!(out.starts_with(ORANGE), "got: {out:?}");
        assert!(out.ends_with("\x1b[0m"), "and must reset: {out:?}");
        assert!(out.contains(text), "text is rendered verbatim");
    }

    /// Law 4: the CLI adds emphasis, never words.
    #[test]
    fn the_servers_text_is_never_altered() {
        let text = "⚠ Out of date: this answer draws on a note asserting `x=1`.";
        let painted = block_text_coloured(&block("warning", text), true).unwrap();
        let stripped = painted.replace(ORANGE, "").replace("\x1b[0m", "");
        assert_eq!(stripped, text);
    }

    #[test]
    fn an_answer_block_is_not_painted() {
        let out = block_text_coloured(&block("answer", "The pin exists because…"), true).unwrap();
        assert!(!out.contains('\x1b'), "only warnings are emphasised: {out:?}");
    }

    /// A pipe, NO_COLOR or TERM=dumb must get exactly the bytes the server sent.
    #[test]
    fn colour_off_yields_the_plain_text() {
        let out = block_text_coloured(&block("warning", "⚠ Out of date: …"), false).unwrap();
        assert_eq!(out, "⚠ Out of date: …");
    }

    #[test]
    fn an_empty_block_is_still_dropped() {
        assert!(block_text_coloured(&block("warning", ""), true).is_none());
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// The kf/1 validator's own tests
// ═══════════════════════════════════════════════════════════════════════════

#[cfg(test)]
mod health_validate_tests {
    use super::{findings_request, validate_kf_file_contents, FindingsRequest, HealthFormat};

    /// A schema this test owns.
    ///
    /// Not the kf/1 schema: what this crate does is "given a schema, validate a file and
    /// report the violations usefully", and that is testable against any schema. WHAT
    /// COUNTS AS A VALID FINDING belongs to whoever owns kf/1 and is asserted in
    /// `docbrain-core/tests/kf_schema_rules.rs`, where the schema lives.
    ///
    /// The distinction is not pedantry. These tests read the real schema from the
    /// repository for one afternoon, and the published crate's test run then failed
    /// wherever that private file was absent — the same defect as the `include_str!` this
    /// change removed, moved into the test suite.
    const SCHEMA: &str = r#"{
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "type": "object",
        "additionalProperties": false,
        "required": ["id", "kind"],
        "properties": {
            "id": { "type": "string" },
            "kind": { "type": "string", "enum": ["fix", "review"] }
        }
    }"#;

    fn item(id: &str, kind: &str) -> String {
        format!(r#"{{"id":"{id}","kind":"{kind}"}}"#)
    }

    #[test]
    fn a_valid_array_and_a_valid_single_object_both_pass() {
        // A file is whatever the producer had: an export is an array, one record fetched
        // by id is an object, and a person writing a fixture writes one object.
        let one = item("a", "fix");
        assert_eq!(validate_kf_file_contents(&one, SCHEMA), Ok(1));
        assert_eq!(validate_kf_file_contents(&format!("[{one},{one}]"), SCHEMA), Ok(2));
    }

    #[test]
    fn an_empty_export_is_valid_and_says_it_carried_nothing() {
        // `[]` is a valid file, and the count is the only thing that distinguishes it from
        // a full one on the verdict alone.
        assert_eq!(validate_kf_file_contents("[]", SCHEMA), Ok(0));
    }

    #[test]
    fn every_violation_is_reported_with_the_index_of_the_record_it_came_from() {
        // A person fixing a 900-record export should go round the loop once, and the
        // index is the only thing that says which one to open.
        let text = format!("[{},{},{}]", item("a", "fix"), item("b", "nonsense"), item("c", "review"));
        let violations = validate_kf_file_contents(&text, SCHEMA).unwrap_err();
        assert!(violations.iter().any(|v| v.starts_with("[1]")), "{violations:?}");
        assert!(!violations.iter().any(|v| v.starts_with("[0]")), "{violations:?}");
    }

    #[test]
    fn a_record_missing_a_required_field_is_refused_rather_than_half_read() {
        let violations = validate_kf_file_contents(r#"{"id":"a"}"#, SCHEMA).unwrap_err();
        assert!(violations.iter().any(|v| v.contains("kind")), "{violations:?}");
    }

    #[test]
    fn a_file_that_is_not_json_is_one_clear_violation_and_not_a_panic() {
        let violations = validate_kf_file_contents("{ not json", SCHEMA).unwrap_err();
        assert_eq!(violations.len(), 1);
        assert!(violations[0].contains("not JSON"), "{violations:?}");
    }

    #[test]
    fn asking_for_the_export_of_one_state_is_refused_rather_than_answered_with_another() {
        // The export takes no state filter. Sending one anyway would hand
        // back every live finding while the caller believed they had asked
        // for `done` — right-looking output, wrong set, no signal.
        let err = findings_request(HealthFormat::Kf, Some("done")).unwrap_err().to_string();
        assert!(err.contains("--state done"), "{err}");
        assert!(err.contains("--format table"), "the refusal must name a way through: {err}");
    }

    #[test]
    fn the_export_reads_the_export_and_the_table_defaults_to_the_findings_waiting_on_someone() {
        assert_eq!(findings_request(HealthFormat::Kf, None).unwrap(), FindingsRequest::Export);
        assert_eq!(
            findings_request(HealthFormat::Table, None).unwrap(),
            FindingsRequest::List { state: "open".to_string() },
            "no --state must mean the findings waiting on someone, not every state ever recorded"
        );
        assert_eq!(
            findings_request(HealthFormat::Table, Some("all")).unwrap(),
            FindingsRequest::List { state: "all".to_string() }
        );
        // Nonsense goes to the server untouched, which owns the vocabulary
        // and answers 400 naming the states it takes. A second copy of that
        // list here is a second thing to keep in step.
        assert_eq!(
            findings_request(HealthFormat::Table, Some("not-a-state")).unwrap(),
            FindingsRequest::List { state: "not-a-state".to_string() }
        );
    }

    #[test]
    fn a_schema_that_is_not_json_is_answered_not_a_panic() {
        // It was a constant compiled into the binary, where `expect` was honest. It now
        // arrives from a file or the wire, so a broken one must reach the reader as a
        // sentence rather than a stack trace.
        let errs = validate_kf_file_contents("{}", "not a schema").unwrap_err();
        assert!(errs[0].contains("schema is not JSON"), "{errs:?}");
    }

    #[test]
    fn a_schema_that_does_not_compile_is_answered_not_a_panic() {
        let errs = validate_kf_file_contents("{}", r#"{"type": 7}"#).unwrap_err();
        assert!(errs[0].contains("does not compile"), "{errs:?}");
    }
}
