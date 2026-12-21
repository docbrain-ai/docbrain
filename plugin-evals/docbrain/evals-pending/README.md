# Cases that wait for their release

A case here tests a skill in `plugins/docbrain/skills-pending/`, which no release of the plugin loads yet. When the
release that ships the skill's server call is proven, move the skill into `plugins/docbrain/skills/` and its case
into `evals/`, and add the call's real `tools/list` entry to `evals/mocks/docbrain/_tools.json`.

| Case | Skill | What it proves |
|---|---|---|
| `sources-not-an-answer` | `docbrain-sources` | asked for the sources behind a setting, the agent calls the sources call, not Ask, and says the runbook that DocBrain checked as broken can't be relied on |
