#!/usr/bin/env bash
# Demo 2: the same break in Kotlin.
source "$(dirname "$0")/lib.sh"
REPO="$(new_repo kotlin)"
cd "$REPO"

step "Add a required parameter to charge() in Kotlin; leave Checkout.kt untouched"
F=android/payments/src/main/kotlin/com/example/payments/Payments.kt
edit "$F" "fun charge(amountCents: Int): Receipt =" "fun charge(amountCents: Int, currency: String): Receipt ="
run agj merge-check
expect_rc 0
expect_json "d['textual_clean']" True
expect_json "d['ok']" False
expect_json "d['api_changes'][0]['kind']" signature_changed
expect_json "d['api_changes'][0]['severity']" breaking
expect_contains "external callers"
expect_contains "kotlin analysis is syntax-level"

step "A defaulted parameter is source-compatible, so it is not reported as breaking"
git checkout -q .
edit "$F" "fun charge(amountCents: Int): Receipt =" 'fun charge(amountCents: Int, currency: String = "USD"): Receipt ='
run agj merge-check
expect_rc 0
expect_json "d['ok']" True
expect_json "len([c for c in d.get('api_changes', []) if c['severity'] == 'breaking'])" 0
note "JVM binary compatibility of defaulted parameters is not analysed (no @JvmOverloads check)"

echo
echo "OK: Kotlin breaking API change detected (syntax-level; kotlinc was not consulted)"
