#!/usr/bin/env bash
# Offline tests. Requires Bash, Node, jq and OpenSSL.
set -euo pipefail
cd "$(dirname "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

export ISSUE=7 GITHUB_REPOSITORY_ID=101
OPENCODE_SESSION_KEY=$(openssl rand -base64 32)
export OPENCODE_SESSION_KEY
echo '{"info":{"id":"ses_example"}}' > "$tmp/input"
node session.mjs encrypt "$tmp/input" "$tmp/enc"
node session.mjs decrypt "$tmp/enc" "$tmp/output"
cmp "$tmp/input" "$tmp/output"
if ISSUE=8 node session.mjs decrypt "$tmp/enc" "$tmp/other" 2>/dev/null; then
  echo 'Wrong issue accepted' >&2
  exit 1
fi
echo 'modified' >> "$tmp/enc"
if node session.mjs decrypt "$tmp/enc" "$tmp/tampered" 2>/dev/null; then
  echo 'Modified artifact accepted' >&2
  exit 1
fi

export GITHUB_REPOSITORY=owner/example GITHUB_REPOSITORY_OWNER=owner
export GITHUB_SERVER_URL=https://github.com GITHUB_REF_NAME=main GITHUB_RUN_ID=103
export BRANCH=opencode/issue-7 SESSION=opencode-session-7 HAS_KEY=true
export GITHUB_OUTPUT="$tmp/outputs"
gh() {
  case "$1 $2" in
    'issue comment') echo "$5" ;;
    'api --paginate') echo '{"artifacts":[
      {"id":1,"name":"opencode-session-7","expired":false,"workflow_run":{"id":101},"created_at":"yesterday"},
      {"id":2,"name":"opencode-session-7","expired":false,"workflow_run":{"id":102},"created_at":"today"},
      {"id":3,"name":"opencode-session-70","expired":false,"workflow_run":{"id":109},"created_at":"today"}
    ]}' ;;
    'api --silent') echo "${5##*/}" ;;
    'api repos/owner/example/actions/runs/101') echo success ;;
    'api repos/owner/example/actions/runs/102') echo failure ;;
    'api repos/owner/example/git/matching-refs/'*)
      echo '[{"ref":"refs/heads/opencode/issue-70","object":{"sha":"wrong"}},
             {"ref":"refs/heads/opencode/issue-7","object":{"sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}}]' ;;
    'api repos/owner/example/pulls?'*) echo 13 ;;
    *) echo "Unexpected GitHub call: $*" >&2; return 1 ;;
  esac
}
plan() (
  : > "$GITHUB_OUTPUT"
  COMMAND=$1
  source ./prepare.sh
)
plan '/oc continue'
grep -qx previous=101 "$GITHUB_OUTPUT"
grep -qx pr=13 "$GITHUB_OUTPUT"
grep -qx 'base=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa' "$GITHUB_OUTPUT"
plan '/opencode fresh review the code'
grep -qx previous= "$GITHUB_OUTPUT"
plan '/oc status' > "$tmp/status"
grep -q 'run 101' "$tmp/status"
grep -q 'Open PR: #13' "$tmp/status"
test ! -s "$GITHUB_OUTPUT"
plan '/oc reset' > "$tmp/reset"
grep -qx 1 "$tmp/reset"
grep -qx 2 "$tmp/reset"
test "$(wc -l < "$tmp/reset")" -eq 3
test ! -s "$GITHUB_OUTPUT"
echo 'Session tests passed'
