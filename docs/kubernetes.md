# Kubernetes Deployment

Deploy DocBrain to Kubernetes using the included Helm chart.

## Prerequisites

- Kubernetes 1.26+
- Helm 3.x
- `kubectl` configured for your cluster

---

## Helm Install

### 1. Clone the repository

```bash
git clone https://github.com/docbrain-ai/docbrain.git
cd docbrain
```

The chart is in `helm/docbrain/`. You don't need a Helm repository — install directly from the local path.

#### The fingerprint key

DocBrain needs `DOCBRAIN_FINGERPRINT_KEY` to fingerprint the secrets it finds. The chart generates one on first
install (32 random bytes) into its own Secret, `<fullname>-fingerprint-key` (`docbrain-fingerprint-key` for a release
named `docbrain`), annotated `helm.sh/resource-policy: keep`. Every `helm upgrade` and reinstall looks it up and
reuses it (a `helm rollback` reapplies a stored manifest holding the same value), and `helm uninstall` leaves it in place. Delete it by hand only to start fresh: a new key
reopens every restored or declined secret finding. Back that Secret up, separately from your database backups. The
other credentials stay in the main Secret, which uninstall removes as before.

Supply your own when you want to hold it in your secret store, and always when the chart is rendered offline
(`helm template`, Argo CD): `lookup` returns nothing there, so a new key would be rendered every time.

```bash
--set fingerprintKey="$DOCBRAIN_FINGERPRINT_KEY"   # e.g. generated once with: openssl rand -base64 32
# or a Secret you manage (the chart then renders none):
--set fingerprintKeySecret.existingSecret=my-fingerprint-key --set fingerprintKeySecret.key=DOCBRAIN_FINGERPRINT_KEY
```

A value set with `--set fingerprintKey` is kept by Helm in the release values (`helm get values`); to keep it out of
Helm's records, prefer `fingerprintKeySecret.existingSecret`. Supplying your own key after one was generated is a key
change (findings reopen).

`existingSecret` (the other credentials) does not cover the key; the chart still generates and keeps its own
fingerprint-key Secret unless `fingerprintKeySecret.existingSecret` is set. See
[configuration.md](./configuration.md#the-fingerprint-key).

### 2. Choose your LLM provider

DocBrain supports Anthropic, OpenAI, AWS Bedrock, and Ollama. Pass the provider and credentials at install time.
`llm.modelId`, `embedding.modelId` and every other model setting default to empty, which means the provider's
default model, so the examples below can drop them. With `llm.provider=anthropic` that is `claude-sonnet-5-5`, and
with `embedding.provider=openai` it is `text-embedding-3-small`: the models the chart named before. With
`embedding.provider=bedrock` it is `cohere.embed-v4:0`, and with `ollama`, `nomic-embed-text`.

#### Anthropic (Claude)

```bash
helm install docbrain ./helm/docbrain \
  --set llm.provider=anthropic \
  --set llm.modelId=claude-sonnet-5-5 \
  --set llm.anthropicApiKey=sk-ant-... \
  --set embedding.provider=openai \
  --set embedding.modelId=text-embedding-3-small \
  --set embedding.openaiApiKey=sk-...
```

#### OpenAI

```bash
helm install docbrain ./helm/docbrain \
  --set llm.provider=openai \
  --set llm.modelId=gpt-4o \
  --set llm.openaiApiKey=sk-... \
  --set embedding.provider=openai \
  --set embedding.modelId=text-embedding-3-small
  # embedding.openaiApiKey defaults to llm.openaiApiKey if not set
```

#### AWS Bedrock

```bash
helm install docbrain ./helm/docbrain \
  --set llm.provider=bedrock \
  --set llm.modelId=us.anthropic.claude-sonnet-5-5 \
  --set embedding.provider=bedrock \
  --set embedding.modelId=cohere.embed-v4:0
```

Bedrock uses IAM — configure `serviceAccount.annotations` with your IRSA role ARN instead of API keys:

```bash
helm install docbrain ./helm/docbrain \
  --set llm.provider=bedrock \
  --set "serviceAccount.annotations.eks\.amazonaws\.com/role-arn=arn:aws:iam::123456789012:role/docbrain-bedrock-role"
```

#### Ollama (local/self-hosted)

Basic (e.g. 8B):

```bash
helm install docbrain ./helm/docbrain \
  --set llm.provider=ollama \
  --set llm.ollamaBaseUrl=http://ollama-service:11434 \
  --set llm.modelId=llama3.1 \
  --set embedding.provider=ollama \
  --set embedding.modelId=nomic-embed-text
```

For **large models (e.g. 70B)** set `llm.fastModelId` so intent/rewrite stay fast, and `llm.ollamaTimeoutSecs` to avoid "error decoding response body" when the model takes longer than 2 minutes:

```bash
helm install docbrain ./helm/docbrain \
  --set llm.provider=ollama \
  --set llm.ollamaBaseUrl=http://ollama-service:11434 \
  --set llm.modelId=llama3.1:70b \
  --set llm.fastModelId=llama3.1:8b \
  --set llm.ollamaTimeoutSecs=300 \
  --set embedding.provider=ollama \
  --set embedding.modelId=nomic-embed-text
```

### 3. Choose your ingestion source

#### Local documents (default)

The chart creates a PersistentVolumeClaim and mounts it at `ingest.localDocsPath`. Upload your documents to that path.

```bash
helm install docbrain ./helm/docbrain \
  --set llm.provider=anthropic \
  --set llm.anthropicApiKey=sk-ant-... \
  --set ingest.localDocsPath=/data/docs \
  --set ingest.docsStorage=10Gi
```

#### Confluence

```bash
helm install docbrain ./helm/docbrain \
  --set llm.provider=anthropic \
  --set llm.anthropicApiKey=sk-ant-... \
  --set ingest.confluence.baseUrl=https://yourcompany.atlassian.net \
  --set ingest.confluence.email=user@yourcompany.com \
  --set ingest.confluence.apiToken=ATATT... \
  --set ingest.confluence.spaceKeys=ENG,PLAT
```

For specific pages (instead of full spaces):

```bash
  --set ingest.confluence.pageIds=421856743,41912006
```

For Confluence Data Center (self-hosted):

```bash
  --set ingest.confluence.apiVersion=v1 \
  --set ingest.confluence.tlsVerify=false   # if using a private CA
```

#### Multiple sources

Ingestion sources with more than one target (GitHub, GitLab, Slack, Jira,
Linear, etc.) need YAML-shaped configuration because their resource lists
can't be expressed in a single env var. Put them under the `ingest.sources`
subtree in a values override file:

```yaml
# my-values.yaml
llm:
  provider: anthropic
  anthropicApiKey: sk-ant-...

ingest:
  confluence:                 # legacy flat shape — kept for Confluence
    baseUrl: https://yourcompany.atlassian.net
    email: user@yourcompany.com
    apiToken: ATATT...
  sources:                    # rendered into a ConfigMap, mounted at /app/config/local.yaml in the server and the ingest
    local:
      path: /data/docs
    github:
      token: ${GITHUB_TOKEN}   # from Kubernetes secret env var
      pull_requests:
        repos:
          - acme/platform
          - acme/docs
        lookback_days: 365
    jira:
      base_url: https://yourcompany.atlassian.net
      user_email: bot@yourcompany.com
      api_token: ${JIRA_API_TOKEN}
      projects:
        - ENG
        - PLAT
```

```bash
helm install docbrain ./helm/docbrain -f my-values.yaml
```

Every resource list (`repos`, `projects`, `channels`, `teams`, …) must be
non-empty — an empty list is a startup error. See
[configuration.md](./configuration.md) for the full `sources:` shape and
selector grammar.

Supported sub-source names (these end up as the `source_type` on ingested
documents): `local`, `confluence`, `github`, `github_pr`, `slack_thread`,
`jira`, `linear`, `pagerduty`, `opsgenie`, `zendesk`, `intercom`, `gitlab_mr`.

### 4. Verify the install

```bash
# Check pod status
kubectl get pods -l app.kubernetes.io/instance=docbrain

# Watch rollout
kubectl rollout status deployment/docbrain-server

# Check server logs
kubectl logs deployment/docbrain-server -f

# Get the bootstrap admin key from the Helm-managed Secret
# The secret name is <fullname>-initial-admin-secret: docbrain-initial-admin-secret for a release named docbrain
# ("Upgrade" below says how the chart names objects for another release name)
kubectl get secret docbrain-initial-admin-secret \
  -o jsonpath='{.data.BOOTSTRAP_ADMIN_KEY}' | base64 -d
```

The bootstrap admin key lives in its own Secret, separate from operational credentials. The key is **never printed to logs** — always retrieve it from the Secret directly as shown above. The server is given that Secret's key and registers it on its first boot; its log then says `Bootstrap admin key registered from BOOTSTRAP_ADMIN_KEY env var`.

The server registers a bootstrap key only while no admin key exists, so the Secret holds a key that does not work in
three cases:
- **An install first made with a chart before 1.6.7.** That chart did not give the server the Secret's key: the
  server made its own at first boot (written to `/app/admin-bootstrap-key.txt` in its container, gone once the server
  restarts). An upgrade does not change that. Sign in with that first key or an admin key you created.
- **The Secret was deleted, then `helm upgrade` ran.** The upgrade renders a new Secret with a new key, which is
  never registered. Your first key still works.
- **The chart is rendered offline** (`helm template`, Argo CD): `lookup` returns nothing there, so every render
  makes a new key and only the one present at the server's first boot is registered. Put `BOOTSTRAP_ADMIN_KEY` in a
  Secret you manage instead ([Using Existing Secrets](#using-existing-secrets)).

**Bootstrap key lifecycle:**

| Event | Secret | Database |
|-------|--------|----------|
| `helm install` | Created with generated key | Key registered on first server boot |
| `helm upgrade` | Key preserved via `lookup` — never regenerated (except offline renders, above) | No-op |
| `kubectl delete secret ...-initial-admin-secret` | Gone (the next `helm upgrade` makes a new one whose key is never registered) | Key still active — safe to delete once you have real keys |
| `bootstrapKey.enabled=false` + `helm upgrade` | Helm deletes the Secret | Key still active: this value alone does not revoke it (step 3 below does) |
| `helm uninstall` | Deleted | Key record remains in DB (now inactive after revocation, or still active if not) |

**The initial-admin-secret is intentionally separate from the main Secret** (`docbrain-secret` holds DB passwords and API keys). You can delete, inspect, or manage it without touching operational credentials.

**Recommended first-boot flow:**

1. Retrieve the bootstrap key and log in.
2. Create a named admin API key (or configure SSO).
3. Disable the bootstrap key — one command, no manual DB or API calls:

```bash
helm upgrade docbrain ./helm/docbrain --reuse-values --set bootstrapKey.enabled=false \
  --set-string server.env.BOOTSTRAP_KEY_ENABLED=false
```

`--reuse-values` keeps every setting you installed with (provider, keys, sources); without it, this upgrade would
put them all back to the chart's defaults. Run it with the chart you installed; to move to a newer chart at the same
time, see [Upgrade](#upgrade).

This simultaneously:
- Stops rendering `initial-admin-secret` → Helm deletes it on upgrade
- Puts `BOOTSTRAP_KEY_ENABLED=false` in the ConfigMap → the server restarts (its settings changed) and revokes the key
  from the database. `bootstrapKey.enabled=false` on its own only removes the Secret; the key stays active.

To verify it's gone:

```bash
kubectl get secret docbrain-initial-admin-secret   # should return NotFound
kubectl logs deployment/docbrain-server | grep -i bootstrap
# → "BOOTSTRAP_KEY_ENABLED=false — revoked 1 bootstrap key(s) from database"
```

### 5. Access the UI

The web UI needs the Ingress. It sends its API calls to the same address the page was loaded from, and the Ingress is what routes `/api/*` on that address to the server. Port-forwarding only the web service gives you a page that loads, but every API call (sign-in included) returns 404.

To try it locally, on a cluster with an ingress controller:

```bash
helm upgrade docbrain ./helm/docbrain --reuse-values \
  --set ingress.enabled=true \
  --set ingress.host=localhost
# open http://localhost (or whatever address your ingress controller listens on)
```

For production, set a real host and TLS: see [Ingress](#ingress) below.

The CLI and coding agents don't need the web UI. To reach the API directly, forward the server port and point them at it:

```bash
kubectl port-forward svc/docbrain-server 3000:3000
export DOCBRAIN_SERVER_URL="http://localhost:3000"
```

---

## Configuration

### Using a values file (recommended for production)

Instead of many `--set` flags, use a `values.yaml` override file:

```yaml
# my-values.yaml
llm:
  provider: anthropic
  modelId: claude-sonnet-5-5
  anthropicApiKey: sk-ant-...

embedding:
  provider: openai
  modelId: text-embedding-3-small
  openaiApiKey: sk-...

ingest:
  sources: confluence
  schedule: "0 */6 * * *"
  confluence:
    baseUrl: https://yourcompany.atlassian.net
    email: user@yourcompany.com
    apiToken: ATATT...
    spaceKeys: ENG,PLAT

server:
  corsAllowedOrigins: "https://docbrain.yourcompany.com"

ingress:
  enabled: true
  host: docbrain.yourcompany.com
  tls: true
  tlsSecretName: docbrain-tls
```

```bash
helm install docbrain ./helm/docbrain -f my-values.yaml
helm upgrade docbrain ./helm/docbrain -f my-values.yaml
```

### Using External Databases

By default the chart deploys PostgreSQL, OpenSearch, and Redis in-cluster as StatefulSets. For production, use managed services instead:

```bash
helm install docbrain ./helm/docbrain \
  --set llm.provider=anthropic \
  --set llm.anthropicApiKey=sk-ant-... \
  --set postgresql.internal=false \
  --set postgresql.externalUrl="postgresql://docbrain:pass@rds-host.us-east-1.rds.amazonaws.com:5432/docbrain" \
  --set opensearch.internal=false \
  --set opensearch.externalUrl="https://my-cluster.us-east-1.es.amazonaws.com:9200" \
  --set redis.internal=false \
  --set redis.externalUrl="redis://my-cluster.cache.amazonaws.com:6379"
```

### Storage classes

If your cluster requires a specific StorageClass (e.g. `gp3` on EKS, `premium-rwo` on GKE):

```bash
helm install docbrain ./helm/docbrain \
  --set postgresql.storageClassName=gp3 \
  --set opensearch.storageClassName=gp3 \
  --set redis.storageClassName=gp3 \
  --set ingest.storageClassName=gp3   # for local docs PVC
```

Leave empty to use the cluster's default StorageClass.

### Using Existing Secrets

To avoid putting secrets in Helm values (recommended for GitOps workflows), create a Secret manually and reference it:

```bash
kubectl create secret generic docbrain-secrets \
  --from-literal=ANTHROPIC_API_KEY=sk-ant-... \
  --from-literal=OPENAI_API_KEY=sk-... \
  --from-literal=POSTGRES_PASSWORD=your-db-password \
  --from-literal=BOOTSTRAP_ADMIN_KEY=db_sk_...  # optional, auto-generated if absent
```

```bash
helm install docbrain ./helm/docbrain \
  --set existingSecret=docbrain-secrets \
  --set llm.provider=anthropic \
  --set embedding.provider=openai
```

When `existingSecret` is set, the chart does **not** create its own Secret.

### Vault / External Secrets

For Vault Agent injection, use `server.vaultAnnotations` and `server.secrets`:

```yaml
server:
  vaultAnnotations:
    vault.hashicorp.com/agent-inject: "true"
    vault.hashicorp.com/role: "docbrain"
    vault.hashicorp.com/agent-inject-secret-config: "secret/docbrain/config"
  secrets:
    ANTHROPIC_API_KEY: ""   # populated by Vault Agent sidecar
```

### Ingress

```bash
helm install docbrain ./helm/docbrain \
  --set ingress.enabled=true \
  --set ingress.className=nginx \
  --set ingress.host=docbrain.yourcompany.com \
  --set ingress.tls=true \
  --set ingress.tlsSecretName=docbrain-tls \
  --set ingress.proxyReadTimeout=600
```

The Ingress routes `/api/*` to the server (port 3000) and everything else to the web UI (port 3001).

**Request timeout for document generation.** `POST /api/v1/generate` is a long
synchronous call — it runs gather → reasoning → writing → quality + freshness/grounding
critics, which takes minutes for a broad or tool-heavy ask. The `ingress.proxyReadTimeout`
value (default `600` seconds) drives the nginx `proxy-read-timeout`; if you front the
cluster with an AWS ALB, set its `idle_timeout` to the **same** value (via
`ingress.annotations` → `alb.ingress.kubernetes.io/load-balancer-attributes:
idle_timeout.timeout_seconds=600`) so the lower of the two can't silently cut the request
off with a 502. **Raise it to `900` or higher when live tools / agentic generation are
enabled** — tool-enabled generation makes multiple LLM + tool round-trips and runs longer
than a from-scratch draft.

### SSO / OAuth

See [docs/rbac.md](rbac.md) for full SSO setup. Quick example for GitHub OAuth:

```bash
helm install docbrain ./helm/docbrain \
  --set githubOAuth.enabled=true \
  --set githubOAuth.clientId=Iv1.abc123 \
  --set githubOAuth.clientSecret=... \
  --set githubOAuth.redirectUri=https://docbrain.yourcompany.com/api/v1/auth/github/callback \
  --set oidc.webUiUrl=https://docbrain.yourcompany.com
```

### Sign-in for apps

Lets Claude Code and other MCP apps connect to `https://docbrain.yourcompany.com/api/v1/mcp` by
signing in and being allowed, with no API key ([Coding Agents](agents.md#setup)). Off until you turn it on:

```bash
helm upgrade docbrain ./helm/docbrain --reuse-values \
  --set webBaseUrl=https://docbrain.yourcompany.com \
  --set oauthServer.enabled=true
```

`webBaseUrl` must be the one https address of the console and the API, and every SSO provider must
land people on it (leave the `webUiUrl` values unset, or equal to it). The Ingress routes the two discovery
documents, `/.well-known/oauth-authorization-server` and `/.well-known/oauth-protected-resource`, to
the server. DocBrain reads each app's metadata document from the internet; without outbound access,
set `oauthServer.documentProxy` or register the document under **Settings › Sign-in for apps**, where
admins also see whether it is on and why, pause new sign-ins and revoke connections.

The server pod gets `terminationGracePeriodSeconds: 180`: on shutdown it waits up to 130 s for captures
an MCP client started.

So that the sign-in limits count each person rather than the ingress, give the server the number of
proxies of yours in front of it: `1` for an ingress controller such as ingress-nginx, `2` behind Google
Cloud's HTTP(S) load balancer, which adds the client and its own address:
`--set-string server.env.TRUSTED_PROXY_HOPS=1` ([Configuration](configuration.md)).

### Autopilot (AI gap analysis)

Autopilot is **enabled by default**. To adjust the gap analysis interval (default: 6 hours):

```bash
helm upgrade docbrain ./helm/docbrain \
  --set autopilot.gapAnalysisIntervalHours=24
```

To disable:

```bash
helm upgrade docbrain ./helm/docbrain \
  --set autopilot.enabled=false
```

### Image tags

| Tag | Use case |
|-----|----------|
| `edge` | Latest commit from `main`. Unstable — good for local testing. |
| `latest` | Latest stable release. It moves with every release, so the chart never uses it by default. |
| `1.6.7` | One release, pinned — the kind of tag the chart runs by default (its `appVersion`). |

Every DocBrain image the chart runs (server, web, trainer and the ingest job) defaults to the chart's own `appVersion`
(`helm/docbrain/Chart.yaml`): `server.image.tag`, `web.image.tag` and `trainer.image.tag` are empty in `values.yaml`.
The chart and its images move together. Set a tag only to run another build:

```bash
# Pin to a specific older release
helm install docbrain ./helm/docbrain \
  --set server.image.tag=1.1.10 \
  --set web.image.tag=1.1.10

# Use the latest unstable edge build
helm install docbrain ./helm/docbrain \
  --set server.image.tag=edge \
  --set server.image.pullPolicy=Always \
  --set web.image.tag=edge \
  --set web.image.pullPolicy=Always
```

---

## Upgrade

Back up the database first: going back to the older version may need it ([Roll back](#roll-back)). With the chart's
PostgreSQL and a release named `docbrain`, run this in the clone you installed from ([Helm Install](#helm-install),
step 1). `git pull` brings the new release's chart, and the chart in `./helm/docbrain` decides which version runs:

```bash
# The upgrade runs only when the backup worked and is not empty. Each run writes a new file named for the time it
# started, so running it again after a failed attempt never replaces the backup from before the first one.
git pull &&
  f=docbrain-before-upgrade-$(date +%Y%m%d-%H%M%S).dump &&
  kubectl exec docbrain-postgres-0 -- pg_dump -U docbrain -d docbrain -Fc > "$f" &&
  test -s "$f" &&
  helm upgrade docbrain ./helm/docbrain -f my-values.yaml
```

With an external database (`postgresql.internal: false`), back it up with that database's own tools.

These commands, and those in [Roll back](#roll-back), are for a release named `docbrain`. The chart names each object
`<fullname>-<component>`, where `<fullname>` is the release name when it contains `docbrain` (release `docbrain-prod`:
pod `docbrain-prod-postgres-0`, deployment `docbrain-prod-server`) and `<release>-docbrain` otherwise (release `kb`:
pod `kb-docbrain-postgres-0`, deployment `kb-docbrain-server`); `fullnameOverride` or `nameOverride` changes it. `helm`
commands and the `app.kubernetes.io/instance` label take the release name itself.

A chart deploys the images of its own version: the 1.6.7 chart runs the 1.6.7 server, web and trainer images. Two
things keep an older image tag across an upgrade: a values file that sets `server.image.tag`, `web.image.tag` or
`trainer.image.tag` (a copy of an older `values.yaml` says `tag: latest`; delete those lines), and `--reuse-values`,
which keeps the last release's values, `tag: latest` included (use `--reset-then-reuse-values`, Helm 3.14 or later, to
take the new chart's defaults and keep your own settings).

The server restarts automatically when a setting it reads changes: the chart's settings ConfigMap, its Secret, or
its `local.yaml` (`ingest.sources`, `freshness.exclusionRules`, `freshness.eventBasedSpaces`), through checksum
annotations on its pod template. PostgreSQL, OpenSearch, Redis and the web console read none of these, so a
settings change does not restart them; the upgrade to 1.6.7, the chart version that took those annotations off,
restarts PostgreSQL, OpenSearch and the web console once (Redis never carried one). A Secret you supply with `existingSecret` is not the chart's to watch: after changing it, run
`kubectl rollout restart deployment/<fullname>-server` (`<fullname>` as above).

### Roll back

`helm rollback` restores the older chart and its images, but not the database. The server migrates the database when
it starts, and an older server does not start on a database a newer one has migrated: it stops, and its log shows
`Failed to run migrations: VersionMissing(<N>)`, where `<N>` is a migration the newer server applied. So
`helm rollback` alone is enough only when no migration shipped between the two versions. A row in this list installed
at the time of the upgrade is a migration the newer server applied:

```bash
kubectl exec docbrain-postgres-0 -- psql -U docbrain -d docbrain -c \
  'SELECT version, installed_on FROM _sqlx_migrations ORDER BY version DESC LIMIT 5'
```

If there is none, `helm rollback docbrain` is all it takes. If there is one, put the backup from before the upgrade
back before the older server starts. Whatever was written to the database after the backup is lost. The commands are
for a release named `docbrain`: for another, put your `<fullname>` where an object name starts `docbrain-`, and your
release name in the `helm` commands and the `instance` label ([Upgrade](#upgrade) says how the chart names objects).

First stop everything that writes to the database: the server, the trainer (without `trainer.enabled` its two lines
say the deployment is not found, which is fine) and the ingest. Scaling to 0 returns before the pods exit, so the
`wait` holds until the server and trainer pods are gone:

```bash
kubectl scale deployment/docbrain-server --replicas=0
kubectl scale deployment/docbrain-trainer --replicas=0
kubectl patch cronjob/docbrain-ingest -p '{"spec":{"suspend":true}}'
kubectl wait --for=delete pod --timeout=5m \
  -l 'app.kubernetes.io/instance=docbrain,app.kubernetes.io/component in (server,trainer)'
kubectl get jobs
```

When `kubectl get jobs` shows no ingest job running, restore and roll back. Set `backup` to the backup taken before
the first upgrade attempt (`ls docbrain-before-upgrade-*.dump` lists them; the name sorts by time), `revision` to the
revision from before the upgrade (`helm history docbrain` lists them), and the replica counts to your
`server.replicas` and `trainer.replicaCount`. Only when the restore worked does the rest run: the chart and its images
roll back, then what was stopped starts again, the trainer last.

```bash
backup=docbrain-before-upgrade-20261122-101500.dump
revision=4
kubectl exec -i docbrain-postgres-0 -- pg_restore -U docbrain -d postgres --clean --if-exists --create \
  --exit-on-error < "$backup" && {
  helm rollback docbrain "$revision" &&
  kubectl scale deployment/docbrain-server --replicas=1 &&
  kubectl patch cronjob/docbrain-ingest -p '{"spec":{"suspend":false}}' &&
  kubectl scale deployment/docbrain-trainer --replicas=1
}
```

When the restore stops, nothing after it runs: fix what stopped it (most often something still connected: an ingest
job, or a pod still exiting) and run the second block again. When `helm rollback` fails, the server and the ingest
stay stopped: fix it and run the rest of the second block.

---

## Change the PostgreSQL password

The chart's own PostgreSQL has a default password that anyone can read in the chart. Any pod that can reach the
database can sign in with it. On a new install, set `postgresql.password` in your values file before the first
`helm install`. With `existingSecret`, the password is the `POSTGRES_PASSWORD` in your Secret.

On an existing install, PostgreSQL has already stored the first password in its volume and doesn't read the chart's
value again. Change the password in the database first and in the chart right after. These steps keep your data: they
change one password and don't touch the volume. Between steps 3 and 4 the running server can't open new database
connections. The commands are for a release named `docbrain` ([Upgrade](#upgrade) says how the chart names objects).

1. Back up the database:

    ```bash
    kubectl exec docbrain-postgres-0 -- pg_dump -U docbrain -d docbrain -Fc > docbrain-before-password.dump
    ```

2. Make a password. Use only letters and digits, because the chart puts it into a URL as it is:

    ```bash
    openssl rand -hex 24
    ```

3. Set it in the database. `psql` asks for the new password twice:

    ```bash
    kubectl exec -it docbrain-postgres-0 -- psql -U docbrain -d docbrain -c '\password docbrain'
    ```

4. Set `postgresql.password` to the same value in `my-values.yaml`, then run the upgrade, which restarts the server:

    ```bash
    helm upgrade docbrain ./helm/docbrain -f my-values.yaml
    kubectl rollout status deployment/docbrain-server
    ```

    With `existingSecret`, change `POSTGRES_PASSWORD` in your Secret and run
    `kubectl rollout restart deployment/docbrain-server` in place of the upgrade.

5. If you run the trainer, restart it too, because it doesn't restart by itself:

    ```bash
    kubectl rollout restart deployment/docbrain-trainer
    ```

If the server's log says `password authentication failed`, the two values differ: repeat step 3 with the password from
your values file. `helm rollback` to a revision from before this change brings the old password back to the server, so
set the old one in the database as well.

---

## Uninstall

```bash
helm uninstall docbrain
```

PersistentVolumeClaims are **not** deleted by default (they are annotated with `helm.sh/resource-policy: keep`). To remove them manually:

```bash
kubectl delete pvc -l app.kubernetes.io/instance=docbrain
```

---

## Monitoring

The server exposes a `/health` endpoint used by Kubernetes readiness and liveness probes. For deeper monitoring:

- **Logs**: `kubectl logs deployment/docbrain-server -f` — structured JSON (set `LOG_FORMAT=json`) or human-readable compact format
- **Metrics**: Set `server.env.RUST_LOG=info` for timing logs on each RAG pipeline phase
- **Ingestion**: Monitor the CronJob for failures: `kubectl get cronjob docbrain-ingest`

---

## Scaling

- **API Server**: Increase `server.replicas` for horizontal scaling. Sessions are stored in Redis so any replica can serve any request.
- **OpenSearch**: For large document sets, use a managed OpenSearch cluster (set `opensearch.internal=false`).
- **Ingestion**: The CronJob runs as a single instance (`concurrencyPolicy: Forbid`) — this is intentional to prevent duplicate indexing.

---

## Troubleshooting

### Server crashes with no log output

The server logs are available even on crash. If you see `CrashLoopBackOff` with empty logs, check init containers first:

```bash
kubectl describe pod -l app.kubernetes.io/name=docbrain
kubectl logs <pod-name> -c wait-for-postgres
kubectl logs <pod-name> -c wait-for-opensearch
```

Then check the main container:

```bash
kubectl logs <pod-name> --previous
```

### Config not loading

The server and the ingest read the image's settings from `/app/config/` inside the container, and the chart's
`local.yaml` (from `ingest.sources`, `freshness.exclusionRules` and `freshness.eventBasedSpaces`) is mounted at
`/app/config/local.yaml` in both whenever one of those values is set. To see what the server reads:
`kubectl exec deploy/<fullname>-server -- cat /app/config/local.yaml` (`<fullname>` is `docbrain` for a release named
`docbrain`; [Upgrade](#upgrade) says how the chart names objects).

### OpenSearch StatefulSet patch fails

If you change OpenSearch probe settings and get a "field is immutable" error, delete the StatefulSet with orphan cascade and re-run helm upgrade:

```bash
kubectl delete statefulset docbrain-opensearch --cascade=orphan
helm upgrade docbrain ./helm/docbrain -f my-values.yaml
```

### Helm stuck in `pending-install`

```bash
kubectl delete secret sh.helm.release.v1.docbrain.v1
helm install docbrain ./helm/docbrain -f my-values.yaml
```
