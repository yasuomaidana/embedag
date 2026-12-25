#!/usr/bin/env bash
# Fails when a tracked file (or a commit message in the range) names a private repository.
# The denylist is never committed: it comes from the PRIVATE_REFS env var (a CI secret)
# or the git-ignored .private-refs file (this checkout's, else the main checkout's when run
# from a linked worktree), one extended-regex alternative per line.
# A bad pattern or commit range is an error, never a pass.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
main=$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")
pat="${PRIVATE_REFS:-}"
for f in .private-refs "$main/.private-refs"; do
  if [ -z "$pat" ] && [ -f "$f" ]; then pat=$(cat "$f"); fi
done
# Drop comments and blank lines: an empty alternative is an invalid or match-all regex.
pat=$(printf '%s\n' "$pat" | sed -E '/^[[:space:]]*(#|$)/d' | paste -sd'|' -)
if [ -z "$pat" ]; then echo "check-private-refs: no denylist (set PRIVATE_REFS or create .private-refs); skipped"; exit 0; fi
fail=0
# grep exits 0 on a match, 1 on none, and more on an error.
rc=0; files=$(git grep -lIiE -e "$pat" -- . ':!.private-refs' 2>/dev/null) || rc=$?
if [ "$rc" -gt 1 ]; then echo "check-private-refs: git grep failed; is the denylist a valid regex?"; exit 2; fi
if [ "$rc" -eq 0 ]; then
  echo "check-private-refs: private repository reference in tracked files:"; printf '%s\n' "$files" | sed 's/^/  /'; fail=1
fi
if [ -n "${1:-}" ]; then
  # Read the log first: with pipefail, `git log | grep -q` hides an early match (SIGPIPE) and a bad range.
  msgs=$(git log --format=%B "$1")
  rc=0; grep -qiE -e "$pat" <<<"$msgs" 2>/dev/null || rc=$?
  if [ "$rc" -gt 1 ]; then echo "check-private-refs: grep failed; is the denylist a valid regex?"; exit 2; fi
  if [ "$rc" -eq 0 ]; then echo "check-private-refs: private repository reference in a commit message ($1)"; fail=1; fi
fi
[ "$fail" -eq 0 ] && echo "check-private-refs: OK"; exit "$fail"
