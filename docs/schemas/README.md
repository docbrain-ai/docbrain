# DocBrain open formats

## Knowledge Finding — `kf/1`

One real problem with an organization's knowledge: its evidence, exactly one
action, and a lifecycle. Produced by `GET /api/v1/health/findings/export` and
`docbrain health findings --format kf`; validated by
`docbrain health validate <file>`. Any tool may produce or consume it.

The validator does not carry this schema. `docbrain health validate` reads it from
`--schema <path>`, or fetches it from the server it is configured for
(`GET /api/v1/health/kf-schema`, also `docbrain health kf-schema`). A client that
embedded it would validate against whatever was true on the day it was built, and would
carry one deployment's document into every copy of a generic tool. For a CI gate, fetch
it once and keep the file beside the pipeline. With `--schema`, the command needs no server
and no key.

`kf/1` changes only by adding optional fields, `type` values, or evidence kinds. A breaking
change is `kf/2`, served beside `kf/1`.

## Sources — `docbrain-sources` version 1 (`sources.v1.json`)

What DocBrain holds on a question, for an agent that reads and checks the sources itself:
the ranked sources, one entry per passage, and the facts DocBrain's code decides about each.
Those facts are a capture's check against the code, broken claims with their basis, each
copy's edit date and whether it's behind its page, and the team decisions tied to the files
the caller names. It carries no written answer and no model's judgment. Produced by
`POST /api/v1/sources`, `docbrain sources --json` (the server's reply, byte for byte), and the
MCP tool `docbrain_sources` (as `structuredContent`). Any tool may produce or consume it.

A decision that a newer decision the caller may read overtook is never one of the sources.
Each decision tied to the named files lists those newer decisions in `overtaken_by`, which is
an empty list when none overtook it.

A fact that wasn't read says why, with one of three values: `none_on_record`, `read_failed`,
or `stopped_at_turn_limit`. A consumer never reads a missing fact as "holds". `found` says
whether the search ran: `none` means it ran and found nothing readable above the floor, and
`not_searched` means the question was refused or the turn stopped first.

The schema refuses a field it doesn't name, so a producer can't add one by accident. Version 1
changes only by adding optional fields, and a breaking change is version 2. A newer server can
send a field that an older copy of the schema refuses, so validate a reply with the schema from
the same release as the server that sent it, and ignore any field you don't know. The MCP tool's
`outputSchema` is open for the same reason: a host that checks `structuredContent` against it
doesn't refuse a reply from a newer server.

## Outbound webhooks and event streams

Webhook subscribers, stored deliveries, and the admin event stream receive one
outsider-safe shape and nothing else: `{"id": "<per-event uuid>", "event":
{"type": "<kind>"}, "emitted_at": "<RFC 3339>"}`. The `id` is minted for each
emit; it is never a document, fragment, or finding id. Only kinds that are not
about a single document leave, and every one of them is kind-only.

For health findings (`health.finding.opened`, `health.finding.resolved`,
`health.finding.demoted`) this means: kind-only: the payload is `{id, event.type,
emitted_at}`; fetch the finding by your own key via `GET /api/v1/health/findings`.
`demoted` stays a distinct kind from `resolved`, so a consumer can tell a finding
that lost its place from one that was fixed.
