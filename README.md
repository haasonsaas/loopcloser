# LoopCloser

Local loop-closing assistant for your homelab. JSON-first CLI (`lc`) + minimal TUI.

## Agent-first design (JSON friendly)

LoopCloser is built for agents and automations:

- JSON output by default for every command
- structured error envelopes (machine-readable `errorCode`, `errorType`, `retryable`) + typed exit codes
- JSONL + TSV support for list outputs (`itemId` included in JSONL)
- text output only when you explicitly pass `--text` or `--format text`
- no writes without explicit `--apply` or `lc apply`
- `lc agent-help` and `lc doctor` for machine-readable metadata and health checks
- JSON envelope for every command with `apiVersion`, `schemaVersion`, `generatedAt`, `durationMs`, `warnings`, `traceId`
- cursor-based pagination + field projection for agent token control
- `--output-last-message` + `--fail-on-warnings` for automation pipelines

## Install

```bash
cargo build --release
```

Binary: `target/release/lc`

If you pull updates, rebuild the binary so new subcommands (like `doctor` / `agent-help`) are present.

## Policy (YAML)

LoopCloser creates a default policy file on first run:

- macOS: `~/Library/Application Support/loopcloser/policy.yaml`
- Linux: `~/.config/loopcloser/policy.yaml`

You can still point to a legacy `policy.rules` file with `--policy`.

View it:

```bash
lc policy --show
```

Lint it:

```bash
lc policy --lint
```

Explain which rules match:

```bash
lc policy --explain "waiting on Bob"
lc policy --explain '{"text":"waiting on Bob","title":"Follow up"}'
```

## Core commands

Capture text and propose edits (no writes without `--apply`):

```bash
lc capture "<text>"
```

Apply a proposal (batch edits through `things-agent-cli`):

```bash
lc apply <proposal-id>
lc apply <id1> <id2> --continue-on-error
```

Loop radar (GitHub + Things + optional calendar):

```bash
lc loops --calendar
```

Agent-sized loops:

```bash
lc loops --max-items 50 --max-age-days 7
```

Morning brief (Things brief + loops + one nudge):

```bash
lc brief --calendar
```

Weekly cleanup (stale, blocked, waiting-too-long, duplicate-ish):

```bash
lc review
```

Proposal lifecycle:

```bash
lc proposals list
lc proposals show <proposal-id>
lc proposals prune --dry-run
```

Calendar follow-up audit (dry-run report):

```bash
lc calendar --lookback-days 3
```

Minimal TUI:

```bash
lc tui --calendar
```

## Optional integrations

### GitHub (`gh`)

Used for review requests + assigned issues. Cached by default.

- Disable cache: `LC_GH_NO_CACHE=1`
- Cache TTL seconds: `LC_GH_CACHE_TTL_SECONDS=300`
- CLI overrides: `lc loops --no-cache`, `lc loops --cache-ttl 120`

### Things (`things-agent-cli`)

Local task storage and updates.

Set `LC_THINGS_CLI=/path/to/things-agent-cli` if it is not in PATH.

### Calendar (optional)

Set `LC_CALENDAR_CMD` to a command that outputs JSON events to stdout.
Expected JSON array schema:

```json
[
  {
    "id": "evt_123",
    "title": "Weekly sync",
    "start": "2026-01-24T18:00:00-08:00",
    "end": "2026-01-24T18:30:00-08:00",
    "notes": "...",
    "url": "https://...",
    "attendees": ["alice@example.com"],
    "follow_up": false
  }
]
```

LoopCloser flags meetings missing follow-ups when:

- meeting is in the past
- `follow_up` is not true
- notes do not contain follow-up keywords

### LLM capture (optional)

LoopCloser auto-detects LLM CLIs in this order:

1. `LC_LLM_CMD` (custom command)
2. `claude` (Claude Code CLI)
3. `codex` (OpenAI Codex CLI)

You can override with `LC_LLM_PROVIDER=auto|custom|claude|codex`.

Set `LC_LLM_CMD` to a command that accepts raw text on stdin and returns JSON:

```json
{
  "title": "...",
  "notes": "...",
  "tags": ["..."] ,
  "urls": ["..."],
  "project": "...",
  "area": "...",
  "checklist": ["..."] ,
  "tasks": ["..."]
}
```

Enable it explicitly:

```bash
lc capture "<text>" --llm
```

Claude Code CLI example (auto-detected):

```bash
claude -p "<prompt>" --output-format json
```

Codex CLI example (auto-detected):

```bash
codex exec --output-schema /path/to/schema.json --output-last-message /path/to/out.json --sandbox read-only --skip-git-repo-check "<prompt>"
```

## JSON-first output

Default output is JSON for agent friendliness. Text output is opt-in:

```bash
lc loops --text
lc brief --text
lc loops --format text
```

Additional formats:

```bash
lc loops --format jsonl
lc proposals list --format tsv
```

JSONL emits one envelope per list item (loops / proposals list).

JSON streaming (start/item/done envelopes):

```bash
lc loops --json-stream
lc proposals list --json-stream
lc review --json-stream
lc calendar --json-stream
lc doctor --json-stream
```

Envelope shape (truncated):

```json
{
  "command": "capture",
  "apiVersion": "2026-01-25",
  "schemaVersion": "2026-01-25",
  "generatedAt": "2026-01-25T12:00:00-08:00",
  "timezone": "-08:00",
  "durationMs": 12,
  "traceId": "trace-123",
  "idempotencyKey": "key-abc",
  "dryRun": false,
  "warnings": [],
  "cache": {
    "key": "loops-...",
    "ageSeconds": 120,
    "ttlSeconds": 300,
    "sources": {
      "github": {
        "reviewRequests": {"hit": true, "ageSeconds": 120, "ttlSeconds": 300},
        "assignedIssues": {"hit": false, "ageSeconds": null, "ttlSeconds": 300}
      }
    }
  },
  "result": {
    "proposal": {"id": "..."},
    "path": "/path/to/proposal.json"
  }
}
```

`cache` is populated for `lc loops` to provide a stable key, age/TTL, stale flag, and per-source cache signals.

## Pagination / cursors

List commands support cursor-based pagination and `--since` filtering (RFC3339):

```bash
lc loops --limit 20 --cursor 0
lc loops --since 2026-01-20T00:00:00-08:00
lc proposals list --limit 50 --cursor 50
```

Page metadata is returned in the envelope `page` object.
`nextCursor` is a stable token (prefix `lc1:`) based on item IDs and sort order.

## Ordering + field projection

```bash
lc loops --order updated-at
lc proposals list --order created-at
lc loops --fields source,title,url,itemId
lc proposals list --fields id,summary,created_at
```

Nested fields + aliases (dot paths + `alias:path`):

```bash
lc review --fields titles:report.stale.title,waiting:report.waiting
lc loops --fields id:itemId,meta.updatedAt,title
```

## Idempotency + trace IDs

Safe retries for writes:

```bash
lc capture "<text>" --apply --idempotency-key capture-001
lc apply <proposal-id> --idempotency-key apply-001
```

Trace IDs (echoed in output + logs):

```bash
lc loops --trace-id run-123
```

## Output-last-message

Write the final JSON envelope to a file:

```bash
lc loops --output-last-message /tmp/loops.json
```

Applies to JSON/JSONL outputs.

## Fail on warnings

Exit non-zero if warnings are present (useful in automation):

```bash
lc loops --fail-on-warnings
```

Exit code: `6`.

## Structured logging

Structured logs to stderr when enabled:

```bash
LC_LOG_FORMAT=json lc loops
LC_LOG_FORMAT=text lc apply <proposal-id>
```

## Request/response tracing

Capture inputs/outputs to disk:

```bash
LC_TRACE_DIR=./traces lc capture "<text>"
```

## Guardrails (enforced)

- Writes require `--apply` or `lc apply <proposal-id>`.
- Task creation, completion, deadline changes, and outbound messaging always require confirmation (`lc apply --confirm`).
- Safe edits (tags, notes, checklists, URLs, title normalization, move/pin) can run unattended.

## Loop sources

GitHub via `gh`:

- review requests
- PRs awaiting your review
- issues assigned to you

Things via `things-agent-cli`:

- `waiting` tag older than N days
- stale items by age or inactivity

Calendar via `LC_CALENDAR_CMD` (optional):

- meetings missing follow-up capture

This is a tool you'll use in a terminal 5-20 times a day without resentment.
Agent metadata + diagnostics:

```bash
lc agent-help
lc agent-help --schema
lc agent-help --schema --write
lc schemas
lc doctor
lc config
```

Command schema output for any command:

```bash
lc loops --output-schema /tmp/loops.schema.json
```

Schema name override:

```bash
lc loops --output-schema /tmp/schema.json --schema-name error
```

Schema variant (stream):

```bash
lc loops --output-schema /tmp/loops.stream.schema.json --schema-variant stream
```

## External loop sources (optional)

Drop JSON files into:

- macOS: `~/Library/Application Support/loopcloser/sources.d/*.json`
- Linux: `~/.config/loopcloser/sources.d/*.json`

Example file:

```json
{
  "name": "jira",
  "command": "jira issues --json",
  "items": [
    {"title": "Static item", "url": "https://...", "meta": {"priority": "p1"}}
  ]
}
```

Command output should be a JSON array of `LoopItem` objects or `{ \"items\": [...] }`.

Schema + example files are available in:

- `schemas/external-source.schema.json`
- `schemas/external-source.example.json`

List/inspect/validate sources:

```bash
lc sources list --fields path,name,enabled
lc sources show jira --raw
lc sources validate --only jira --strict
```
