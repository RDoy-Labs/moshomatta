# OpenCode on GitHub Issues

Put `.github/workflows/opencode.yml` on the repository's default branch.
Enable Issues and GitHub Actions. In **Settings → Actions → General → Workflow
permissions**, enable **Allow GitHub Actions to create and approve pull requests**.
The workflow only creates PRs. Organization policies may restrict this setting.

Anyone with write access can post a new comment on an issue:

- `/oc` implements the issue.
- `/oc Explain the likely cause without editing files.` requests a reply.
- `/opencode Add a regression test and fix this bug.` gives specific instructions.

The bot reacts to the command comment: 👀 accepted, 🚀 dispatched,
🎉 PR opened, 👍 answered without edits, or 😕 run failed.
Reactions accumulate and are best effort.

The command must start the comment. The agent sees the issue title, body,
and triggering comment. Each run starts from the default branch. Edits produce
a new PR linked from the issue. With no edits, the answer goes on the issue.
Check the Actions log for failures. PRs opened with `GITHUB_TOKEN` may need
manual approval or a separate trigger for CI.

Review the issue before invoking the agent. It can run commands automatically
and send repository content to OpenCode and DeepSeek. Keep secrets out of
issues and tracked files. A separate runner publishes the patch; review the
diff before merging. Workflow edits are blocked.

The workflow uses OpenCode v2.7.0 and `opencode/deepseek-v4.1-flash-free`.
No model key or GitHub App is required. Free availability is temporary and
rate-limited. There is no paid fallback. GitHub Actions usage limits still apply.
