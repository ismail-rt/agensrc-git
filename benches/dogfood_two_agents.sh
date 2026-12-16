#!/usr/bin/env bash
# Dogfood: lease collision, commute, bare-commit block, signature hard-break, dual land + verify
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${AGENSRC_BIN:-$ROOT/target/debug/agensrc}"
WORKDIR="$(mktemp -d)"
trap 'rm -rf "$WORKDIR"' EXIT

cd "$WORKDIR"
git init -q -b main
git config user.email "dogfood@agensrc.dev"
git config user.name "agensrc dogfood"
git config core.hooksPath /dev/null

mkdir -p src
cat > src/pay.rs <<'EOF'
pub fn charge(amount: i64) -> i64 {
    amount
}
EOF
cat > src/caller.rs <<'EOF'
pub fn checkout() -> i64 {
    charge(10)
}
EOF
git add .
git commit -qm "base: charge plus caller"

if [[ ! -x "$BIN" ]]; then
  (cd "$ROOT" && cargo build -q -p agensrc)
  BIN="$ROOT/target/debug/agensrc"
fi

"$BIN" init --enforce >/dev/null
cat > .agensrc/policy.toml <<'EOF'
require_agensrc_land = true
block_bare_git_commit = true
allow_force = false
allow_skip_evidence = true
lease_ttl_secs = 3600
EOF
"$BIN" hooks install >/dev/null
"$BIN" map >/dev/null

echo "== 0) soft map does not require prior init elsewhere =="
# callers must see checkout across files
CALLERS=$("$BIN" --json ask callers charge)
echo "$CALLERS" | grep -q checkout
echo "ok: ask callers sees checkout"

echo "== 1) lease collision =="
A=$("$BIN" --json begin --goal "agent-a edit" --agent agent-a)
AID=$(echo "$A" | python3 -c "import sys,json; print(json.load(sys.stdin)['intent_id'])")
"$BIN" claim --agent agent-a --intent "$AID" --path src/pay.rs >/dev/null
if "$BIN" claim --agent agent-b --intent other --path src/pay.rs 2>/dev/null; then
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
echo "// touch" >> src/pay.rs
git add src/pay.rs
if git commit -m "bare commit without trailers" 2>/dev/null; then
  echo "FAIL: bare commit should be blocked"
  exit 1
fi
git restore --staged src/pay.rs 2>/dev/null || git reset HEAD -- src/pay.rs
git checkout -- src/pay.rs 2>/dev/null || git restore src/pay.rs
echo "ok: bare commit blocked"

echo "== 4) signature change: textual clean + merge-check hard fail =="
# leave leases clear so failure is semantic, not lease overlap
for id in $("$BIN" --json lease list | python3 -c "import sys,json; d=json.load(sys.stdin); print('\n'.join(x['id'] for x in d))" 2>/dev/null || true); do
  "$BIN" lease release "$id" >/dev/null 2>&1 || true
done
cat > src/pay.rs <<'EOF'
pub fn charge(amount: i64, currency: &str) -> i64 {
    let _ = currency;
    amount
}
EOF
# caller.rs unchanged — external callers still in graph
MC=$("$BIN" --json merge-check)
echo "$MC" | python3 -c "
import sys, json
d = json.load(sys.stdin)
assert d.get('textual_clean') is True, d
assert d.get('ok') is False, d
risks = ' '.join(d.get('semantic_risks') or [])
assert 'external callers' in risks, d
print('ok: textual_clean + ok:false with external callers')
"
# discard dirty signature edit before dual land
git checkout -- src/pay.rs 2>/dev/null || git restore src/pay.rs

echo "== 5) dual land with leases + verify =="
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

echo "== 6) soft init leaves bare commit allowed =="
SOFT="$(mktemp -d)"
(
  cd "$SOFT"
  git init -q -b main
  git config user.email "dogfood@agensrc.dev"
  git config user.name "agensrc dogfood"
  git config core.hooksPath /dev/null
  echo "fn x() {}" > lib.rs
  git add . && git commit -qm init
  "$BIN" init >/dev/null
  echo "// y" >> lib.rs
  git add lib.rs
  if ! git commit -qm "bare ok under soft policy"; then
    echo "FAIL: soft init should allow bare git commit"
    exit 1
  fi
  echo "ok: soft init allows bare commit"
)
rm -rf "$SOFT"

echo "ALL DOGFOOD CHECKS PASSED"
