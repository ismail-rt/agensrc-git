#!/usr/bin/env bash
# Demo 8: a Codex-driven session is interrupted; the work is found and resumed.
source "$(dirname "$0")/lib.sh"
REPO="$(new_repo recover)"
cd "$REPO"
F=ios/Sources/Payments/Payments.swift

step "Add the managed Codex block (project files only; CODEX_HOME=$CODEX_HOME is never written)"
run agj init --codex
expect_rc 0
[[ -f AGENTS.md ]] || fail "AGENTS.md missing"
[[ ! -e "$CODEX_HOME" ]] || fail "global Codex home was touched"
run agj codex status
expect_json "d['agents_md']" current

step "A Codex session starts work, claims a file, edits it, then vanishes"
run agj begin --goal "add currency" --agent codex-1 --harness codex
expect_rc 0
INTENT="$(jget "d['intent_id']")"
SESSION="$(jget "d['session_id']")"
run agj claim --agent codex-1 --intent "$INTENT" --path "$F"
expect_rc 0
echo "// half-finished edit" >> "$F"
run agj session event "$SESSION" --kind edit --detail "started" --path "$F"
run agj session end "$SESSION"

step "Recovery finds the unfinished intent"
run agj session recover
expect_rc 0
expect_json "d['items'][0]['state']" resumable
expect_json "d['items'][0]['harness']" codex

step "Resume it in a new session (the half-finished edit is untouched)"
run agj session recover --resume "$INTENT" --agent codex-2
expect_rc 0
expect_json "d['new_session']" True
tail -1 "$F" | grep -q "half-finished edit" || fail "the edit was lost"

step "Abandon releases leases but never touches files"
run agj session recover --abandon "$INTENT"
expect_json "d['leases_released']" 1
tail -1 "$F" | grep -q "half-finished edit" || fail "abandon changed a file"

echo
echo "OK: session recovered. Not exercised against a live Codex CLI; see docs/codex-integration.md."
