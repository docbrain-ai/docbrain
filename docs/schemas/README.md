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
Those facts are a capture's check against the code and whether the code contradicts it, how many
of a page's claims were checked, broken claims with their basis, each copy's edit date and whether
it's behind its page, and the team decisions tied to the files the caller names. It carries no
written answer and no model's judgment. Produced by `POST /api/v1/sources`, `docbrain sources
--json` (the server's reply, byte for byte), and the MCP tool `docbrain_sources` (as
`structuredContent`). Any tool may produce or consume it.

A decision that a newer decision the caller may read overtook is never one of the sources.
Each decision tied to the named files lists those newer decisions in `overtaken_by`, which is
an empty list when none overtook it. A server older than the field leaves it out, which says
nothing about the decision.

A fact that wasn't checked says why: `none_on_record`, `none_settled`, `claims_may_be_older`,
`read_failed`, or `stopped_at_turn_limit`. A document's check separates five cases, and `label`
says each in words:

| The page | `state` | Also sent |
|-|-|-|
| no claim on record | `not_checked` | `why`: `none_on_record` |
| claims on record, none settled by a check | `not_checked` | `why`: `none_settled`, and `claims` |
| claims on record, read before the page was last indexed | `not_checked` | `why`: `claims_may_be_older` |
| at least one claim checked, none broken | `no_break_found` | `claims`: how many were checked, of how many |
| a broken claim | `broken` | `stale_claims`: which ones |

A page's claim is a file path it names. `no_break_found` says a connected repository held at
least one of those paths at the last check, and that none broke. It doesn't say the page is
right, or that it answers the question. For a caller limited to some spaces or sources, the
counts and the first two cases cover only claims about repositories they can read, and `label`
says so. A consumer never reads a missing fact as a good one.

A capture's `check` is one word for all its claims. When the code contradicts a claim
that can be named to the caller, the entry also has `contradicted`, with the check that says so
and the claims it names, whatever `check` reads. A `state` you don't know there is still a
contradiction. The field is never null. If it's absent, no claim that can be named to the caller
contradicts the capture, or its claims weren't read. That doesn't clear the capture, so read
`check` and `stale_claims` too. `check` says when the claims weren't read. A claim that broke in
a repository the caller can't read is only in `stale_claims`, without its name.

`found` says whether the search ran: `none` means it ran and found nothing readable above the
floor, and `not_searched` means the question was refused or the turn stopped first.

Version 1 grows by adding fields and words, and a breaking change is version 2. The schema
accepts both, so any copy of it validates a reply from a newer server. If you read the format,
follow two rules:

- Ignore a field you don't know.
- Read a word you don't know as "not checked", never as a finding and never as "no problem
  found". The words a field can hold today are its `examples` in the schema.

The MCP tool's `outputSchema` is open in the same way.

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
