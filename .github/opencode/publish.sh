#!/usr/bin/env bash
set -euo pipefail

result="$RUNNER_TEMP/result"
if [[ ! -s "$result/changes.patch" ]]; then
  gh issue comment "$ISSUE" --body-file "$result/reply.md"
  echo 'reaction=+1' >> "$GITHUB_OUTPUT"
  exit 0
fi

# Build a commit from the exact tree the agent saw. Never check out its code
# with write credentials, and let a non-fast-forward push fail safely.
git fetch --no-tags origin "$BASE"
git read-tree "$BASE"
git apply --cached "$result/changes.patch"
git diff --cached --quiet "$BASE" -- .github/workflows || { echo "Workflow changes blocked"; exit 1; }
git config user.name 'github-actions[bot]'
git config user.email '41898282+github-actions[bot]@users.noreply.github.com'
commit=$(git commit-tree "$(git write-tree)" -p "$BASE" -m "OpenCode: address issue #$ISSUE")
git push origin "$commit:refs/heads/$BRANCH"

if [[ -n "$PR" ]]; then
  gh pr comment "$PR" --body-file "$result/reply.md"
  gh issue comment "$ISSUE" --body "Updated #$PR in $commit."
else
  url=$(gh pr create --head "$BRANCH" --base "$GITHUB_REF_NAME" \
    --title "OpenCode: address issue #$ISSUE" --body-file "$result/reply.md")
  gh issue comment "$ISSUE" --body "Proposed changes: $url"
fi
echo 'reaction=hooray' >> "$GITHUB_OUTPUT"
