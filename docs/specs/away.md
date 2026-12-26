# Away from the desk

## What it does
twyx can tell the user about an inbox item when nobody is at a client, through a command that the user sets. The TUI also works at the width of a phone, so the user can connect with any SSH app and answer.

## Decisions
- `[notifications] command` is a shell command that the daemon runs for an inbox item — it reaches any push service, and twyx needs none of its own.
- It is off until the user sets it — twyx has no network access that the user did not start.
- It runs when no client is attached, or when no client had input for `away-after` minutes, 5 by default — an open laptop does not mean that the user is there.
- It follows the kinds and the rate limits of the other notifications: `notify` and `sound` run it, `inbox` and `off` do not — one setting decides what is worth an interruption.
- The command gets `TWYX_ITEM_KIND`, `TWYX_ITEM_PROJECT`, `TWYX_ITEM_WORKTREE`, `TWYX_ITEM_AGENT` and `TWYX_ITEM_MESSAGE` in its environment, never in its text — pane output must not become shell code.
- The example in the docs sends the project and the state, and says that the message can hold private text — the topic of a public push service is readable by anyone who knows its name.
- A command that fails or runs for more than 30 seconds stops, and the status bar and the log say so — a silent failure leaves an agent waiting.
- Each machine's daemon runs its own command — it must work while the user's own computer is off.
- Below 60 columns the TUI shows one pane at full width, with no frame at its sides — two panes at 46 columns get 20 columns each today.
- The focus keys and `ctrl-g ;` change the pane in view, and the tab bar shows its place, as `2/3` — nothing new to learn.
- The panes that are not in view keep their sizes — a look from the phone must not rearrange the desk more than needed.
- Lists, dialogs, the sidebar and the landing view use the full width there, and a tap works as a click — a phone's SSH app sends taps as mouse clicks.
- The layout goes back when the terminal gets wide again — the layout of the tab itself never changes.

## Out
- No phone app and no web client.
- No built-in push service.
- No answer from the notification itself.

## How I know it works
- Set `command = "curl -d \"$TWYX_ITEM_PROJECT: $TWYX_ITEM_KIND\" ntfy.sh/<topic>"` and detach: an agent that needs approval makes the phone ring.
- Do the same while you type in a client: the command does not run.
- A message with `$(touch /tmp/x)` in it creates no file.
- Connect from a phone: one pane fills the screen, and the prompt of the agent can be read and answered.
- Attach at 160 columns again: the split is as it was.
