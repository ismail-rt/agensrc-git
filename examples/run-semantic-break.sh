#!/usr/bin/env bash
# Build a throwaway repo that demonstrates: text merge clean, merge-check hard-fails.
# Prints merge-check JSON suitable for README paste.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${AGENSRC_BIN:-$ROOT/target/debug/agensrc}"
WORKDIR="$(mktemp -d)"
trap 'rm -rf "$WORKDIR"' EXIT

if [[ ! -x "$BIN" ]]; then
  (cd "$ROOT" && cargo build -q -p agensrc)
  BIN="$ROOT/target/debug/agensrc"
fi

cd "$WORKDIR"
git init -q -b main
git config user.email "demo@agensrc.dev"
git config user.name "agensrc demo"
git config core.hooksPath /dev/null

mkdir -p src
cp "$ROOT/examples/sample-repo/src/pay.rs" src/pay.rs
cp "$ROOT/examples/sample-repo/src/caller.rs" src/caller.rs
git add src && git commit -qm "base: charge plus caller"

"$BIN" map >/dev/null
"$BIN" --json ask callers charge >/dev/null

cat > src/pay.rs <<'EOF'
pub fn charge(amount: i64, currency: &str) -> i64 {
    let _ = currency;
    amount
}
EOF

echo "# Workdir: $WORKDIR"
echo "# Commands that produced this result:"
echo "#   agensrc map"
echo "#   # edit src/pay.rs: add currency param; leave src/caller.rs unchanged"
echo "#   agensrc merge-check --json"
"$BIN" --json merge-check
