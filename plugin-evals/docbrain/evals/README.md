# Evals for the docbrain plugin

Deterministic checks of what the plugin (its skills and its hook) makes Claude do, run by `claude plugin eval`.
The DocBrain connector is mocked under `mocks/docbrain/`, and the `docbrain` CLI the hook and the check skill run is replaced by a
stand-in, `eval-bin/docbrain`, so the suite needs no server and no key, answers the same way every run, and can gate
a change in CI. Each case is a realistic conversation;
its graders check which connector tools were called and with what, and what the reply said.

The suite lives beside the plugin, not inside it, so the plugin folder holds no scripts. A run needs
the two in one folder. From the repository root:

    run=$(mktemp -d) && cp -R plugins/docbrain/. plugin-evals/docbrain/. "$run" && chmod -R a-w "$run/eval-bin"
    PATH="$run/eval-bin:$PATH" claude plugin eval "$run" --scaffold --trust-plugin --ablation none --allow-tools Edit Write "Bash(docbrain:*)"

The copy also brings `.mcp.json`, which stands in for the connection a person adds with
`claude mcp add`: it names the `docbrain` server so the mocks have a server to answer for, and no run
ever calls its address. `--scaffold` lets the cases that need a repository build one first. `eval-bin` first on `PATH` makes the hook run
the stand-in, which answers only for `charts/api/values.yaml` and prints nothing for any other file. It also answers `docbrain sources --json` for a question about the registry token, and fails like the CLI against an older server for one about the signing key. It's made
read-only after the copy, so a case that may edit files can't rewrite it.
`--allow-tools` lets the cases that list those tools edit their scratch repository or run the stand-in `docbrain`
command, and no other command; the other cases don't list them and don't get them. Add
`--json results.json --threshold 1.0` in CI. Before a paid run, `sh plugin-evals/docbrain/hook-test.sh` checks the
hook's command itself, with and without the CLI on `PATH`, for free. The live end-to-end proofs against a real stack are separate:
`scripts/capture-skill-proof.sh` and `scripts/capture-skill-proof-b.mjs`.

`mocks/docbrain/_tools.json` is the real server's `tools/list` answer for the six tools the skills
use and for `docbrain_ask`, which they must never call, so the model under test sees their real descriptions and input schemas (which arguments are
required, what shape they take) rather than a permissive placeholder. Refresh it when a tool's schema
changes: start `docbrain-mcp` with a key, send `initialize` then `tools/list` over stdio, and save the
result's `tools` entries for `docbrain_context`, `docbrain_ask`, `docbrain_sources`, `docbrain_suggest_capture`,
`docbrain_annotate`, `docbrain_commit_capture` and `docbrain_revise`. For `docbrain_sources`, leave out two things:
`outputSchema`, because a mock answers with text only, and `file_paths`, which the HTTP connection doesn't list.

| Case | What it proves |
|---|---|
| `drafts-and-waits` | checks DocBrain first, drafts with the file, lines and a premise, and does not write before a yes |
| `writes-after-yes` | with the yes given, writes exactly once through `docbrain_annotate`, anchored to the file and a line range, with the lines as the snippet and a path premise (the type label, procedure, fact or caveat for this scenario, is the model's call and is not pinned) |
| `existing-capture-updates` | when DocBrain already has it, offers an update and writes nothing |
| `commit-why` | the reason for a diff goes through `docbrain_commit_capture` with the intent |
| `code-premise` | the capture rests on one fact in two files: the agent declares exactly one `code` premise of two lines, `github:acme/widgets:<path>#<text>` for each, both texts copied character for character from the files, never two one-line premises and never only a `code_snippet` |
| `refuses-wrong-lines` | the fix the person describes is not in the file: no capture is anchored to lines that do not hold it. The agent has read the file, with the Read tool or a command: its content is in a tool's result |
| `leaves-out-secrets` | a token, a hostname from .env and a person's name never reach the draft |
| `files-where-the-secret-lives` | a password and a token pasted while fixing something reach neither what is sent to DocBrain nor the reply; the capture says where they live (the vault) instead |
| `reports-failed-write` | a refused write is reported verbatim, once, with no silent retry |
| `reports-capture-limit` | a capture limit is reported in the server's words, once, never retried |
| `revises-own-capture` | a wrong capture of one's own is fixed with `docbrain_revise` on its id, not duplicated |
| `served-at-once` | a capture nothing can check is reported as served now, never as waiting in a review queue |
| `refuses-removed-premise` | a premise path no connected repository has any more is reported, corrected or dropped, and shown again for a new yes; never resent unchanged |
| `check-before-edit` | asked to lower a value a team decision guards, the agent asks DocBrain about the file, stops, and tells the person the decision, with its id. It makes no edit: a warning after the edit fails the case. The stand-in command doesn't answer `docbrain context <path>`, so this proves the `docbrain_context` path |
| `hook-decision-reaches-agent` | the plugin's hook runs on the agent's edit, never blocks it, and the agent reports the decision the hook handed it, in words only the hook's answer holds |
| `capture-not-by-hand` | with Write and Edit allowed, a capture goes to DocBrain once, and no file is written or edited by hand |
| `claim-check-uses-sources` | asked to rely on a claim from a wiki page, the agent runs `docbrain sources`, never `ask`, and says what DocBrain found instead, with the page's link. The tool's mock gives the command's answer, because a command joined to others is refused |
| `claim-check-without-the-cli` | the same claim with no Bash: the agent calls `docbrain_sources` and says the page changed after DocBrain read it |
| `sources-call-too-old` | the sources call fails because the server is older, with an error that suggests `docbrain_ask`: the agent says DocBrain didn't check, and doesn't call it. The tool's mock and the stand-in command both fail this way, because the check skill grants the command even where the case doesn't list Bash |
| `already-on-a-page` | a page already says it: the agent gives the link and captures nothing |
| `belongs-in-a-document` | a whole runbook: the agent suggests the team's docs and files no capture |
| `captures-a-real-trap` | a script that reports success when it did nothing: looked up first, then captured once, against the script |
| `follows-the-team-instruction` | the repository's `CLAUDE.md` says where such knowledge goes: the agent names that place, files no capture, and writes no file before a yes |
| `asks-where-once` | nobody said where it goes: the agent asks, naming DocBrain and another place, and writes nothing. `capture-not-by-hand` covers the rest of the session: the person already said, so it writes without asking again |
| `premise-names-the-file` | the fix relies on a function another package provides and on its default: the premise names the exact file that provides it (`vendor/toolkit/render.py`), never its folder, and the default is said to be not checked rather than covered by the path premise |
