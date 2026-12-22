#!/usr/bin/env bash
# Demo 4: a change to a schema both apps depend on is classified before it lands.
source "$(dirname "$0")/lib.sh"
REPO="$(new_repo schema)"
cd "$REPO"
S=schemas/payment.schema.json

step "The shared fixtures validate against the schema"
run agj schema validate "$S" --instance fixtures/payment-request.json
expect_rc 0

step "Optional property added to a closed object: old payloads still validate (backward) ..."
edit "$S" '"note": { "type": "string" }' '"note": { "type": "string" }, "memo": { "type": "string" }'
run agj schema compatibility --path "$S" --direction backward
expect_rc 0
expect_json "d['outcome']" compatible
note "... but an old reader would reject new payloads that carry it (additionalProperties=false):"
run agj schema compatibility --path "$S" --direction full
expect_rc 1
expect_json "d['changes'][0]['kind']" property_added_to_closed_object
git checkout -q .

step "New required property: breaking (old payloads no longer validate)"
edit "$S" '"required": ["amountCents", "currency"]' '"required": ["amountCents", "currency", "merchantId"]'
edit "$S" '"note": { "type": "string" }' '"note": { "type": "string" }, "merchantId": { "type": "string" }'
run agj schema compatibility --path "$S"
expect_rc 1
expect_json "d['outcome']" breaking
note "changes: $(jget "[c['kind'] for c in d['changes']]")"

step "The old fixture no longer validates against the new schema"
run agj schema validate "$S" --instance fixtures/payment-request.json
expect_rc 1

step "Who reads this schema? (textual impact, not a type-level proof)"
run agj schema impact --path "$S"
expect_contains "payment.schema.json"

step "With schema_compat=block, merge-check reports the break as not ok"
python3 - <<'PY'
p = ".agensrc/policy.toml"
s = open(p).read().replace('profile = "advisory"', 'profile = "pull_request"')
open(p, "w").write(s)
PY
run agj merge-check
expect_json "d['ok']" False
expect_json "d['schema_reports'][0]['outcome']" breaking
expect_json "d['schema_reports'][0]['path']" "$S"

echo
echo "OK: shared schema break detected"
