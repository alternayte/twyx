# Landing

## What it does
Landing gets a worktree's branch into its base branch and then removes the worktree. Each worktree shows one landing state in both clients. One key merges, with a pull request or without one. A failed CI run, a conflict or a failed check goes to the worktree's agent, on a keypress or by itself when the user chose that. twyx works with GitHub through `gh`, and with no forge at all.

## Decisions
- `ctrl-g L` opens the landing view: uncommitted changes, unreviewed hunks, checks, conflicts with the base, and for a pull request its CI, reviews and comments — the user sees in one place what stops the merge.
- The sidebar shows the landing state as a word: `ci running`, `ci failed`, `conflict`, `changes asked`, `ready`, `merged` — the user needs no visit to GitHub to know.
- twyx watches a pull request after a user action: the user opens it from twyx, starts a task from it, or presses `w` in the landing view — twyx has no network access that the user did not start.
- Watching reads `gh pr view` once a minute while CI runs and every five minutes otherwise, and stops when the pull request merges or closes — a poll needs no server and no open port.
- A failed CI run, a conflict, a requested change and `ready` each raise one inbox item — these are the moments that need the user.
- twyx merges only on the user's key, and the prompt lists what is not in order: unreviewed hunks, failed or missing checks, unresolved comments — a list informs, a block gets in the way.
- With a pull request, twyx runs `gh pr merge --match-head-commit` in a pane and never uses `--admin` — GitHub's own rules decide, and nobody merges a commit the user did not see.
- Without one, twyx merges the base into the branch, runs the checks marked `land = true`, and moves the base to that exact tree — the base only ever gets source that the checks ran on.
- One local landing at a time for each base branch — two at once make the tested source wrong.
- A merge makes one commit (squash) unless `[landing] method` says `merge` or `rebase` — a task is one change, and agents make many small commits.
- After a local merge, the prompt offers to push the base — a push stays the user's action.
- twyx never resolves a conflict — an agent does that, or the user.
- `f` in the landing view sends the failure to the worktree's agent under Invariant 5: the failed jobs with their links, or the files in conflict — the agent reads the logs itself with `gh`.
- "Fix until ready" is a choice when the user opens the pull request or lands, with a required step cap — it is a loop, so the user starts it and sets its cost.
- That loop waits in a new state, `waiting for ci`; a CI failure or a conflict starts its next step; it ends at `ready` — a loop today cannot wait for a pull request.
- After each step, twyx pushes the branch when the gate checks pass, and never forces a push — the user's choice covers this branch only, and the base comes in by a merge, not a rebase.
- Review comments go to the agent only on a keypress, and the prompt shows each author and text first — anyone can comment on a public pull request, and the text steers an agent with the user's rights.
- After the merge, the inbox offers the cleanup, which is the present worktree removal with its confirmation — one path removes worktrees.
- A squash-merged branch counts as merged when the pull request merged at the branch's head, or when the landing recorded that head — otherwise the removal lists merged work as lost.

## Out
- No forge other than GitHub.
- No automatic merge and no merge queue.
- No replies to review comments from twyx.
- No stacked pull requests.

## How I know it works
- Open a pull request with a failing test: the sidebar shows `ci running`, then `ci failed`, and the inbox has one item.
- Press `f`: the agent's prompt has the failed job and its link.
- Open one with "fix until ready" and cap 3: the agent fixes the test, twyx pushes, and the inbox shows `ready` with no key pressed.
- Land a branch with no remote: the base has one new commit, and its tree equals the source key of the last check run.
- Change the same line on the base first: the landing view shows `conflict` and the base does not move.
- Remove the worktree after a squash merge: the prompt lists no lost commits.
- With no watched pull request, twyx starts no `gh` process.
