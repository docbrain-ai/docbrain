# Open-source crates

Everything DocBrain runs on your developer machines, in your editor, or offline in CI lives here under the MIT license:

| Crate | What it does | License |
|---|---|---|
| [`docbrain-knowledge`](docbrain-knowledge/) | Parses and evaluates `.knowledge/` Markdown records against a repository tree, with a published JSON Schema, formal semantics, and conformance suite | MIT |
| [`docbrain-mcp`](docbrain-mcp/) | Defines DocBrain's 13 MCP tools (`docbrain_context`, `docbrain_sources`, capture, freshness, Q&A) for `/api/v1/mcp` over HTTP and provides the stdio connector for local-only editors | MIT |
| [`docbrain-cli`](docbrain-cli/) | Provides the `docbrain` CLI (`context`, `status`, `check-claims`, `login`, `token`, `connect`, `ask`, `sources`, `freshness`, `generate`, `evidence`, `health`) and the standalone `docbrain-verify` binary | MIT |
| [`docbrain-evidence`](docbrain-evidence/) | Verifies signed `.dbev` evidence bundles offline (`VALID`, `TAMPERED`, or `CANNOT_VERIFY`), paired with the zero-dependency Python verifier in [`../tools/verify_dbev.py`](../tools/verify_dbev.py) | MIT |

## Why these crates are open

These crates hold the code that runs on developer machines, handles local credentials, evaluates `.knowledge/` checks, and verifies `.dbev` bundles. You can read, build, and test all four without a running server.

The DocBrain server ships as container images under the [Business Source License 1.1](../LICENSE-SERVER).

## Build and test

From the repository root:

```bash
cargo build --workspace
cargo test --workspace
```

Every change to `crates/` runs through public CI in [`.github/workflows/clients.yml`](../.github/workflows/clients.yml).

## Contributing

These crates are mirrored from the main repository on each release. Open issues and pull requests directly against `docbrain-ai/docbrain`; accepted changes are synced upstream and ship in the next release. See [CONTRIBUTING.md](../CONTRIBUTING.md).
