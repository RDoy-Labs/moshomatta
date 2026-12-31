#!/usr/bin/env bash

# Read only the triggering text. A later comment must never replay the issue command.
parse_command() {
  local text prefix
  case "$GITHUB_EVENT_NAME" in
    issues) text=$(jq -r '.issue.body // ""' "$GITHUB_EVENT_PATH") || return 1 ;;
    issue_comment) text=$(jq -r '.comment.body // ""' "$GITHUB_EVENT_PATH") || return 1 ;;
    *) return 1 ;;
  esac
  prefix='^/(oc|opencode)([,:;.!?]?[[:space:]]+|[,:;.!?]?$)'
  [[ "${text,,}" =~ $prefix ]] || return 1
  command=${text:${#BASH_REMATCH[0]}}
}
