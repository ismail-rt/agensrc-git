#!/usr/bin/env bash
# Dogfood: two agents — one conflicts on same path, one commutes on disjoint paths.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${AGENSRC_BIN:-$ROOT/target/debug/agensrc}"
(cd "$ROOT" && cargo build -q -p agensrc)

WORK="$(mktemp -d)"
cleanup() { rm -rf "$WORK"; }
trap cleanup EXIT

cd "$WORK"
git init -q
git config user.email "agensrc@test"
git config user.name "agensrc"
mkdir -p src
echo 'fn alpha() {}' > src/a.rs
echo 'fn beta() {}' > src/b.rs
git add . && git commit -q -m "seed"

"$BIN" init >/dev/null
"$BIN" map >/dev/null

echo "== Agent A begins and claims src/a.rs =="
A_JSON=$("$BIN" --json begin --goal "change alpha" --agent agent-a)
A_INTENT=$(echo "$A_JSON" | python3 -c "import sys,json; print(json.load(sys.stdin)['intent_id'])")
A_SESSION=$(echo "$A_JSON" | python3 -c "import sys,json; print(json.load(sys.stdin)['session_id'])")
"$BIN" --json claim --agent agent-a --intent "$A_INTENT" --path src/a.rs >/dev/null

echo "== Agent B tries same path (expect conflict) =="
B_JSON=$("$BIN" --json begin --goal "also change alpha" --agent agent-b)
B_INTENT=$(echo "$B_JSON" | python3 -c "import sys,json; print(json.load(sys.stdin)['intent_id'])")
if "$BIN" --json claim --agent agent-b --intent "$B_INTENT" --path src/a.rs 2>/tmp/agensrc-conflict.txt; then
  echo "FAIL: expected lease conflict" >&2
  exit 1
fi
echo "OK conflict: $(head -1 /tmp/agensrc-conflict.txt)"

echo "== Commute check disjoint paths =="
"$BIN" --json commute-check --path-a src/a.rs --path-b src/b.rs | grep -q '"commute": true'
echo "OK commute"

echo "== Agent B claims src/b.rs and lands =="
"$BIN" --json claim --agent agent-b --intent "$B_INTENT" --path src/b.rs >/dev/null
B_SESSION=$(echo "$B_JSON" | python3 -c "import sys,json; print(json.load(sys.stdin)['session_id'])")
echo 'fn beta() { /* b */ }' > src/b.rs
"$BIN" session event "$B_SESSION" --kind edit --detail "edit beta" --path src/b.rs >/dev/null
"$BIN" --json land --intent "$B_INTENT" --session "$B_SESSION" --skip-evidence >/dev/null
echo "OK agent-b land"

echo "== Agent A lands src/a.rs =="
echo 'fn alpha() { /* a */ }' > src/a.rs
"$BIN" session event "$A_SESSION" --kind edit --detail "edit alpha" --path src/a.rs >/dev/null
"$BIN" --json land --intent "$A_INTENT" --session "$A_SESSION" --skip-evidence >/dev/null
echo "OK agent-a land"

echo "== History status =="
"$BIN" history status

echo
echo "PASS: two-agent dogfood (conflict + commute + dual land)"
git log --oneline
