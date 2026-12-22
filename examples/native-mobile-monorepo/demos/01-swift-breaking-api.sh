#!/usr/bin/env bash
# Demo 1: a Swift signature change that git merges cleanly but breaks an unchanged caller.
source "$(dirname "$0")/lib.sh"
REPO="$(new_repo swift)"
cd "$REPO"

step "Baseline: merge-check on a clean tree"
run agj merge-check
expect_rc 0
expect_json "d['ok']" True

step "Add a required parameter to charge(amountCents:) in Swift; leave Checkout.swift untouched"
edit ios/Sources/Payments/Payments.swift \
  "public func charge(amountCents: Int) -> Receipt {" \
  "public func charge(amountCents: Int, currency: String) -> Receipt {"
run agj merge-check
note "textual merge is clean, semantic merge-check is not (it reports; exit stays 0)"
expect_rc 0
expect_json "d['textual_clean']" True
expect_json "d['ok']" False
expect_json "d['api_changes'][0]['kind']" signature_changed
expect_json "d['api_changes'][0]['severity']" breaking
expect_json "d['api_changes'][0]['confidence']" syntax
expect_contains "external callers"
expect_contains "swift analysis is syntax-level"

echo
echo "OK: Swift breaking API change detected (syntax-level; the compiler was not consulted)"
