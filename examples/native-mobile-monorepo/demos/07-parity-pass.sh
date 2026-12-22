#!/usr/bin/env bash
# Demo 7: both platforms implement the feature and the manifest claims are backed by files and symbols.
source "$(dirname "$0")/lib.sh"
REPO="$(new_repo parity-pass)"
cd "$REPO"

step "The example as shipped: one feature, both platforms"
run agj parity check --strict
expect_rc 0
expect_json "d['features'][0]['parity']" full

step "Add refunds on iOS, then on Android, and declare both"
add_refunds_to_ios
add_refunds_to_android
declare_refunds implemented
ag --json map >/dev/null
run agj parity check --strict
expect_rc 0
expect_json "d['summary']['full']" 2
expect_json "d['summary']['errors'] + d['summary']['warnings']" 0

step "Markdown report (what CI posts as a pull request comment)"
run ag parity report --format markdown
expect_contains "Refund a payment"
echo "$OUT"

echo
echo "OK: parity full. 'full' means implemented claims match source files and declared test files."
echo "    That is not a test run. Execute the platform tests (agensrc evidence xcode|gradle test) for that."
