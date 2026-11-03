# Loops

## What it does
A loop runs one agent CLI as a series of steps, each step a fresh agent session with a prompt, until the agent reports `done` or the loop reaches its step cap. The daemon owns the loop, so it continues while no client is attached. Steps in one worktree chain with no approval; a step that moves to another worktree, such as an integration into main, waits in the inbox for one keypress. A blocked step, a failed gate check, a lost pane and the cap stop the loop and put the reason in the inbox.

## Decisions
- The agent decides the next step: `twyx step done <outcome>`; the next step gets the base prompt again, or the `--next` prompt — the workflow already holds the step order, and twyx knows no workflow format.
- Outcomes: `continue [--next] [--note]`, `done [--note]`, `blocked --question`, `approve --question --next [--in <worktree>|main]` — `approve` is the generic form of a merge gate.
- The daemon records a report at once and acts at the end of the agent's turn (integration word or prompt mark, as in `trusted_prompt`) or at process exit; a later report in the same step replaces an earlier one — acting at the report can cut off a commit.
- A turn that ends with no report, or an exit with no report, is `blocked` with "stopped without a report" — idle is not done.
- A fresh step restarts the pane in place with `launch_with_prompt`, or pastes the prompt at the first prompt — this is the existing task start path.
- Every step prompt ends with a fixed footer: "step N of M" and the four `twyx step done` forms; the pane gets `TWYX_LOOP` — a skill loads only when the agent chooses, the prompt always arrives.
- Gate checks: `--check <name>`, repeatable, from the user's trusted checks only; before acting on `continue`, `approve` or `done` the daemon reuses a pass on the current source key, else runs the check; any other result makes the step `blocked` with the check name and result — the report is a claim, the check is evidence.
- No automatic retry of a failed check — a flake shows in the inbox.
- `--cap <n>` is required and has no default — a loop with no cap is an unbounded cost.
- At the cap the loop stops; the inbox shows "cap reached: N of N" and the last prompt.
- Resume key in the inbox: grants the same number of steps again, or starts a fresh step after `blocked` without an answer.
- After `blocked` in an interactive session, the session stays alive; the user answers in the pane; the agent's next report continues the loop with no keypress and counts as the same step — a fresh session loses the answer.
- After `blocked` in a headless session or a lost pane, the inbox item takes an answer; the next step's prompt starts with "The user answered: <text>".
- `approve --in <worktree>`: after the keypress, the next step runs in a new pane in the target worktree's workspace, in the same loop and cap; the old pane ends — the old worktree may be removed by that step.
- One loop step at a time per worktree; an approved step for a busy worktree waits in the inbox as "approved, waiting for <worktree>" — two agents merging into main at once conflict.
- Permission prompts: the loop waits; the pane shows in the inbox as `needs-approval`; twyx adds no flag that skips permissions and answers no prompt — skipping permissions is the user's security decision.
- Interactive steps need an agent kind whose integration is installed and gives a turn end; otherwise the loop uses the kind's `headless` argv and the step ends at exit; a kind with neither is refused, and the message names the fix — Invariant 5 forbids judging idleness from the screen.
- New integrations: Codex through `notify` on `agent-turn-complete`, chained to an existing `notify` program; Cursor through the `stop` hook in `~/.cursor/hooks.json` — Codex then runs interactive loops; Cursor's hook does not fire on every version and platform, so it keeps `headless`.
- Agent kind TOML gains optional `headless`, e.g. `["codex", "exec", "{prompt}"]` and `["cursor-agent", "-p", "{prompt}"]` — any print-mode CLI runs loops with no new code.
- Start: `twyx loop start --agent <kind> --prompt <text> --cap <n> [--check <name>]...` opens a new pane in the current worktree and never takes over the calling pane; `twyx task new ... --loop --cap <n> [--check]` starts a loop in each new worktree after setup; the TUI and desktop palettes get "Start loop" — an agent can open loops for parallel worktrees by itself.
- `twyx loop list`, `twyx loop show <loop>` (each step's prompt, outcome, note, source key and gate results), `twyx loop stop <loop> [--now]`; `stop` ends the loop after the current step and leaves the agent running — the user needs the history after an unattended run.
- The sidebar and the inbox mark a loop pane with `loop N/M`.
- Loops and their step history live in SQLite beside `agent_sessions`; adopted holders keep their loops across a daemon restart.
- API v1 gets the loop requests and a `loop` event kind, documented in `docs/api.md` — the CLI is a client of the API.
- `docs/skill-setup.md`, printed by `twyx skill setup`, teaches an agent to write `.twyx/checks.toml`, `.twyx/worktree.toml` and `.worktreeinclude` for a repository, to pick gate checks, to run `twyx integration status` and name missing installs, and to say per agent kind whether loops run interactive or headless — these files depend on the repository.
- The setup skill never runs `twyx integration install` or `twyx check trust`; it tells the user to — both write what the user must approve.
- `twyx integration install` also writes the `twyx` and `twyx-setup` skills into the agent's skill directory — no manual copy.
- `docs/skill.md` documents loops and `twyx step done`.

## Out
- No step-list file and no parsing of any workflow's documents.
- No automatic retry, no automatic answer to a question, no skipped permissions.
- No loop for an agent kind with neither a turn-end integration nor `headless`.
- No merge, push or conflict logic in twyx; an `approve` step's agent does that work.

## How I know it works
- `twyx loop start --agent claude --prompt "Append one line to notes.txt, then report continue; after three lines report done." --cap 5` runs three fresh sessions, then `twyx loop show` lists three steps and `done`.
- The same loop with `--cap 2` stops after two steps, and the inbox shows "cap reached: 2 of 2"; the resume key runs two more.
- A loop with `--check test` on a repository whose test fails turns the first `continue` into `blocked` with the check result in the inbox.
- An agent that stops with no report shows "stopped without a report" in the inbox.
- Two loops that each report `approve --in main` run their main steps one after the other, and the second shows "approved, waiting for main" until the first reports.
- `twyx loop start --agent codex` with no integration runs `codex exec` per step; after `twyx integration install codex` the same command runs an interactive session.
- `twyx daemon stop`, then any `twyx` command: `twyx loop list` shows the running loop with its step count.
- `twyx skill setup` prints the setup skill; after `twyx integration install claude`, `~/.claude/skills/twyx-setup/SKILL.md` exists.
