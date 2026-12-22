#!/usr/bin/env bash
# Demo 6: a feature lands on iOS; Android is missing. The manifest has to say so honestly.
source "$(dirname "$0")/lib.sh"
REPO="$(new_repo parity-gap)"
cd "$REPO"

step "iOS gains a refunds feature; the manifest says Android has not started"
add_refunds_to_ios
declare_refunds not_started
run agj parity status --feature refunds
expect_rc 0
expect_json "d['features'][0]['parity']" partial
note "gaps: $(jget "d['features'][0]['gaps']")"

step "Changed on one platform only? 'parity diff' says so"
git add -A && git commit -qm "manifest: refunds (android not started)"
echo "// ios-only tweak" >> ios/Sources/Payments/Refunds.swift
git add -A && git commit -qm "ios: tweak refunds"
run agj parity diff --base HEAD~1
expect_json "[x['untouched'] for x in d['drift'] if x['feature'] == 'refunds'][0]" "['android']"
expect_json "[x['touched'] for x in d['drift'] if x['feature'] == 'refunds'][0]" "['ios']"

step "Claiming Android 'implemented' without code is an error, not a pass"
git checkout -q HEAD~2 -- .agensrc/features.yaml
declare_refunds implemented
run agj parity check
expect_rc 1
note "$(jget "[i['message'] for i in d['issues']][:2]" 2>/dev/null || true)"
run agj parity status --feature refunds
expect_json "d['features'][0]['parity']" unverified

echo
echo "OK: missing Android implementation reported (manifest claims are checked against files; tests are not run)"
