#!/usr/bin/env bash
set -euo pipefail

# Read stdin but ignore for this mock.
cat >/dev/null || true

cat <<'JSON'
{
  "title": "Follow up with billing",
  "notes": "Ask about invoice #123",
  "tags": ["billing", "waiting"],
  "urls": ["https://example.com/invoices/123"],
  "project": "Finance",
  "area": "Ops",
  "checklist": ["Email AP", "Confirm payment date"],
  "tasks": ["Email AP", "Confirm payment date"]
}
JSON
