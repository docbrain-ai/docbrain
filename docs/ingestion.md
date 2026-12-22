# Ingestion Guide

DocBrain needs documents to answer questions. This guide walks you through connecting your document sources — Confluence, GitHub, or local files.

## How Ingestion Works

When you run ingestion, DocBrain:

1. **Fetches** documents from your configured source
2. **Converts** them to Markdown (HTML, Confluence storage format, etc.)
3. **Extracts cross-document references** — URLs to GitHub PRs, GitLab MRs, Jira tickets, Confluence pages, and other linked resources are identified, classified, and stored as a reference graph in PostgreSQL
4. **Chunks** them using heading-aware splitting (preserves semantic coherence)
5. **Embeds** each chunk into vectors using your configured embedding provider
6. **Indexes** the vectors in OpenSearch for hybrid search (k-NN + BM25), with referenced document IDs attached to each chunk for enrichment at query time

After ingestion, you can immediately start asking questions. DocBrain cites sources in every answer, linking back to the original document.

## Quick Reference

Configure sources in `config/local.yaml` (gitignored) under the top-level
`sources:` block. Put only infrastructure secrets in `.env`. A sub-source is
enabled simply by being present in YAML — there is **no separate
`INGEST_SOURCES` env var**, and every list of targets must be non-empty.

| Provider | Sub-source | What You Need |
|----------|------------|---------------|
| Local files | `sources.local.path` | A directory of `.md` or `.txt` files |
| Confluence | `confluence.*` (flat, legacy) | Atlassian URL, email, API token, space keys |
| GitHub code | `sources.github.code` | GitHub token, list of `owner/repo[:branch]` |
| GitHub PRs | `sources.github.pull_requests` | GitHub token, list of `owner/repo` |
| GitLab MRs | `sources.gitlab.merge_requests` | GitLab token, list of `group/project` |
| Slack threads | `sources.slack.threads` | Slack bot token, list of channel names |
| Jira | `sources.jira` | Jira URL, email, API token, list of project keys |
| Linear | `sources.linear` | Linear API key, list of team keys |
| PagerDuty | `sources.pagerduty` | PagerDuty API token, list of service IDs |
| OpsGenie | `sources.opsgenie` | OpsGenie API key, list of team names |
| Zendesk | `sources.zendesk` | Zendesk subdomain, email, API token |
| Intercom | `sources.intercom` | Intercom access token |
| MS Teams | `sources.ms_teams` | Azure tenant/client/secret, list of team names |

---

## Option 1: Local Files (Default)

The simplest option. Point DocBrain at a folder of Markdown or text files.

### Setup

Add to `config/local.yaml`:

```yaml
# config/local.yaml
sources:
  local:
    path: /data/docs
```

Or set the path via `.env`:

```env
LOCAL_DOCS_PATH=/data/docs
```

By default, Docker Compose mounts `./examples/sample-docs` to `/data/docs` — so DocBrain works out of the box with the included sample documents.

### Using Your Own Files

**Option A: Edit the volume mount** in `docker-compose.yml`:

```yaml
volumes:
  - /absolute/path/to/your/docs:/data/docs:ro
```

**Option B: Copy files into the sample-docs directory:**

```bash
cp -r ~/my-docs/* examples/sample-docs/
```

### Run Ingestion

With docker compose the `ingest` service runs a pass when the stack starts and every hour after (`INGEST_INTERVAL_SECS` in `.env`); `docker compose logs -f ingest` follows it. To run a pass now:

```bash
docker compose exec server docbrain-ingest
```

### Supported File Types

- `.md` — Markdown (recommended)
- `.txt` — Plain text

### Verify

```bash
# Ask a question about your docs
docker compose exec server docbrain-cli ask "What is in my documentation?"
```

---

## Option 2: Confluence

Connect DocBrain to your Atlassian Confluence instance. DocBrain fetches pages from the spaces you specify, converts Confluence storage format to Markdown, and indexes everything.

### Step 1: Create a Confluence API Token

1. Go to [https://id.atlassian.com/manage-profile/security/api-tokens](https://id.atlassian.com/manage-profile/security/api-tokens)
2. Click **Create API token**
3. Give it a label (e.g. "DocBrain")
4. Copy the token — you won't see it again

### Step 2: Find Your Space Keys

Space keys are the short identifiers for your Confluence spaces. You can find them in the URL:

```
https://yourcompany.atlassian.net/wiki/spaces/ENG/pages/...
                                              ^^^
                                              This is the space key
```

Common examples: `ENG`, `DOCS`, `OPS`, `PLATFORM`

### Step 3: Configure `config/local.yaml`

```yaml
# config/local.yaml — never committed (gitignored)
confluence:
  base_url: https://yourcompany.atlassian.net/wiki
  user_email: you@yourcompany.com
  api_token: your-api-token-here
  space_keys: ENG,DOCS
```

**Multiple spaces**: Separate with commas: `ENG,DOCS,OPS`

**Limiting pages**: By default, DocBrain ingests all pages in each space. To cap the number of pages per space (useful for testing), add:

```yaml
confluence:
  page_limit: 100   # 0 = unlimited (default)
```

### Step 4: Run Ingestion

```bash
# Restart so the new config is read
docker compose restart server ingest

# Run a pass now (the ingest service also runs one every hour)
docker compose exec server docbrain-ingest
```

You'll see output like:

```
Fetching pages from space ENG... 47 pages found
Fetching pages from space DOCS... 123 pages found
Converting 170 pages to Markdown...
Chunking... 892 chunks created
Generating embeddings... done
Indexing in OpenSearch... done
Ingestion complete: 170 pages, 892 chunks
```

### Step 5: Verify

```bash
docker compose exec server docbrain-cli ask "What are our deployment procedures?"
```

The answer should cite your Confluence pages with links back to the originals.

### Self-Hosted Confluence (Data Center)

DocBrain also supports self-hosted Confluence Data Center 7.x+ instances:

```yaml
# config/local.yaml
confluence:
  api_version: v1
  base_url: https://confluence.yourcompany.com
  api_token: your-personal-access-token
  space_keys: ENG,DOCS
```

**Creating a Personal Access Token (Data Center):**

1. Log in to your Confluence Data Center instance
2. Go to your profile (top-right) > **Settings** > **Personal Access Tokens**
3. Click **Create token**, give it a name (e.g. "DocBrain"), and copy the token

| | Cloud | Self-Hosted (Data Center) |
|---|---|---|
| `CONFLUENCE_API_VERSION` | `v2` (default) | `v1` |
| `CONFLUENCE_BASE_URL` | `https://yourco.atlassian.net/wiki` | `https://confluence.yourco.com` |
| `CONFLUENCE_USER_EMAIL` | Atlassian account email | Not required |
| `CONFLUENCE_API_TOKEN` | API token from Atlassian | Personal Access Token (Bearer auth) |

If your instance uses a self-signed certificate or an internal CA that Docker doesn't trust, disable TLS verification:

```yaml
# config/local.yaml
confluence:
  tls_verify: false
```

Everything else works identically — same space keys, same page limit, same webhook sync, same image extraction.

### Permissions

The API token inherits the Confluence permissions of the user account. DocBrain can only access pages that user can read. For broad access, use a service account with read permissions across your target spaces.

### Troubleshooting

| Problem | Cause | Fix |
|---------|-------|-----|
| `401 Unauthorized` | Wrong email or token | Double-check email matches the Atlassian account that created the token |
| `404 Not Found` | Wrong base URL | Use `https://yourco.atlassian.net/wiki` (must include `/wiki`) |
| 0 pages found | Wrong space key | Check the URL of your Confluence space for the correct key |
| Timeout on large spaces | Too many pages | This is normal for 500+ page spaces — ingestion continues in the background |

---

## Option 3: GitHub Repository

Ingest documentation from one or more GitHub repositories. DocBrain clones each
repo, finds Markdown and text files, and indexes them. Each repo may optionally
pin a specific branch via the `:branch` suffix — otherwise the default branch
is used.

### Setup

```yaml
# config/local.yaml
sources:
  github:
    token: ${GITHUB_TOKEN}                 # repo:read scope
    code:
      repos:
        - your-org/your-docs-repo          # default branch
        - your-org/runbooks:develop        # pinned branch
```

Each entry in `repos` is an `owner/repo[:branch]` selector. The list must be
non-empty — an empty list is a startup error.

### Creating a GitHub Token

1. Go to [https://github.com/settings/tokens](https://github.com/settings/tokens)
2. Click **Generate new token (classic)**
3. Select scope: `repo` (for private repos) or `public_repo` (for public repos only)
4. Copy the token and either export it as `GITHUB_TOKEN` or put it directly in `sources.github.token`

### Run Ingestion

```bash
docker compose restart server ingest   # read the new config
docker compose exec server docbrain-ingest   # run a pass now, or wait for the next scheduled one
```

### What Gets Ingested

DocBrain ingests all `.md` and `.txt` files in the repository. It respects directory structure and uses file paths as metadata for source citations.

### Monorepo?

If your docs are in a subdirectory of a larger repo, DocBrain still ingests the whole repo but filters for documentation files. Future versions will support path filtering.

---

## Image Extraction (Confluence)

When ingesting from Confluence, DocBrain automatically downloads images (diagrams, screenshots, flowcharts) from each page and uses a vision-capable LLM to generate detailed descriptions. These descriptions are injected into the document content and indexed alongside the text — making image content searchable and available for Q&A.

**This is enabled by default.** No extra configuration needed if your LLM provider supports vision.

### How It Works

1. During page processing, DocBrain extracts image references from the HTML
2. Downloads each image attachment from the Confluence API
3. Sends the image to the configured LLM's vision endpoint
4. Injects the description into the Markdown before chunking

### Which Providers Support Vision?

| Provider | Vision Support | Notes |
|----------|---------------|-------|
| AWS Bedrock | Yes | Uses Claude's native vision via Messages API |
| Anthropic | Yes | Uses Claude's native vision via Messages API |
| OpenAI | Yes | Uses GPT-4o vision via Chat Completions API |
| Ollama | Depends on model | Vision models (`llava`, `llama3.2-vision`, `moondream`) work. Text-only models (`llama3.1`) are auto-detected on first call — images are skipped with a warning, no failures. |

### Guardrails

| Guardrail | Value | Reason |
|-----------|-------|--------|
| Max images per page | 20 | Prevent runaway LLM costs on image-heavy pages |
| Min image size | 5KB | Skip icons, avatars, decorative images |
| Max image size | 10MB | Skip huge files |
| Allowed types | `png`, `jpeg`, `gif`, `webp` | Skip PDFs, ZIPs, videos |
| Timeout per image | 30s | Don't block the pipeline |

### Disabling Image Extraction

```env
IMAGE_EXTRACTION_ENABLED=false
```

When disabled, images get a `[Image: filename.png]` placeholder in the text (the pre-existing behavior). You can re-enable later and re-ingest to pick up image descriptions.

### Cost

Image descriptions use the `HAIKU_MODEL_ID` model if set (recommended for cost efficiency), otherwise falls back to `LLM_MODEL_ID`. With Claude Haiku, expect ~$0.001 per image. A full ingestion of 1000 pages with ~3 images each costs roughly $3.

---

## Real-Time Sync: Confluence Webhooks

By default, DocBrain ingests documents on a schedule (the compose `ingest` service, the chart's ingest CronJob, or `docbrain-ingest` run by hand). But if you want pages to sync **automatically** the moment they're created, updated, or deleted in Confluence, enable webhook integration.

### What It Does

| Confluence Event | DocBrain Action |
|-----------------|-----------------|
| `page_created` | Fetches the new page, chunks it, embeds it, indexes it |
| `page_updated` | Deletes old chunks, re-fetches, re-chunks, re-indexes |
| `page_restored` | Same as created |
| `page_removed` / `page_trashed` | Deletes the page's chunks from OpenSearch and marks it deleted in PostgreSQL |

All processing happens asynchronously — DocBrain returns `200 OK` to Confluence immediately and syncs in the background.

### Step 1: Generate a Webhook Secret

Pick a strong random string. This secret is shared between Confluence and DocBrain for HMAC-SHA256 signature verification.

```bash
# Generate a random secret
openssl rand -hex 32
```

### Step 2: Configure DocBrain

Set the webhook secret as an environment variable (it's a runtime secret injected by the environment):

```env
# .env — webhook secret only
CONFLUENCE_WEBHOOK_SECRET=your-generated-secret-here
```

Confluence credentials must also be set in `config/local.yaml` (DocBrain needs API access to fetch page content when a webhook fires):

```yaml
# config/local.yaml
confluence:
  base_url: https://yourcompany.atlassian.net/wiki
  api_token: your-api-token
  user_email: you@yourcompany.com
```

Restart the server. You should see:

```
[startup] Confluence webhook integration enabled
```

If you see `CONFLUENCE_WEBHOOK_SECRET set but missing CONFLUENCE_BASE_URL/API_TOKEN — webhook sync disabled`, check that both `CONFLUENCE_BASE_URL` and `CONFLUENCE_API_TOKEN` are set.

If you see `CONFLUENCE_WEBHOOK_SECRET is set but blank`, set a secret. A blank value counts as not set, so the webhook stays off.

### Step 3: Configure the Webhook in Confluence

#### Confluence Cloud

1. Go to your Confluence instance → **Settings** (gear icon) → **Webhooks** (under "Atlassian Admin" → find your site)
2. Or use the Atlassian admin: `https://admin.atlassian.com` → your site → **Settings** → **Webhooks**
3. Click **Create webhook**
4. Configure:

| Field | Value |
|-------|-------|
| **URL** | `https://<your-docbrain-domain>/confluence/events` |
| **Secret** | The same secret you set in `CONFLUENCE_WEBHOOK_SECRET` |
| **Events** | Select: `page_created`, `page_updated`, `page_removed`, `page_trashed`, `page_restored` |

5. Save and activate the webhook.

> **Important:** The URL must be HTTPS and publicly reachable from Atlassian's servers. If DocBrain runs behind a firewall, you'll need an ingress or tunnel (e.g., ngrok for testing, or a proper reverse proxy in production).

#### Confluence Data Center (Self-Hosted)

1. Go to **Administration** → **Further Configuration** → **Webhooks** (or install the Webhook plugin if not available)
2. Create a webhook with the same URL and secret as above
3. Select the page events you want to track

### Step 4: Verify

Create or edit a page in Confluence. Within a few seconds, check the DocBrain server logs:

```
[confluence] Processing page_updated for page 'My Test Page' (id=12345)
[confluence] Updated page 'My Test Page' — 8 chunks re-indexed
```

Then ask a question about the content you just changed:

```bash
docbrain-cli ask "What did I just write about?"
```

The answer should reflect the latest content.

### Security

- Every incoming webhook is verified using **HMAC-SHA256** with the shared secret
- The signature is checked via the `X-Hub-Signature: sha256=<hex>` header
- Constant-time comparison prevents timing attacks
- Request body is limited to 1MB
- If verification fails, DocBrain returns `401 Unauthorized` and ignores the event

### Webhooks vs. Scheduled Ingest

| | Webhooks | Scheduled Ingest (`docbrain-ingest`) |
|---|---|---|
| **Latency** | Seconds after page edit | Up to one interval: `INGEST_INTERVAL_SECS` with compose (an hour by default), the CronJob schedule on Kubernetes |
| **Scope** | Single page per event | All pages in configured spaces |
| **Use case** | Real-time sync for active teams | Bulk initial load, catch-up, re-indexing |
| **Requirements** | Public HTTPS URL, Confluence webhook config | Just a cron schedule |

**Recommendation:** Use both. Run scheduled ingest as a daily safety net (catches anything webhooks might miss — network blips, downtime), and use webhooks for real-time updates.

---

## Real-Time Capture: `@docbrain capture` and `/docbrain capture`

DocBrain supports on-demand capture from GitHub PRs/issues, GitLab MRs, and Slack threads. Capture **only ingests** the thread into the knowledge base — it does not generate a Q&A reply. After capture, you can search the content with `/docbrain ask` (Slack) or the API. A captured Slack thread stays searchable in full only until DocBrain has summarized it ([What gets indexed from a Slack thread](#what-gets-indexed-from-a-slack-thread)).

### What Capture Does

| Platform | Trigger | What's indexed | Reply |
|----------|---------|----------------|-------|
| GitHub | Comment `@docbrain capture` on any PR or issue | PR/issue description + all comments | Posts a reply comment confirming capture |
| GitLab | Comment `@docbrain capture` on any MR | MR title, description, all human discussion notes | Posts a reply note confirming capture |
| Slack | Message shortcut, `@DocBrain capture` mention, or `/docbrain capture` | All thread messages, user names resolved | Posts a message in the thread confirming capture |

Capture is separate from the Q&A commands. To ask a question, just mention DocBrain — `@DocBrain <your question>` in Slack, or `@docbrain <your question>` on a GitHub PR / GitLab MR. The bot replies with an answer drawn from your indexed knowledge base. (You can also still type `@DocBrain ask <question>` in Slack — both forms work.)

---

## GitHub PR/Issue Capture

Comment `@docbrain capture` on any GitHub pull request or issue to immediately index the discussion.

**Requirements:** GitHub webhook configured to send `issue_comment` and `pull_request_review_comment` events to DocBrain.

### Setup

```env
GITHUB_CAPTURE_WEBHOOK_SECRET=your-webhook-secret   # generate with: openssl rand -hex 32
GITHUB_CAPTURE_TOKEN=ghp_...                         # Personal access token with repo:read scope
```

Optional access control (recommended for shared installations):

```env
GITHUB_CAPTURE_ALLOWED_REPOS=myorg/backend,myorg/frontend  # Only these repos can trigger capture
GITHUB_CAPTURE_ALLOWED_USERS=alice,bob                      # Only these users can trigger capture
```

### Register the Webhook in GitHub

1. Go to your repository: **Settings → Webhooks → Add webhook**
2. Fill in:
   - **Payload URL:** `https://your-docbrain-host/api/v1/github/events`
   - **Content type:** `application/json`
   - **Secret:** same value as `GITHUB_CAPTURE_WEBHOOK_SECRET`
   - **Events:** select `Issue comments` and `Pull request review comments`
3. Save

### What Gets Indexed

- Issue/PR title, description, and all comments
- Cross-document references (URLs to other PRs, Jira tickets, Confluence pages, etc.) are extracted and stored in the reference graph
- Threads over 500KB are skipped (DocBrain posts a reply explaining the limit)
- Threads under 200 characters are skipped as too short

### Reply Behavior

On success, DocBrain posts a comment:
```
✅ Captured by DocBrain — 12 chunks indexed and immediately searchable.
This thread will feed Autopilot's next gap analysis run.
```

On failure:
```
⚠️ Capture failed: <error message>
```

### Security and Access Control

- All incoming webhooks are verified via HMAC-SHA256 (`X-Hub-Signature-256` header)
- `GITHUB_CAPTURE_ALLOWED_REPOS` — restrict to specific `owner/repo` pairs
- `GITHUB_CAPTURE_ALLOWED_USERS` — restrict to specific GitHub usernames
- Empty allowlists = all users and repos can trigger capture (acceptable for private org webhooks)

---

## GitLab MR Capture

Comment `@docbrain capture` on any GitLab merge request to immediately index the full MR discussion.

**Requirements:** `GITLAB_CAPTURE_WEBHOOK_SECRET` and `GITLAB_CAPTURE_TOKEN` configured, webhook registered in GitLab.

### Step 1: Configure DocBrain

```env
GITLAB_CAPTURE_WEBHOOK_SECRET=your-webhook-secret   # generate with: openssl rand -hex 32
GITLAB_CAPTURE_TOKEN=glpat-...                       # Personal access token with api scope
GITLAB_CAPTURE_BASE_URL=https://gitlab.com           # Default; set for self-hosted GitLab
```

Optional allowlists (recommended for shared instances):

```env
GITLAB_CAPTURE_ALLOWED_USERS=alice,bob          # Only these users can trigger capture
GITLAB_CAPTURE_ALLOWED_PROJECTS=myorg/myrepo    # Only these projects can trigger capture
```

### Step 2: Register the Webhook in GitLab

1. Go to your project: **Settings → Webhooks**
2. Fill in:
   - **URL:** `https://your-docbrain-host/api/v1/gitlab/events`
   - **Secret token:** same value as `GITLAB_CAPTURE_WEBHOOK_SECRET`
   - **Trigger:** enable **Comments**
3. Click **Add webhook**

### Step 3: Test It

Open any merge request and add a comment containing `@docbrain capture`. Within a few seconds, DocBrain replies with a note on the MR:

```
✅ Captured by DocBrain — 12 chunks indexed and immediately searchable.
This MR will feed Autopilot's next gap analysis run.
```

### What Gets Indexed

- MR title and description
- All human discussion notes (system notes — merge events, label changes, approval events — are excluded)
- Cross-document references — URLs and GitLab shorthand references (`!123`, `#123`) are extracted, resolved, and stored in the reference graph
- Threads over 500KB are skipped silently (too large for the embedding pipeline)

### Reply Behavior

- On success: DocBrain posts a note confirming the chunk count
- On failure: DocBrain posts `⚠️ Capture failed: <error>`
- Replies require `GITLAB_CAPTURE_TOKEN` to be set (token is also used to fetch MR notes)
- The allowlist check is applied to the **commenter** (the user who wrote `@docbrain capture`), not the MR author

### Security and Access Control

- All incoming webhooks are verified via the `X-Gitlab-Token` header (constant-time comparison)
- `GITLAB_CAPTURE_ALLOWED_USERS` — restrict to specific GitLab usernames (the commenter, not the MR author)
- `GITLAB_CAPTURE_ALLOWED_PROJECTS` — restrict to specific project paths (e.g. `myorg/myrepo`)
- If no allowlists are configured, any user in any project can trigger capture — consider setting `GITLAB_CAPTURE_ALLOWED_PROJECTS` at minimum

---

## Slack Thread Capture

Capture any Slack thread into DocBrain using one of three methods:

- **Message shortcut (recommended):** Right-click a message in the thread → **Shortcuts** → **Capture to DocBrain**
- **Bot mention:** Type `@DocBrain capture` in the thread (requires Event Subscriptions with `app_mention`)
- **Slash command:** `/docbrain capture` — works outside threads, but **Slack blocks slash commands inside threads**, so use the shortcut or @mention instead

**Note:** Capture only ingests the thread. Use `/docbrain ask <question>` separately to query the knowledge base.

### Setup

Ensure the Slack bot is installed and `SLACK_BOT_TOKEN` is configured. The bot needs `channels:history` and `users:read` OAuth scopes. For @mention support, also enable Event Subscriptions and add the `app_mentions:read` scope. See the [Slack integration guide](slack.md) for full setup steps.

### Usage

1. Open a Slack thread with a substantive discussion
2. Use the **message shortcut** (right-click → Shortcuts → Capture to DocBrain), type **`@DocBrain capture`** in the thread, or run **`/docbrain capture`** (outside threads only)
3. DocBrain fetches all messages, resolves user names, and indexes the conversation

Within ~15 seconds, DocBrain posts back in the thread:
```
✅ Thread from #platform-incidents captured into DocBrain (8 chunks indexed).
It's now searchable and will be used by Autopilot's next gap analysis.
```

The thread's full text stays searchable only until DocBrain has summarized it. See [What gets indexed from a Slack thread](#what-gets-indexed-from-a-slack-thread).

### Access Control

By default, any user in any channel can trigger capture (via shortcut, @mention, or slash command). Restrict access with:

```env
SLACK_CAPTURE_ALLOWED_CHANNELS=platform-team,infra-review  # channel names (no #) or IDs
SLACK_CAPTURE_ALLOWED_USERS=alice,U01234567                 # usernames or user IDs
```

- Channel check matches against both `channel_name` and `channel_id`
- User check matches against both `user_name` and `user_id`
- If rejected, DocBrain responds with an ephemeral message: `⚠️ You don't have permission to use /docbrain capture in this channel.`

### What gets indexed from a Slack thread

- All thread messages with resolved display names and timestamps
- Cross-document references (URLs to PRs, tickets, Confluence pages, etc.) are extracted from messages and stored in the reference graph
- Threads under 200 characters are skipped as too short
- The thread is searchable as soon as the reply appears. DocBrain then sends the last 8,000 characters (`DISTILLATION_MAX_CONTENT_CHARS`) to the model, which writes up to five summaries (`DISTILLATION_MAX_FRAGMENTS`). When it stores at least one, the thread's own text leaves search and only the summaries stay, so anything said earlier in a longer thread can no longer be found
- To keep whole threads searchable, set `DISTILLATION_ENABLED=false` before you capture them. DocBrain then writes no summaries, for pull requests and issues either

---

## Capture Lifecycle and Freshness

### Who stands behind a capture

A capture is served the moment it is written; nothing waits for an admin. Every capture says who wrote
its words and what checks it, and the console's **Captures** page shows it:

- **Two writers.** A person (from the IDE through the skill, the CLI, the API or a `/capture` command):
  *Recorded by <name>*. DocBrain itself, summarising a thread, a pull request or a CI run:
  *Summarised by DocBrain from <source>*, with the person who asked for it credited as its capturer.
- **Four labels**, computed when it is read: *Cited code still there* (a premise it declares holds),
  *A cited line is gone* (a two-line `code` premise has lost one of its lines: a quiet grey mark, no alert),
  *Code it rests on changed* (a premise is broken: answers that cite it carry a warning and its author
  is told once), *Not checked against code* (nothing checks it, and every reader can see that).
- **Its author manages it.** Edit (a person-written capture, while it is served), Withdraw (at any
  time, with a reason shown with it; it leaves answers at once), Delete (only until an answer has used
  it). An admin can Purge it everywhere, or withdraw every capture of one author with a reason.
- **Limits.** One author may write `fragments.max_per_author_per_hour` captures an hour (default 60).
  The same text from the same author within 24 hours is refused with the existing capture's id, so the
  agent revises it (`docbrain_revise`) instead of writing it twice.
- **Where it helped** — the people it helped this month, the open questions it closed, and what the
  questions were about — is shown to its author only, on the capture's page. Counts are of people,
  never of answers, and never name who asked.
- **No drafts composed from clusters.** Composing a draft from a cluster of captures is removed
  (`POST /api/v1/fragments/clusters/compose` answers `410 Gone`): a composed draft copied captures'
  text outside the checks that keep them true. The cluster listing (`GET /api/v1/fragments/clusters`)
  is deprecated, with `Deprecation` and `Sunset: 1 Jan 2027` headers, and is removed in a later release.

### Space Assignment

Captured content is stored under a meaningful space name derived from the source:

| Source | Space assigned |
|--------|---------------|
| GitHub PR/issue | `owner/repo` (e.g., `myorg/backend`) |
| GitLab MR | `group/project` (e.g., `platform/api`) |
| Slack thread | Channel name (e.g., `platform-incidents`) |

This means `allowed_spaces` ACL filtering works as expected — setting `allowed_spaces: ["platform-incidents"]` on an API key will correctly scope answers to Slack captures from that channel, GitHub captures from a matching repo, etc.

### Staleness and Time Decay

Unlike incident records (Jira, PagerDuty, Zendesk), which are permanent historical events, **captured content decays with age**. A GitHub PR discussing an architecture from 5 years ago, or a Slack thread about a since-replaced system, should score low in freshness — not be treated as always-current.

- The freshness scorer uses the **original content creation date** (when the PR/MR was opened, when the Slack thread started) as the age baseline — not the time DocBrain captured it.
- Captures age through the standard time-decay curve: a 2-year-old architectural discussion will score significantly lower freshness than a recent one. What that score does depends on whether a reranker is configured:
  - **No reranker** (`RAG_RERANK_PROVIDER=none`, the default): freshness also scales each result's retrieval score, so an older capture ranks below a newer one of similar relevance.
  - **With a reranker** (any other provider): retrieval ranks on relevance alone, so an old capture that answers the question is still picked. Its age is not hidden: a source whose freshness has fallen into the stale or needs-review band is labelled that way to the model writing the answer.
  - Autopilot reads the same score: it looks at the stalest documents first when it searches for pages to fix, and breaks a tie between two candidate pages in favour of the fresher one.
- **Re-capturing the same thread** (via message shortcut, `@DocBrain capture`, or `@docbrain capture` on a PR) updates the content but preserves the original creation date as the age baseline.

Either way, outdated design decisions, replaced architectures and deprecated processes are never deleted — the historical record stays available to explicit search — and the model writing an answer from a stale one is told that it is stale.

---

## Re-Ingestion and Updates

### Updating Documents

The scheduled pass picks up changes (every hour with compose); to pick them up now:

```bash
docker compose exec server docbrain-ingest
```

DocBrain uses upsert logic — new and changed documents are updated, unchanged documents are skipped. This is safe to run repeatedly.

### Scheduled Ingestion (docker compose)

The `ingest` service in `docker-compose.yml` runs a pass when the stack starts and every `INGEST_INTERVAL_SECS` seconds after (3600 by default; `0` runs once). A pass that fails before the first success is retried after 60 s. `docker compose logs -f ingest` follows it.

### Scheduled Ingestion (Kubernetes)

The Helm chart includes a CronJob that runs ingestion on a schedule:

```yaml
# In values.yaml
ingest:
  schedule: "0 */6 * * *"  # every 6 hours
```

### Full Re-Index

If you change your embedding provider (e.g., from Ollama to OpenAI), you need a full re-index because embedding dimensions differ between providers. Delete the OpenSearch index and re-ingest:

```bash
# Delete the existing index
curl -X DELETE http://localhost:9200/docbrain_chunks

# Re-ingest everything
docker compose exec server docbrain-ingest
```

---

## Multiple Sources

DocBrain supports ingesting from multiple providers simultaneously. Simply
declare each under `sources:` — enablement is structural (a sub-source runs
if its block is present in YAML). There is no `INGEST_SOURCES` env var.

```yaml
# config/local.yaml
confluence:
  base_url: https://acme.atlassian.net/wiki
  user_email: you@acme.com
  api_token: ATATT3x...
  space_keys: DOCS,ENG

sources:
  github:
    token: ${GITHUB_TOKEN}
    pull_requests:
      repos:
        - acme/platform
        - acme/docs
      lookback_days: 365

  jira:
    base_url: https://acme.atlassian.net
    user_email: you@acme.com
    api_token: ${JIRA_API_TOKEN}
    projects:
      - ENG
      - OPS

  slack:
    token: ${SLACK_INGEST_TOKEN}
    threads:
      channels:
        - "#incident-response"
        - "#eng-platform"
```

Then run a single ingestion pass to pull from all sources:

```bash
docker compose exec server docbrain-ingest
```

Documents from different sources coexist in the same index and are searched together.

---

## Next Steps

- [External Connectors](./connectors.md) — build a connector for any knowledge source (ServiceNow, Notion, SharePoint, custom databases, etc.)
- [Configuration Reference](./configuration.md) — all ingestion-related environment variables
- [Provider Setup](./providers.md) — configure embedding providers for ingestion
- [Architecture](./architecture.md) — how the ingestion pipeline works under the hood
