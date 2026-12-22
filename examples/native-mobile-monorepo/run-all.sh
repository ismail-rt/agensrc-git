#!/usr/bin/env bash
# Run every demo. Exit 0 only if all demos that could run passed; demos that could not run
# (exit 77, e.g. no Xcode) are listed as NOT VERIFIED and are never counted as passes.
set -uo pipefail
cd "$(dirname "$0")/demos"
passed=() failed=() skipped=()
for d in [0-9]*.sh; do
  echo "################ $d"
  ./"$d"; rc=$?
  case $rc in 0) passed+=("$d");; 77) skipped+=("$d");; *) failed+=("$d");; esac
done
echo
echo "passed:       ${passed[*]:-none}"
echo "NOT VERIFIED: ${skipped[*]:-none}"
echo "failed:       ${failed[*]:-none}"
[[ ${#failed[@]} -eq 0 ]]
