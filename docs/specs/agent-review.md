# Agent review

## What it does
An agent can review a worktree's changes and leave its findings as notes on the lines of the diff. The user keeps, edits or dismisses each finding in the review view, and sends the kept ones to the working agent. The reviewer can be another agent kind than the author.

## Decisions
- `g` in the review view asks for the agent kind and starts a reviewer in a new tab of the same worktree — the user starts every agent.
- The reviewer gets a fixed prompt with the base, the changed files and the note command, and the user can add a line to it — any agent kind that takes a prompt can review.
- `twyx review note add <path> --lines 10-14 --text "…"` and `twyx review note list` are new — an agent has only the raw API today.
- A note records its author: the user, or the agent kind and its session — a finding must not look like the user's own words.
- A note written from a pane with an agent session is always that agent's note — twyx knows the pane, so the agent does not have to say it.
- An agent's note starts as `proposed`; `y` keeps it, `e` edits it, `d` dismisses it — a finding is a claim, and the user decides.
- `S` sends only the user's notes and the kept ones — a proposed note never steers another agent.
- `]` and `[` go to the next and the previous proposed note, and the file list counts them — the findings show the user where to look first.
- Two notes of one reviewer on the same lines with the same text become one — a second review pass repeats itself.
- An agent never marks a hunk reviewed and never keeps a note; both commands refuse a pane with an agent session — review state says what the user read.
- The end of the review raises one inbox item with the number of findings — the user does something else meanwhile.
- The reviewer's prompt tells it to change no file, and the inbox item says when the source key changed during the review — twyx does not sandbox an agent, but it can report the change.

## Out
- No automatic review before a landing; a loop's prompt can ask for one.
- No posting of findings to GitHub.
- No score, no severity and no summary page.
- No reviewer prompt per project.

## How I know it works
- Press `g`, choose `codex` in a worktree that Claude Code changed: the review shows proposed notes with `codex` as the author.
- Keep one, dismiss one and press `S`: the working agent gets only the kept one.
- `twyx review note add` from an agent's pane shows that agent as the author.
- Notes from before the upgrade show the user as the author.
- Let a reviewer change a file: the inbox item says that the source changed.
