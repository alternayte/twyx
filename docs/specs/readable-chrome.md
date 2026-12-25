# Readable chrome

## What it does
A user can tell every pane apart and can see which agent needs them without a key press. The TUI shows its prefix at all times. Its sidebar opens by itself when agents run and there is room. Each agent's state shows as a word beside its mark. Hint bars always fit and always show the way out. Both clients follow the same rules for names, states and hints.

## Decisions
- The TUI status bar always shows `ctrl-g commands`, with the user's own prefix — a new user cannot find the prefix today. This replaces the decision of 2026-10-18 that hints show only after the prefix.
- The hint bar with a mode's keys still appears only in that mode — a plain shell stays plain.
- The TUI sidebar opens when the first agent session starts, if the terminal has at least 140 columns — parallel agents are the main job, and a narrow terminal needs its width.
- A sidebar that opened by itself closes when the terminal gets narrower than 140 columns, and stays when the agents end — the panes resize as few times as possible.
- After the user presses `ctrl-g b`, the daemon saves that choice, and the TUI follows it from then on — an explicit choice wins over a rule.
- A pane's name is the first of these that exists: the agent session's title, the foreground program when it is not the shell, the last part of the shell's directory — a pane that runs Neovim shows `shell` today.
- A title that a shell sets for itself is not used as a name — `user@host:~/path` makes every pane look the same.
- Two panes of one workspace with the same name get a number: `api`, `api 2` — a name must point to one pane.
- An unnamed tab takes the name of its focused pane, and a tab the user renamed keeps its name — this is the present rule with better names.
- A name that does not fit ends with `…`; a path that does not fit starts with `…` — the end of a path is the part that differs.
- The daemon makes the names, and both clients show them — one pane has one name everywhere.
- Each agent row in the sidebar shows its state as a word: `needs approval`, `failed`, `done`, `working`, `idle` — a grey ring alone does not say that an agent finished.
- The palette and the workspace switcher show the same word on agent rows — a jump starts with the question of who needs me.
- The status bar shows the worktree and the branch once when they are equal — `main │ main` explains neither.
- The hint bar puts the key that leaves the mode first, drops whole hints from the end when they do not fit, and gives every key its own word — the desktop cuts the bar in the middle of a key and hides the exit.
- While a dialog or the palette is open, no pane has the accent border and the status bar names the dialog — the keyboard is not in the pane.
- The desktop key sheet fills the free columns and shows when more keys are below — it cuts four sections after two rows today.
- `docs/keys.md` and `docs/parity.md` describe the new behaviour — they state the old one.

## Out
- No change to colours, type, borders or motion.
- No permanent bar with every key.
- No new agent states and no change to how a state is found.
- No setting for the 140 columns.

## How I know it works
- Start `twyx` in a plain shell: the status bar shows `ctrl-g commands`, and the sidebar is closed.
- Start Claude Code in a terminal of 160 columns: the sidebar opens and shows `claude` with `working`, then `done` or `idle`.
- Do the same at 120 columns: the sidebar stays closed.
- Press `ctrl-g b` to close it, start another agent, and restart the daemon: the sidebar stays closed.
- Open Neovim beside two shells in one repository `acme`: the panes are `nvim`, `acme` and `acme 2` in the frames, the tab, the sidebar and the palette, in both clients.
- Open five shells in the desktop app with a shell that sets `user@host` titles: every sidebar row is different.
- Open copy mode in the desktop app at its smallest window: the exit key shows, and no hint is cut.
- Open the palette: no pane has a blue border.
