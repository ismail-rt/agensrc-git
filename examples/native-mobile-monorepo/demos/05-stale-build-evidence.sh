#!/usr/bin/env bash
# Demo 5: build evidence is bound to the tree it ran against. Edit a file and it goes stale.
# Needs a real Xcode: without one this demo exits 77 (NOT VERIFIED) instead of pretending.
source "$(dirname "$0")/lib.sh"
command -v xcodebuild >/dev/null 2>&1 && xcodebuild -version >/dev/null 2>&1 \
  || not_verified "xcodebuild is not available; stale-evidence demo for Xcode did not run"

REPO="$(new_repo evidence)"
cd "$REPO"

step "Open an intent to attach evidence to"
run agj begin --goal "tweak charge" --agent demo
expect_rc 0
INTENT="$(jget "d['intent_id']")"

step "Real xcodebuild test run (macOS destination from .agensrc/evidence.toml, code signing off)"
run agj evidence xcode test --intent "$INTENT"
expect_rc 0
expect_json "d['status']" tests_passed
expect_json "d['details']['tests']['passed']" 2

step "Evidence is fresh right after the run"
run agj evidence list --intent "$INTENT"
expect_json "d[0]['freshness']" fresh
expect_json "d[0]['verified']" True

step "Edit a source file: the same evidence is now stale and no longer counts as verified"
echo "// touched after the test run" >> ios/Sources/Payments/Payments.swift
run agj evidence list --intent "$INTENT"
expect_json "d[0]['freshness']" stale
expect_json "d[0]['verified']" False

step "The advisory impact rule agrees (it only warns under profile=advisory)"
run agj policy explain --intent "$INTENT"
expect_contains "ios-sources-need-xcode-tests"

echo
echo "OK: stale build evidence detected (real Xcode)"
