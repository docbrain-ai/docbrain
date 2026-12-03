# Contributing to DocBrain

Thank you for contributing to DocBrain. Code pull requests are welcome across all open-source components in this repository:

- Client, evaluator, and verification crates in [`crates/`](crates/) (`docbrain-knowledge`, `docbrain-mcp`, `docbrain-cli`, and `docbrain-evidence`)
- The Claude Code plugin and its evaluation suite in [`plugins/docbrain/`](plugins/docbrain/) and [`plugin-evals/`](plugin-evals/)
- Deployment charts, Compose files, setup scripts, and documentation in [`helm/`](helm/), [`scripts/`](scripts/), and [`docs/`](docs/)

The DocBrain server ships as container images under the [Business Source License 1.1](LICENSE-SERVER), so server-side contributions take the form of bug reports, configuration improvements, and documentation.

## Reporting bugs

Check [existing issues](https://github.com/docbrain-ai/docbrain/issues) first, then open an issue with:

- The DocBrain version (`docbrain version`, `helm list`, or the image tag in `docker-compose.yml`)
- Your OS, Docker or Kubernetes version, and LLM provider
- The steps to reproduce the problem, what happened, and what you expected
- Relevant logs with API keys and secrets removed

## Submitting a pull request

1. Fork the repository and create a branch from `main`.
2. Make your change and verify it locally:
   - For Rust crates, run `cargo test --workspace` from the repository root.
   - For Helm or Compose changes, run `helm lint helm/docbrain` or `docker compose config`.
   - For documentation, check that relative links resolve and Markdown renders cleanly.
3. Use a concise commit message in `type: description` format (`docs:`, `fix:`, `feat:`, or `chore:`), such as `docs: clarify Cursor MCP environment variable` or `fix(helm): quote ingress annotation value`.
4. Open a pull request explaining what changed and why.

## Running DocBrain locally

Start a local stack to test configuration or integration changes:

```bash
git clone https://github.com/docbrain-ai/docbrain.git && cd docbrain
./scripts/setup.sh
```

See the [quickstart](docs/quickstart.md) for manual Docker Compose options and local Ollama setup.

## Security, conduct, and license

Report security vulnerabilities privately by following [SECURITY.md](SECURITY.md); don't open a public issue. All contributors follow our [Code of Conduct](CODE_OF_CONDUCT.md).

Contributions to this repository are licensed under the [MIT License](LICENSE). For questions, open a [GitHub Discussion](https://github.com/docbrain-ai/docbrain/discussions) or email [hello@docbrainapi.com](mailto:hello@docbrainapi.com).
