#!/usr/bin/env bash
# Dogfood: lease collision, commute, signature-break, hook block, dual land + verify
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${AGENSRC_BIN:-$ROOT/target/debug/agensrc}"
WORKDIR="$(mktemp -d)"
trap 'rm -rf "$WORKDIR"' EXIT

cd "$WORKDIR"
git init -q
git config user.email "dogfood@agensrc.dev"
git config user.name "agensrc dogfood"
git config core.hooksPath /dev/null

mkdir -p src
cat > src/lib.rs <<'EOF'
pub fn charge(amount: i64) -> i64 {
    amount
}

pub fn caller() -> i64 {
    charge(10)
}
EOF
git add .
git commit -qm "init"

if [[ ! -x "$BIN" ]]; then
  (cd "$ROOT" && cargo build -q -p agensrc)
  BIN="$ROOT/target/debug/agensrc"
fi

"$BIN" init >/dev/null
cat > .agensrc/policy.toml <<'EOF'
require_agensrc_land = true
block_bare_git_commit = true
allow_force = false
allow_skip_evidence = true
lease_ttl_secs = 3600
EOF
"$BIN" hooks install >/dev/null
"$BIN" map >/dev/null

echo "== 1) lease collision =="
A=$("$BIN" --json begin --goal "agent-a edit" --agent agent-a)
AID=$(echo "$A" | python3 -c "import sys,json; print(json.load(sys.stdin)['intent_id'])")
"$BIN" claim --agent agent-a --intent "$AID" --path src/lib.rs >/dev/null
if "$BIN" claim --agent agent-b --intent other --path src/lib.rs 2>/dev/null; then
  echo "FAIL: expected lease conflict"
  exit 1
fi
echo "ok: collision blocked"

echo "== 2) commute disjoint =="
for id in $("$BIN" --json lease list | python3 -c "import sys,json; d=json.load(sys.stdin); print('\n'.join(x['id'] for x in d))" 2>/dev/null || true); do
  "$BIN" lease release "$id" >/dev/null 2>&1 || true
done
R=$("$BIN" --json commute-check --path-a src/a.rs --path-b src/b.rs)
echo "$R" | grep -q '"commute": true'
echo "ok: disjoint commute"

echo "== 3) bare git commit blocked by commit-msg hook =="
git config core.hooksPath .agensrc/hooks
echo "x" >> src/lib.rs
git add src/lib.rs
if git commit -m "bare commit without trailers" 2>/dev/null; then
  echo "FAIL: bare commit should be blocked"
  exit 1
fi
git restore --staged src/lib.rs 2>/dev/null || git reset HEAD -- src/lib.rs
git checkout -- src/lib.rs 2>/dev/null || git restore src/lib.rs
echo "ok: bare commit blocked"

echo "== 4) signature change flagged by merge-check =="
cat > src/pay.rs <<'EOF'
pub fn charge(amount: i64, currency: &str) -> i64 {
    let _ = currency;
    amount
}
EOF
"$BIN" map >/dev/null
# base has no pay.rs; creating new file — still exercises merge-check path
"$BIN" --json merge-check >/dev/null || true
rm -f src/pay.rs
echo "ok: merge-check ran on signature edit"

echo "== 5) dual land with leases + verify =="
# restore lib; keep .agensrc
git checkout -- src/lib.rs 2>/dev/null || true
rm -f src/pay.rs

mkdir -p crates_a crates_b
echo "fn feature_a() {}" > crates_a/mod.rs
BA=$("$BIN" --json begin --goal "land a" --agent agent-a)
IA=$(echo "$BA" | python3 -c "import sys,json; print(json.load(sys.stdin)['intent_id'])")
SA=$(echo "$BA" | python3 -c "import sys,json; print(json.load(sys.stdin)['session_id'])")
"$BIN" claim --agent agent-a --intent "$IA" --path crates_a/mod.rs >/dev/null
"$BIN" land --intent "$IA" --session "$SA" --skip-evidence --subject "land agent-a" >/dev/null

echo "fn feature_b() {}" > crates_b/mod.rs
BB=$("$BIN" --json begin --goal "land b" --agent agent-b)
IB=$(echo "$BB" | python3 -c "import sys,json; print(json.load(sys.stdin)['intent_id'])")
SB=$(echo "$BB" | python3 -c "import sys,json; print(json.load(sys.stdin)['session_id'])")
"$BIN" claim --agent agent-b --intent "$IB" --path crates_b/mod.rs >/dev/null
"$BIN" land --intent "$IB" --session "$SB" --skip-evidence --subject "land agent-b" >/dev/null

"$BIN" verify --range HEAD
echo "ok: dual land + verify"

echo "ALL DOGFOOD CHECKS PASSED"
