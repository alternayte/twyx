# Scrolling

## What it does
Each client scrolls a pane on its own. The wheel moves the view through old output and never changes what the keyboard does. When the user types, the view returns to the live screen and the text reaches the program. A pane keeps at least 10,000 full-width lines at 200 columns. The pane's frame shows how far back the view is.

## Decisions
- Scroll position, copy cursor, selection and search belong to one client — two clients of one pane do not move each other.
- The holder's own view stays on the live screen — agent screen rules keep reading while a user looks at old output.
- The holder keeps one more view for each client that scrolls, selects or opens copy mode, and the daemon passes that view's frames to that client only — the engine's word selection, search and prompt jumps then work for each client.
- A client's view ends when it is the live screen again with nothing selected — a client that only watches costs nothing.
- The engine tracks the top line of each view — the text stays still while output arrives, and after a resize.
- The wheel never opens copy mode — copy mode takes the keyboard, and text meant for an agent is lost.
- A key press or a paste that goes to the pane returns that client's view to the live screen first, and the pane gets all of it — Herdr and Zellij also deliver it.
- The wheel at the live screen turned down does nothing — there is nothing below.
- The wheel acts on the pane under the pointer and does not move the focus — a user reads one pane and types in another.
- A program that asked for the mouse still gets the wheel, and a full-screen program that did not still gets arrow keys — these cases already work.
- Copy mode (`ctrl-g c`) starts at the client's present view and keeps its keys; the wheel in copy mode scrolls and stays in copy mode; leaving it returns to where the wheel had scrolled — it is the keyboard's way to select and search.
- A drag past the top or bottom edge scrolls for as long as the pointer stays there, and the copy holds every selected line — a selection longer than the screen is common in agent output.
- A selection stays shown after the copy and clears when the text under it changes — the user sees what was copied, and never a highlight on unrelated text.
- Away from the live screen, the frame shows `lines back / lines kept` on its bottom rule and a thumb on its right rule — the frame is already there, so the pane loses no column.
- New output while the view is back shows `N new` beside the position; a click on it returns to the live screen — the user knows the agent went on.
- The engine's byte limit holds the budget, not a line count from 64 bytes a cell — the estimate leaves 241 lines at 200 columns.
- The budget of one pane is 20 MiB, and `scrollback-lines` in `[terminal]` above 10,000 raises it — a user with long agent sessions can keep more.
- The cap for all panes is 2 GiB, and the daemon enforces it; a new pane whose budget does not fit gets half of what is left — Invariant 17 needs the sum under the cap, and today nothing checks it.
- A holder writes a checkpoint every ten seconds while the scrollback is small, and up to every five minutes when it is large — a busy pane does not rewrite megabytes all the time.
- A pane that an older holder runs keeps shared scrolling until it ends — an old holder cannot keep a view for each client, and an upgrade never ends a pane.
- `docs/keys.md`, `docs/config.md` and `docs/parity.md` describe the new behaviour — they state the old one.

## Out
- No scrolling into output that is only on disk.
- No link between the scroll positions of two clients.

## How I know it works
- Scroll back in Claude Code, type `hello`: the view returns to the prompt and the prompt shows `hello`, in the TUI and in the desktop app.
- Scroll back and down again, or turn the wheel down at the prompt, then type: the text reaches the program.
- Print 30,000 full-width lines at 200 columns: the oldest line in reach is line 20,000 or older.
- Open one pane in the TUI and the desktop app, and scroll one: the other does not move.
- With the focus in the right pane, turn the wheel over the left pane: the left pane scrolls, and typed text goes to the right pane.
- Drag from the middle of a pane to above its top edge and hold: the clipboard has every line passed.
- Scroll back in an agent pane while the agent asks for a permission: the inbox shows `needs-approval`.
- Scroll back while output arrives: the text stays still, and `N new` counts up.
- With the comparison harness, one wheel notch in twyx reaches the screen in no more time than in Herdr, at the median.
- `kill -9` of a holder with a full history: the pane shows its history up to the last write.
