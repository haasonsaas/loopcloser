# LoopCloser

Local loop-closing assistant that runs on your homelab. One CLI (`lc`) + one minimal TUI.

## What it does (day-to-day useful)

1) Inbox distiller (your daily driver)

Input: a chunk of text (from clipboard, iMessage copy, Slack copy, meeting notes, whatever).

Output: either

- a cleaned task update (rename/split/add checklist/attach link/tag), or
- a proposal of 1-3 new tasks only when you ask it to create tasks (your screenshot policy).

This is the core: transform "vague blob" into "next action + done definition."

2) Loop radar (the thing you didn't know you needed)

It watches a small set of loop sources and generates a single daily "close these" list:

- PRs awaiting your review / reviews requested
- Issues assigned to you
- Things tasks tagged "waiting" that haven't moved in N days
- Calendar meetings with no captured follow-ups (optional)

It doesn't spam you; it produces one brief at a time you choose.

3) Batch operations with guardrails

It can do safe, reversible edits without asking:

- add tags
- add notes
- add checklists
- attach URLs
- normalize titles
- move projects/areas
- pin/unpin

It must ask before:

- creating tasks
- changing due dates/deadlines
- marking complete
- messaging anyone

This is exactly the "don't create test tasks unless I ask" stance, but generalized.

4) A tiny "policy brain" you can actually maintain

A simple rules file:

- "Never create tasks unless explicitly asked"
- "Never touch deadlines unless asked"
- "Tag waiting if title contains 'waiting on'"
- "If a task has a URL to GitHub PR, mirror status in notes"
- "If task is older than 14 days and not pinned, propose defer/someday"

No LLM needed for most of this. Use LLM only for parsing messy text into structured intent.

## Install

```bash
cargo build --release
```

Binary: `target/release/lc`

## Agent-first design (JSON friendly)

LoopCloser is built for agents and automations:

- JSON output by default for every command
- structured error objects (machine-readable `errorCode`, `field`, `expected`)
- text output only when you explicitly pass `--text`

## Dependencies

- `gh` CLI for GitHub loop sources (PRs, review requests, assigned issues)
- `things-agent-cli` for local task storage and updates

Set `LC_THINGS_CLI=/path/to/things-agent-cli` if it is not in PATH.

## Policy file

LoopCloser creates a default policy file on first run:

- macOS: `~/Library/Application Support/loopcloser/policy.rules`
- Linux: `~/.config/loopcloser/policy.rules`

View it:

```bash
lc policy --show
```

## Core commands

Capture text and propose edits (no writes without `--apply`):

```bash
lc capture "<text>"
```

Apply a proposal (batch edits through `things-agent-cli`):

```bash
lc apply <proposal-id>
```

Daily loop radar (GitHub + Things):

```bash
lc loops
```

Morning brief (Things brief + loops + one nudge):

```bash
lc brief
```

Weekly cleanup (stale, blocked, waiting-too-long, duplicate-ish):

```bash
lc review
```

Minimal TUI:

```bash
lc tui
```

## Concrete CLI you'd actually type

```bash
lc capture "Slack thread: waiting on billing to confirm SSO" --text
lc capture "Notes: talk to Alex about API rate limits" --apply
lc capture "Client asks about SOC2\n- reply with latest report\n- confirm timeframe" --create
lc loops --text
lc brief --text
lc review --text
```

## JSON-first output

Default output is JSON for agent friendliness. Text output is opt-in:

```bash
lc loops --text
lc brief --text
```

Example shape:

```json
{
  "proposalId": "...",
  "edits": [{"id": "...", "ops": ["rename", "addChecklist"]}],
  "proposedTasks": [{"title": "...", "notes": "..."}]
}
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

This is a tool you'll use in a terminal 5-20 times a day without resentment.
