#!/usr/bin/env bash
set -euo pipefail

repo="repos/$GITHUB_REPOSITORY"
source "$(dirname "${BASH_SOURCE[0]}")/command.sh"
parse_command
command=${command,,}
artifacts=$(gh api --paginate "$repo/actions/artifacts?name=$SESSION&per_page=100" |
  jq -r --arg name "$SESSION" '.artifacts[] | select(.name == $name and .expired == false)
    | [.id, .workflow_run.id, .created_at] | @tsv')

if [[ "$command" =~ ^reset[[:space:]]*$ ]]; then
  while read -r id _; do
    [[ -z "$id" ]] || gh api --silent -X DELETE "$repo/actions/artifacts/$id"
  done <<< "$artifacts"
  gh issue comment "$ISSUE" --body "Session history cleared. The issue branch and any PR are unchanged."
  exit 0
fi

head=$(gh api "$repo/git/matching-refs/heads/$BRANCH" |
  jq -r --arg ref "refs/heads/$BRANCH" '.[] | select(.ref == $ref) | .object.sha')
pr=$(gh api "$repo/pulls?state=open&head=$GITHUB_REPOSITORY_OWNER:$BRANCH&base=$GITHUB_REF_NAME" \
  --jq '.[0].number // empty')

previous=''
history='No saved session'
if [[ ! "$command" =~ ^fresh([[:space:]]|$) ]]; then
  # An agent can upload before publication fails. Only resume successful runs.
  while read -r id run created; do
    [[ -n "$id" && "$run" != "$GITHUB_RUN_ID" ]] || continue
    result=$(gh api "$repo/actions/runs/$run" \
      --jq 'select((.event == "issues" or .event == "issue_comment") and .path == ".github/workflows/opencode.yml") | .conclusion')
    if [[ "$result" == success ]]; then
      previous=$run
      history="Saved $created ([run $run]($GITHUB_SERVER_URL/$GITHUB_REPOSITORY/actions/runs/$run))"
      break
    fi
  done < <(sort -k1,1nr <<< "$artifacts")
fi

if [[ "$command" =~ ^status[[:space:]]*$ ]]; then
  if [[ "$HAS_KEY" != true ]]; then
    history="$history. Persistence disabled: missing OPENCODE_SESSION_KEY."
  fi
  gh issue comment "$ISSUE" --body "Session: $history
Branch: \`$BRANCH\` (${head:-not created yet})
Open PR: ${pr:+#}${pr:-none}"
  exit 0
fi

if [[ "$HAS_KEY" != true ]]; then
  if [[ -n "$artifacts" ]]; then
    echo "::error::Restore OPENCODE_SESSION_KEY before continuing saved sessions."
    exit 1
  fi
  echo "::warning::Set OPENCODE_SESSION_KEY to enable session history."
fi

if [[ -z "$head" ]]; then
  head=$(gh api "$repo/git/ref/heads/$GITHUB_REF_NAME" --jq .object.sha)
fi
[[ "$head" =~ ^[0-9a-f]{40}$ ]]
{
  echo "base=$head"
  echo "pr=$pr"
  echo "previous=$previous"
  echo "save=$HAS_KEY"
} >> "$GITHUB_OUTPUT"
