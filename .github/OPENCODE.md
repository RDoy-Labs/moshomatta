# OpenCode on GitHub Issues

Put `.github/workflows/opencode.yml` on the repository's default branch.
Enable Issues and GitHub Actions. In **Settings → Actions → General → Workflow
permissions**, enable **Allow GitHub Actions to create and approve pull requests**.
The workflow only creates PRs. Organization policies may restrict this setting.

## Enable session history

In **Settings → Secrets and variables → Actions → New repository secret**,
set `OPENCODE_SESSION_KEY` to the output of `openssl rand -base64 32`.
Generate it locally and keep it private. With an authenticated GitHub CLI,
you can set it directly from this repository without printing it:

```sh
openssl rand -base64 32 | gh secret set OPENCODE_SESSION_KEY
```

Without the key, commands still work with a fresh conversation each time
if there is no saved history. `/oc status` reports whether persistence is
disabled. Restoring history requires the original key. Changing or removing
the key affects every issue. Reset an issue to discard unreadable history.

## Commands

Anyone with write access can start a new issue description or a new issue
comment with `/oc` or `/opencode`. For example, open an issue with this body:

```text
/oc
Add a regression test for empty input and fix the crash.
```

You can also write `/oc, fix the crash` or `/opencode: explain the error`.
The command must come first. Editing an existing issue or comment does not
trigger a run. Continue the same session by posting new command comments:

- `/oc` implements the issue.
- `/oc Explain the likely cause without editing files.` requests a reply.
- `/opencode Add a regression test and fix this bug.` gives specific instructions.
- `/oc fresh Review the current code.` starts a new conversation on the
  same code. Its first successful run becomes the session for follow-ups.
- `/oc reset` deletes this issue's session artifacts. It leaves code, PRs,
  GitHub comments, and the separate one-day result artifacts intact.
- `/oc status` reports the most recent saved session, branch and open PR.
  Status and reset do not invoke DeepSeek.

The bot reacts to the issue or comment that triggered the run: 👀 accepted, 🚀 dispatched,
🎉 PR opened or updated, 👍 answered without edits, or 😕 run failed.
Reactions accumulate and are best effort.

The agent sees the issue title, body, triggering comment (if any)
and restored OpenCode conversation. Other comments and
runs before persistence was enabled are not imported. Commands on the same
issue queue while another run is active.

The first edit creates `opencode/issue-<number>` from the default branch.
Later edits update that branch and its open PR. With no edits, the answer
goes on the issue. The branch is reused until deleted, including after a PR
is closed. Delete it after merging to start from the latest default branch.
Legacy branches with a run ID in their name are not automatically adopted.
Check the Actions log for failures. PRs opened with `GITHUB_TOKEN` may need
manual approval or a separate trigger for CI.

## Storage and security

Each successful turn saves an AES-256-GCM encrypted OpenCode export for
30 days (subject to GitHub retention limits). The next command imports the
latest successful snapshot for this issue. Expiry starts a new conversation;
authentication errors stop the run. `fresh` skips import; older snapshots
remain until reset or expiry. OpenCode automatically summarizes long sessions.
The model runs in a disposable Node 24 Debian container. Its home directory,
installed dependencies and background processes do not persist.

Review the issue before invoking the agent. It can run commands automatically
and send repository content to OpenCode and DeepSeek. Keep secrets out of
issues and tracked files. Only the session snapshot is encrypted. Comments,
PRs and the one-day reply/patch artifact can include generated content.
The container receives neither the encryption key nor GitHub credentials.
A separate runner publishes the patch; review the
diff before merging. Workflow edits are blocked.

The workflow uses OpenCode v2.7.0 and `opencode/deepseek-v4.1-flash-free`.
No model key or GitHub App is required. Free availability is temporary and
rate-limited. There is no paid fallback. GitHub Actions usage limits still apply.
