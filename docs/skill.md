---
name: twyx
description: Drive twyx, the terminal workspace this session may run in. Use it to open panes, read a pane's output and wait for text in it, start tasks and loops in new Git worktrees, report the end of a loop step, wait for other agents, and run checks and read their results.
---

# twyx

twyx is a terminal workspace. One daemon per user keeps panes, Git worktrees, agent sessions, review and checks. Its `twyx` command talks to the daemon. Run `twyx <command> --help` for every option.

You are inside twyx when `TWYX_SOCKET` is set. Outside, the commands still work: they start the daemon when it does not run.

Add `--json` to any command to get its result as JSON. Use it when you read results in a program.

## Find your place

- `twyx ls` lists projects, worktrees and workspaces, with branch and dirty state.
- `twyx open <path>` opens the project a path is in and prints its workspace.
- `twyx pane list` lists panes: ID, size, state and agent session.

## Create a pane

```sh
twyx pane new -- npm run dev        # a command, beside your own pane
twyx pane new --place tab           # a shell in a new tab of your workspace
```

The command prints the new pane's ID. Run inside twyx, the new pane goes beside the pane you run in, in its tab, even when the user is looking at another tab. It does not take the user's focus or change the tab they see; `twyx pane focus <pane>` shows it to them. `--beside <pane>` puts it beside another pane. `--cwd <dir>` sets its directory; the default is the current directory.

Send text or keys to a pane:

```sh
twyx pane send 12 --text "npm test" --key enter
twyx pane send 12 --key ctrl-c
```

`twyx pane kill <pane>` ends a pane's process. `twyx pane focus <pane>` shows it to the user.

## Read a pane

```sh
twyx pane read 12                    # the screen
twyx pane read 12 --lines 50         # the last 50 lines, history included
twyx pane read 12 --scrollback       # the whole history and the screen
twyx pane wait 12 --text 'test result: \w+' --timeout 600
```

`pane read` prints a pane's text as its terminal shows it, a wrapped line as one line. `--ansi` keeps colours. Name the pane: there is no default, and your own pane is rarely the one to read.

`pane wait` waits until a line of the pane's last 100 lines matches a regular expression, then prints that line; `^` and `$` anchor to the line. Text already on the screen counts, so match something only the new output prints, such as a line you echo after the command: `twyx pane send 12 --text "cargo test; echo DONE-$?" --key enter`, then `twyx pane wait 12 --text '^DONE-[0-9]+$'`. It exits non-zero when `--timeout`, 30 seconds by default, passes first, or the pane ends first. A pane whose command ended can still be read, its last lines as plain text.

## Start a task

A task is new work in its own Git worktree, with an agent and a first prompt:

```sh
twyx task new --name fix-login --agent claude --prompt "Fix the login timeout in auth.rs"
twyx task new --issue 42 --agent claude   # from a GitHub issue: its text is the prompt
twyx task new --pr 57 --agent claude      # the branch of an open pull request
```

Run it inside the repository. twyx makes a branch and a worktree for each agent, runs the worktree's setup, then starts the agent with the prompt. `--agent` takes an agent kind or `shell`; repeat it for several worktrees.

## Run a loop

A loop runs an agent as a series of steps. Each step is a fresh agent session with the prompt. The loop goes on until a step reports `done`, or until it reaches its cap; then it waits for the user in the inbox.

```sh
twyx loop start --agent claude --prompt "Read PLAN.md and do the next open item." --cap 10 --check test
twyx task new --name s12 --agent claude --prompt "..." --loop --cap 10 --check test
```

`loop start` opens the loop in a new tab of the current worktree; it never takes over the pane it runs in. `task new --loop` makes a worktree per agent, runs its setup, then starts a loop in each. `--cap` is required. Each `--check` must pass on the worktree's source key before the loop acts on a step's report; only checks the user trusts can gate a loop.

`twyx loop list` shows each loop's state and steps. `twyx loop show <id>` shows each step's prompt, report, source key and gate result. `twyx loop stop <id>` ends a loop after its running step; `--now` also ends the agent. `twyx loop continue <id> [--answer "<text>"]` does what the inbox's continue key does.

## End a loop step

When `TWYX_LOOP` is set, this session is a step of a loop. The step's prompt ends with the commands below. When the step is finished, run exactly one of them:

```sh
twyx step done continue [--next "<prompt>"] [--note "<text>"]
twyx step done done [--note "<text>"]
twyx step done blocked --question "<text>"
twyx step done approve --question "<text>" --next "<prompt>" [--in <worktree>]
```

- `continue`: the next step is a fresh session with the loop's prompt, or with `--next`.
- `done`: the loop's work is finished.
- `blocked`: you need the user. The loop stops and the inbox shows the question. The user answers in this pane; then report again.
- `approve`: the next step waits for the user's keypress, then runs `--next` in the worktree `--in` names, a path or `main`; this worktree when left out. Use it for a step that changes shared state, such as a merge into main.

The loop acts on the report when your turn ends, so finish what you do, such as a commit, in the same turn. A later report in the same step replaces an earlier one. A turn that ends with no report blocks the loop.

## Wait for an agent

```sh
twyx pane wait 12 --state awaiting-prompt --timeout 600
```

`pane wait --state` waits until the agent in a pane is `working`, `awaiting-approval` or `awaiting-prompt`, then prints that state. A state the agent is in already counts: after you send an agent a prompt, wait for `working` first, then for `awaiting-prompt`. It exits non-zero when `--timeout`, 30 seconds by default, passes first, or the agent or the pane ends first.

`twyx events --kind agent` prints one JSON line each time an agent session changes state, for all panes.

`twyx inbox` lists the agent sessions and panes that need the user now, newest first.

Never answer another agent's approval prompt for the user.

## Run checks

Checks are commands configured for a worktree, such as tests. Run them inside the worktree:

```sh
twyx check list                 # the checks and their commands
twyx check run test             # waits; exits non-zero unless it passes
twyx check run test --json      # the result as JSON
twyx check status               # the last result of each check
```

A result is `pass`, `fail`, `inconclusive` (the files changed during the run), `timed out` or `cancelled`. A pass or fail shows as `stale` when the files changed after the run: run it again. A pass is evidence, not proof: it says the command exited 0 on that source.

A check from the repository's `.twyx/checks.toml` runs only after the user trusts that file. Do not trust it for the user with `--yes`; ask them.

## Review and ship

- `twyx review status` lists the changed files since the base, with review and index state.
- `twyx review stage <path>`, `twyx review unstage <path>` and `twyx review commit -m "message"` stage and commit. Commit hooks run in a pane.
- `twyx review note add <path> --lines 10-14 --text "..."` leaves a finding on lines of a changed file. From your pane it is your finding. The user keeps, edits or dismisses it.
- `twyx review note list` lists the notes with their author and state. You cannot keep a note or mark a change reviewed: only the user does.
- `twyx review push` and `twyx review pr --title "..."` push and open a pull request. Do these only when the user asks.

## Set a repository up

`twyx skill setup` prints the skill that writes a repository's checks, worktree setup and recipes for twyx.

## Use the API

Programs can send JSON requests to the daemon socket directly. https://twyx-docs.pages.dev/automate/api.md describes API v1.
