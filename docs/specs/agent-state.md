# Agent state from the program

## What it does
An agent CLI can tell its terminal what it does: idle, working, blocked, done or failed, and why. The signal is OSC 7501. twyx reads it, so the state of these agents is exact with no setup. The inbox and the notification show the agent's own question. Any other program that sends the signal gets the same treatment.

## Decisions
- The holder reads OSC 7501 and answers its `?` query — Claude Code 2.1.358 and Pi 1.3.0 send the query when they start.
- The signal is a new state source, `program`, and it is the strongest one — the program replaces its report when its state changes, and Claude Code's hooks send nothing after a denied or an interrupted request.
- Hooks, screen rules and prompt marks stay as they are for an agent that sends no signal — OpenCode 1.x and Cursor CLI send none.
- The integration still gives the native session reference — the signal has none, and resume needs it.
- `working` sets working. `idle` and `done` set awaiting-prompt. `blocked` sets awaiting-approval. `error` sets awaiting-prompt and raises a failed item — these are the states twyx has.
- A blocked agent shows why: `needs approval`, `needs answer` or `needs sign-in` — `needs approval` is wrong for a question.
- A blocked child record makes the pane blocked; other child records change nothing — the user must act when a helper of the agent waits.
- A `working` or `blocked` record ends when the program exits or a shell prompt starts — the protocol says so, and a gone process never shows as running.
- `idle` or `done` counts as a prompt mark for Invariant 5, and the approval rules still check the screen first — it is the agent's own word, as OSC 133 is.
- A change from `working` to `idle`, `done` or `error` ends a loop step's turn — Codex then runs interactive loops with no integration.
- The message shows in the inbox row and in the notification as plain text with the present length cap — pane output is untrusted.
- A program that is not an agent raises an inbox item when it reports `blocked`, `error` or `done` — a deploy that waits needs the user too.
- `twyx pane wait <pane> --state <state>` waits for an agent state, and `docs/skill.md` uses it — today an agent must filter the event stream with `grep`.

## Out
- No list of an agent's helpers in the sidebar.
- No progress bar.
- No forwarding of the signal to the outer terminal.
- No answer to an agent from the inbox list; the user answers in the pane.

## How I know it works
- With no integration installed, start Claude Code in a pane and send a prompt: the sidebar shows `working`, then `done`.
- Let it ask a question: the inbox shows `needs answer` and the question.
- Deny a permission request: the state leaves `needs approval` at once.
- `printf '\e]7501;state=blocked:kind=permission:msg=QXBwbHk/\e\\'; sleep 60` in a pane behind another tab: the inbox shows `needs approval` and `Apply?`.
- Stop that command: the item no longer says that the pane waits.
- `twyx pane wait 12 --state awaiting-prompt` returns when the agent in pane 12 finishes its turn.
- `twyx loop start --agent codex` with no integration runs an interactive session.
