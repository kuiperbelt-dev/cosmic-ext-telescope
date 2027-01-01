#!/usr/bin/env bash
# Lists what changed in pippin after the commit that docs/PIPPIN.md says was looked through. Needs gh.
set -euo pipefail
cd "$(dirname "$0")/.."
from=$(sed -n 's/^- Looked through to: \([0-9a-f]*\).*/\1/p' docs/PIPPIN.md)
gh api "repos/jonesy827/pippin/compare/$from...HEAD" --jq '
    "\(.ahead_by) commits after '"$from"'",
    (.commits[] | select(.parents | length == 1) | "\(.sha[0:7]) \(.commit.author.date[0:10]) \(.commit.message | split("\n")[0])"),
    "", "Files of ours they touch:",
    (.files[] | select(.filename | test("^src/(proto|rtp|session|audio|video|clipboard)")) | "  \(.filename) +\(.additions) -\(.deletions)")'
echo
echo "Open pull requests:"
gh pr list -R jonesy827/pippin --json number,title --jq '.[] | "  #\(.number) \(.title)"'
