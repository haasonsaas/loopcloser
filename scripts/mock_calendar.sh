#!/usr/bin/env bash
set -euo pipefail

cat <<'JSON'
[
  {
    "id": "evt_001",
    "title": "Weekly sync",
    "start": "2026-01-24T18:00:00-08:00",
    "end": "2026-01-24T18:30:00-08:00",
    "notes": "Reviewed roadmap",
    "url": "https://example.com/meet/weekly-sync",
    "attendees": ["alice@example.com", "bob@example.com"],
    "follow_up": false
  },
  {
    "id": "evt_002",
    "title": "Customer check-in",
    "start": "2026-01-23T09:00:00-08:00",
    "end": "2026-01-23T09:45:00-08:00",
    "notes": "Follow up: send deck",
    "url": "https://example.com/meet/checkin",
    "attendees": ["cathy@example.com"],
    "follow_up": false
  },
  {
    "id": "evt_003",
    "title": "1:1 with Alex",
    "start": "2026-01-24T11:00:00-08:00",
    "end": "2026-01-24T11:30:00-08:00",
    "notes": "",
    "url": null,
    "attendees": ["alex@example.com"],
    "follow_up": true
  }
]
JSON
