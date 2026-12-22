# Shared helpers for the demos. Source this file; do not run it.
#
# Every demo builds a throwaway git repository from the example, runs real agensrc commands in
# it, and asserts the outcome. A demo exits 0 when the demonstrated behaviour was observed,
# 1 when it was not, and 77 when it could not run (for example no Xcode). 77 means NOT VERIFIED.

set -euo pipefail

DEMO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
EXAMPLE_DIR="$(dirname "$DEMO_DIR")"
ROOT="$(cd "$EXAMPLE_DIR/../.." && pwd)"
BIN="${AGENSRC_BIN:-$ROOT/target/debug/agensrc}"
if [[ ! -x "$BIN" ]]; then
  (cd "$ROOT" && cargo build -q -p agensrc)
  BIN="$ROOT/target/debug/agensrc"
fi

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
# Never touch a real Codex home, whatever the caller's environment says.
export CODEX_HOME="$WORK/fake-codex-home"
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
export GIT_AUTHOR_NAME=demo GIT_AUTHOR_EMAIL=demo@example.com
export GIT_COMMITTER_NAME=demo GIT_COMMITTER_EMAIL=demo@example.com

RC=0
OUT=""

step() { printf '\n== %s\n' "$*"; }
note() { printf '   %s\n' "$*"; }
fail() { printf 'DEMO FAILED: %s\n' "$*" >&2; exit 1; }
not_verified() { printf 'NOT VERIFIED: %s\n' "$*" >&2; exit 77; }

ag() { "$BIN" "$@"; }
agj() { "$BIN" --json "$@"; }

# run CMD...  -> RC and OUT (stdout); stderr is passed through.
run() {
  set +e
  OUT="$("$@")"
  RC=$?
  set -e
}

expect_rc() {
  local want="$1"
  [[ "$RC" == "$want" ]] || fail "expected exit $want, got $RC. Output:
$OUT"
  note "exit $RC (as expected)"
}

expect_contains() {
  grep -qF -- "$1" <<<"$OUT" || fail "output does not contain: $1
$OUT"
  note "output contains: $1"
}

# jget 'python expression over d' -> prints the value; reads OUT.
jget() { python3 -c 'import sys, json; d = json.load(sys.stdin); print('"$1"')' <<<"$OUT"; }

expect_json() {
  local expr="$1" want="$2" got
  got="$(jget "$expr")"
  [[ "$got" == "$want" ]] || fail "$expr: expected '$want', got '$got'"
  note "$expr == $want"
}

# new_repo NAME -> a committed git repo with the example (minus demos/), agensrc initialised and mapped.
new_repo() {
  local dir="$WORK/$1"
  mkdir -p "$dir"
  (cd "$EXAMPLE_DIR" && tar --exclude=./demos --exclude=./.build --exclude=./AGENTS.md -cf - .) | tar -xf - -C "$dir"
  git -C "$dir" init -q -b main
  git -C "$dir" add -A
  git -C "$dir" commit -qm "base"
  (cd "$dir" && "$BIN" init >/dev/null && "$BIN" map >/dev/null)
  printf '%s' "$dir"
}

# edit FILE PYTHON_STR_OLD PYTHON_STR_NEW: exact-string replacement that fails loudly when absent.
edit() {
  python3 - "$1" "$2" "$3" <<'PY'
import sys
path, old, new = sys.argv[1:4]
text = open(path).read()
if old not in text:
    sys.exit(f"edit: {old!r} not found in {path}")
open(path, "w").write(text.replace(old, new, 1))
PY
}

# add_refunds_to_ios: a new feature implemented on iOS only (source + test), committed.
add_refunds_to_ios() {
  cat > ios/Sources/Payments/Refunds.swift <<'SWIFT'
public func refund(_ receipt: Receipt) -> Receipt {
    Receipt(id: "refund-\(receipt.id)", amountCents: -receipt.amountCents, currency: receipt.currency)
}
SWIFT
  cat > ios/Tests/PaymentsTests/RefundsTests.swift <<'SWIFT'
import XCTest
@testable import Payments

final class RefundsTests: XCTestCase {
    func testRefundNegatesTheAmount() {
        XCTAssertEqual(refund(charge(amountCents: 100)).amountCents, -100)
    }
}
SWIFT
  git add -A
  git commit -qm "ios: refunds"
  "$BIN" map >/dev/null
}

# declare_refunds ANDROID_STATUS: append the refunds feature to the manifest.
declare_refunds() {
  cat >> .agensrc/features.yaml <<YAML

  - id: refunds
    name: Refund a payment
    owner: payments-team
    status: active
    platforms:
      ios:
        status: implemented
        paths: ["ios/Sources/Payments/Refunds.swift"]
        tests: ["ios/Tests/PaymentsTests/RefundsTests.swift"]
        symbols: [refund]
      android:
        status: $1
        paths: ["android/payments/src/main/**/Refunds.kt"]
        tests: ["android/payments/src/test/**/RefundsTest.kt"]
        symbols: [refund]
YAML
}

# add_refunds_to_android: the Kotlin implementation and test (call `ag map` after).
add_refunds_to_android() {
  cat > android/payments/src/main/kotlin/com/example/payments/Refunds.kt <<'KT'
package com.example.payments

fun refund(receipt: Receipt): Receipt =
    Receipt("refund-${receipt.id}", -receipt.amountCents, receipt.currency)
KT
  cat > android/payments/src/test/kotlin/com/example/payments/RefundsTest.kt <<'KT'
package com.example.payments

import kotlin.test.Test
import kotlin.test.assertEquals

class RefundsTest {
    @Test
    fun refundNegatesTheAmount() {
        assertEquals(-100, refund(charge(100)).amountCents)
    }
}
KT
}
