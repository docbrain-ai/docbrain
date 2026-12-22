# Roadmap

DocBrain builds decision guardrails for coding agents: connecting decisions made outside the repository, checking their premises between sessions, and showing them before an edit and on every pull request.

## Shipped

- Pre-edit file context (`docbrain_context`) and 13 MCP tools over HTTP and the MIT [`docbrain-mcp`](crates/docbrain-mcp) stdio connector, plus the Claude Code capture skill.
- A Claude Code hook (`docbrain context --hook claude-code`) that gives the agent your team's decisions about a file when it writes to that file.
- Scheduled premise checks with four states (`holds`, `broken`, `uncheckable`, and `dormant`) so unreadable sources don't trigger false alerts.
- Open Markdown record specification and MIT [`docbrain-knowledge`](crates/docbrain-knowledge) evaluator with a conformance suite, plus offline-verifiable `.dbev` evidence bundles in [`crates/docbrain-evidence`](crates/docbrain-evidence) and [`tools/verify_dbev.py`](tools/verify_dbev.py).
- Read-only ingestion across 13 built-in sources (Confluence, Slack, Teams, GitHub, GitLab, Jira, PagerDuty, Linear, OpsGenie, Rootly, Zendesk, Intercom, and local files) and custom connectors through the [Connector SDK](docs/connectors.md).
- Self-hosted deployment with `./scripts/setup.sh` (Docker Compose) and the Kubernetes [Helm chart](helm/docbrain), four-role RBAC, OIDC/GitHub/GitLab SSO, and 13 LLM providers including local Ollama models.

## In progress

- One-way `.knowledge/` repository sync from DocBrain's server so active decisions and premise states stay current in git without manual file edits.
- A pull request check on your team's decisions that warns by default and fails when the repository configures it to, and a hook that can stop an edit.
- Open webhook plugins so external tools outside the 13 built-in connectors can send verified decisions and premise updates to DocBrain.
- Reproducible benchmark comparing a coding agent alone against the same agent with DocBrain on real engineering decision tasks (time, token spend, and broken premises acted on).
