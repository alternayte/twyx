---
name: twyx-setup
description: Set a repository up for twyx. Use it to write the repository's checks, worktree setup and recipes, to choose the gate checks for loops, and to find which agent integrations are missing. Use it when the user asks to set up twyx for a repository, or when a twyx loop or task has no checks to gate on.
---

# twyx setup

twyx reads three files from a repository. They depend on the repository, so you write them for it. Read the repository first. Ask the user about each choice the repository does not answer. Never guess a command.

Run `twyx skill` for the commands that drive twyx.

## 1. Agent integrations

Run `twyx integration status`. For each agent CLI on `PATH` that shows `not installed`, or an older version, tell the user to run:

```sh
twyx integration install <kind>
```

Do not run it for them. It writes to the agent's own config in their home directory, and they approve that change.

An integration gives twyx a trusted turn end. Then a loop step runs as an interactive session: the user can type into it, and the agent's permission prompts show. Without one, a loop step runs the agent's print mode (`headless` in its rule file): the step ends when the process exits, nobody can type into it, and the agent's own permission config decides what runs.

Tell the user, for each agent kind they use, which way its loops run:

- `claude`, `pi`, `opencode`, `codex`: interactive once the integration is installed, else headless.
- `cursor`: interactive once the integration is installed, but its `stop` hook does not fire in every cursor-agent version and platform. If a step never ends, remove the integration; the steps then run headless.

## 2. Checks: `.twyx/checks.toml`

A check is a named shell command. Exit 0 is a pass. twyx ties each result to the worktree's source key.

Find the commands the project already uses for its own gate: the `justfile`, `Makefile`, `package.json` scripts, `Cargo.toml`, `pyproject.toml`, and the CI workflows (`.github/workflows`). Prefer the one command the project treats as its gate, such as `just check` or `npm test`.

```toml
[[check]]
name = "test"
command = "just test"
timeout = 1800   # seconds; optional
```

After you write the file, tell the user to run `twyx check trust`, which shows the file and asks them. Never pass `--yes` for them. A repository check runs only after the user trusts the file as it is; a change asks again.

Choose the gate checks for loops with the user. A gate check runs before the loop acts on each step's report, unless a pass is already recorded for that source key. So:

- A gate check must pass at the end of every step. A step that ends on failing tests on purpose cannot use it.
- A gate check runs on almost every step that changes files. A slow check makes each step slow. Tell the agent in the step prompt to run it with `twyx check run <name>`; the loop then reuses that result.
- A flaky check stops the loop in the inbox. There is no retry.

## 3. Worktree setup: `.twyx/worktree.toml` and `.worktreeinclude`

A new worktree gets what this file says from the main worktree, then runs its setup commands in one pane.

```toml
shared = [".build"]            # linked from the main worktree
setup = ["npm ci", "make env"] # run in order; the first failure stops them
```

- `shared`: paths every worktree must see as one, such as an ignored planning directory. A shared path is the same files in every worktree, so do not share a build output or `node_modules` that worktrees change.
- `setup`: the commands that make a fresh worktree ready, such as installing dependencies.
- `.worktreeinclude`: one gitignored path per line, copied into each new worktree, such as `.env`.

- Ports: twyx gives each worktree ten ports of its own and puts the first in `TWYX_PORT`, in its panes, setup commands and checks. Find where the project sets the port of its dev server, its test server and its containers. Propose a change that reads `TWYX_PORT`, then `TWYX_PORT + 1` and so on, and keeps the old port when the variable is not set. Then two worktrees run their servers at once. For example, in a Vite config: `server: { port: Number(process.env.TWYX_PORT ?? 5173) }`. When the port comes from a `.env` file, a setup command can write it: `setup = ["echo PORT=$TWYX_PORT >> .env.local"]`.

The user trusts the setup file with `twyx worktree setup`. A task's agent, or its loop, starts only after setup ends with exit 0.

## 4. Recipes: `.twyx/recipes/<name>.toml`

Write a recipe only when the user wants a layout of panes. A `default` recipe with an agent pane is where `twyx task new` starts its agent; a loop task starts in a tab of its own.

```toml
name = "default"
description = "Neovim, the agent and a shell for tests"

[[tab]]
name = "code"
layout = { row = ["editor", { column = ["agent", "tests"] }], sizes = [60, 40] }

[panes.editor]
command = ["nvim"]

[panes.agent]
agent = true

[panes.tests]
```

A repository recipe runs only after the user trusts it.

## 5. Unattended loops and permissions

twyx never skips an agent's permission prompts and never answers them. A loop step that waits on a prompt shows in the inbox as `needs-approval` and waits. For steps that run with nobody there, the user sets up the agent's own permissions, in the worktree or in their own config:

- Claude Code: the `permissions` rules in `.claude/settings.json`.
- Codex: `approval_policy` and `sandbox_mode` in `~/.codex/config.toml`.
- Cursor: the permissions in `~/.cursor/cli-config.json`.
- OpenCode: `permission` in `opencode.json`.

Say what each choice allows. The user decides.

## Loop tips

- Keep the state in files the next step reads, such as a plan with open and done items. Each step is a fresh session with no memory of the last one.
- One item per step. Tell the step to commit its work before it reports.
- Name the gate check in the prompt, so the agent runs it before it reports `continue`.
- Use `approve --in main` for a step that changes shared state, such as a merge. The user approves it with one key.
- Pick a cap you would accept as the cost of a loop that goes wrong. Start with a small one.
