# Task start

## What it does
A task can start from a GitHub issue or an existing pull request. Its branch, its prompt and later its pull request connect to that item. Each worktree gets its own range of ports, so the servers of parallel tasks do not clash.

## Decisions
- The new-task form gets a `from` field that takes a number or a URL, and lists the open issues and pull requests when the user opens it — the user picks work without a browser.
- `twyx task new --issue <n>` and `--pr <n>` do the same — both clients and the CLI have the same features.
- The items come from `gh` — twyx already needs it for pull requests and stores no token.
- An issue fills the task name, the branch (`42-fix-login`) and the prompt with its title, text and link — the user can edit all of them before the task starts.
- The form shows the whole prompt before the start — an issue can come from a stranger, and its text steers an agent.
- The pull request of such a task gets `Closes #42` in its body — GitHub then closes the issue at the merge.
- `--pr` checks the pull request's branch out in a new worktree with `gh pr checkout` and starts to watch it — landing then shows its state at once, and `gh` handles forks.
- Each worktree has ten ports, kept for its life. `TWYX_PORT` holds the first — a project uses `TWYX_PORT`, `TWYX_PORT + 1` and so on in its own config.
- The panes, setup commands and checks of a worktree all get `TWYX_PORT` — a test must reach the server of its own worktree.
- The ranges lie between 21000 and 30999 — this is below the ports that macOS and Linux give out by themselves.
- twyx skips a range in which a port is in use when it assigns one — a clash at the start is the common case.
- `twyx ls` and the sidebar's worktree actions show the ports, and `docs/skill-setup.md` tells an agent to use them — a project needs one line of config to benefit.

## Out
- No Linear, Jira or GitLab; factoree takes Linear issues.
- No issue board, no edit of issues.
- No proxy and no host names for ports.
- No comparison view for several attempts at one task.

## How I know it works
- `twyx task new --issue 42 --agent claude` makes the branch `42-…`, and the agent gets the issue's text.
- Open the pull request of that task: its body has `Closes #42`.
- `twyx task new --pr 57 --agent shell`: the worktree has the pull request's branch, and the sidebar shows its CI state.
- `echo $TWYX_PORT` in two worktrees prints two numbers, and prints the same ones after `twyx daemon stop`.
- Start the same dev server on `$TWYX_PORT` in two worktrees: both run.
