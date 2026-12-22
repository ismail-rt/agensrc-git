#!/usr/bin/env bash
# Demo 3: two agents in two linked git worktrees contend for the same file.
source "$(dirname "$0")/lib.sh"
REPO="$(new_repo coord)"
WT="$WORK/coord-feature"
git -C "$REPO" worktree add -q -b feature/refunds "$WT"
(cd "$WT" && ag init >/dev/null)
F=ios/Sources/Payments/Payments.swift

step "Agent A (main worktree) takes an exclusive lease on $F"
cd "$REPO"
run agj claim --agent agent-a --intent intent-a --path "$F"
expect_rc 0
expect_json "d['status']" acquired

step "Agent B (linked worktree on branch feature/refunds) asks for the same file"
cd "$WT"
run agj claim --agent agent-b --intent intent-b --path "$F"
expect_rc 1
expect_json "d['error']" lease_conflict
expect_json "d['conflict']['other_agent_id']" agent-a
expect_json "d['conflict']['other_branch']" main
note "B is told who holds it, on which branch, in which worktree: $(jget "d['conflict']['other_worktree_path']")"

step "Agent B takes a disjoint file instead"
run agj claim --agent agent-b --intent intent-b --path android/payments/src/main/kotlin/com/example/payments/Payments.kt
expect_rc 0

step "Both worktrees see the same two leases (shared store in the git common dir)"
for d in "$REPO" "$WT"; do
  (cd "$d" && run agj leases list && expect_json "len(d)" 2)
done

step "Uncoordinated edits to the same file are caught too"
echo "// edit in main"    >> "$REPO/$F"
echo "// edit in feature" >> "$WT/$F"
cd "$REPO"
run agj worktree conflicts
expect_rc 0
expect_json "sorted(set(c['kind'] for c in d))" "['dirty_overlap', 'lease_vs_dirty']"

echo
echo "OK: cross-worktree conflict detected (single machine only; the store is a SQLite file in the git common dir)"
