# Roadmap

DocBrain builds decision guardrails for coding agents: connecting decisions made outside the repository, checking their premises between sessions, and showing them before an edit and on every pull request.

## Shipped

- Pre-edit file context (`docbrain_context`) and 12 MCP tools over HTTP and the MIT [`docbrain-mcp`](crates/docbrain-mcp) stdio connector, plus the Claude Code capture skill.
- Scheduled premise checks with four states (`holds`, `broken`, `uncheckable`, and `dormant`) so unreadable sources don't trigger false alerts.
- Open Markdown record specification and MIT [`docbrain-knowledge`](crates/docbrain-knowledge) evaluator with a conformance suite, plus offline-verifiable `.dbev` evidence bundles in [`crates/docbrain-evidence`](crates/docbrain-evidence) and [`tools/verify_dbev.py`](tools/verify_dbev.py).
- Read-only ingestion across 13 built-in sources (Confluence, Slack, Teams, GitHub, GitLab, Jira, PagerDuty, Linear, OpsGenie, Rootly, Zendesk, Intercom, and local files) and custom connectors through the [Connector SDK](docs/connectors.md).
- Self-hosted deployment with `./scripts/setup.sh` (Docker Compose) and the Kubernetes [Helm chart](helm/docbrain), four-role RBAC, OIDC/GitHub/GitLab SSO, and 14 LLM providers including local Ollama models.

## In progress

- One-way `.knowledge/` repository sync from DocBrain's server so active decisions and premise states stay current in git without manual file edits.
- Pre-edit coding agent hooks and pull-request checks that warn by default (`exit 0`) and fail when configured by the repository (`--fail-on broken`).
- Open webhook plugins so external tools outside the 13 built-in connectors can send verified decisions and premise updates to DocBrain.
- Reproducible benchmark comparing a coding agent alone against the same agent with DocBrain on real engineering decision tasks (time, token spend, and broken premises acted on).
