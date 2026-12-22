---
hide:
  - navigation
  - toc
---

# DocBrain documentation

**Decision guardrails for coding agents.**

Your coding agent doesn't know why your code is the way it is, or that the doc it just trusted went stale. DocBrain connects the decisions behind your code where they happen (Slack, pull requests, Confluence, Jira, PagerDuty, agent sessions, and custom connectors), re-checks their premises between sessions, and shows them when your agent works on a file.

---

<div class="doc-grid" markdown>

<div class="doc-card" markdown>
### Quickstart
Start DocBrain locally with `./scripts/setup.sh` and Ollama or a cloud model in 5 minutes.

[Open the quickstart](quickstart.md)
</div>

<div class="doc-card" markdown>
### Coding agents
Connect Claude Code, Cursor, or VS Code so your agent calls `docbrain_context` before editing files.

[Connect your coding agent](agents.md)
</div>

<div class="doc-card" markdown>
### Premise checks
See how DocBrain re-checks the facts a decision depends on (`holds`, `broken`, `uncheckable`, `dormant`).

[Read premise checks](premises.md)
</div>

<div class="doc-card" markdown>
### Sources and connectors
Ingest read-only from 13 built-in systems or connect external tools with the Connector SDK.

[Connect your sources](ingestion.md)
</div>

<div class="doc-card" markdown>
### Kubernetes and configuration
Deploy with the official Helm chart (950m CPU and 1.5 GiB of memory requested by default) and configure providers.

[Deploy on Kubernetes](kubernetes.md)
</div>

<div class="doc-card" markdown>
### Access control and SSO
Preserve Confluence, Slack, and repository permissions with four-role RBAC and OIDC/GitHub/GitLab sign-in.

[Configure permissions](access-control.md)
</div>

</div>

---

## How DocBrain works

1. Decisions enter read-only from Slack, GitHub, GitLab, Confluence, Jira, PagerDuty, and [custom connectors](connectors.md), or when you say "capture this" in an agent session and approve the draft.
2. Between sessions, DocBrain re-checks each decision's premises against its upstream source and marks broken premises with the date and new value.
3. When your agent works on a file, DocBrain shows the active decisions about it, with dated warnings. In CI, `docbrain status` checks the records in your repository's `.knowledge/` folder offline. It warns by default, and fails the build when you configure it to.

## Navigate by task

| Task | Guides |
|---|---|
| Run and configure DocBrain | [Quickstart](quickstart.md), [Configuration](configuration.md), [LLM providers](providers.md), [CLI reference](cli.md), [Kubernetes](kubernetes.md) |
| Guard coding agents and pull requests | [Coding agents](agents.md), [Premise checks](premises.md), [Offline evidence bundles](evidence.md), [How DocBrain earns trust](trust.md) |
| Connect knowledge sources | [Ingestion guide](ingestion.md), [External connectors](connectors.md), [GitLab capture](gitlab-capture.md), [Confluence webhook](confluence-webhook.md) |
| Permissions, retention, and privacy | [Access control](access-control.md), [RBAC](rbac.md), [SSO](sso.md), [Data retention](data-retention.md), [Slack DM privacy policy](security/slack-dm-policy.md), [MCP shadow run](runbooks/mcp-shadow-run.md) |
| Supporting features and APIs | [API reference](api-reference.md), [MCP tool platform](mcp-tools.md), [Knowledge intelligence](knowledge-intelligence.md), [Slack](slack.md), [Autopilot](autopilot.md), [Generate](generate.md), [Governance](governance.md), [Reviews](reviews.md), [Style policy](style-policy.md), [Learning](learning.md), [Rerank providers](rerank-providers.md) |
