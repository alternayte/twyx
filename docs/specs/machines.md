# Machines

## What it does
One client shows this machine and other machines that the user reaches over SSH. The sidebar groups workspaces by machine. One inbox and one set of notifications cover all of them. The TUI and the desktop app both do this. Every machine keeps its own daemon, panes and agents.

## Decisions
- A machine is a `[[machine]]` table in `config.toml` with a `name` and an SSH `host`; `twyx machine add <host>` tests the connection and writes it — both clients already read that file again when it changes.
- The client runs `ssh <host> twyx daemon connect`, which joins its input and output to that machine's daemon socket and starts the daemon when none runs — it needs no open port, no account and no server of twyx.
- twyx uses the user's SSH config, keys and host-key checks and changes none of them — SSH already decides who gets in.
- The client connects to each machine itself; the local daemon takes no part — an agent on another machine then gets no way into this one.
- Only the machine in view sends screens; the others send workspaces, agent states and inbox changes — a slow connection carries only what the user looks at.
- Every ID in a client belongs to a machine — two daemons use the same numbers.
- The local machine has no heading until another machine exists — a user with one machine sees no change.
- Inbox rows, notifications, the palette and the switcher name the machine when it is not this one — a jump must say where it goes.
- A lost connection keeps the machine's rows, marks them `offline` with the time, and tries again — an old state must not look like a present one.
- One machine that is slow or gone never delays another or the local one — each connection has its own thread.
- Background connections never ask for a password. `reconnect` opens a pane that runs `ssh`, where the user signs in, and the machine shares that connection — a prompt behind a closed window blocks for ever.
- Client and daemon need the same protocol major; a daemon with an older minor shows what it has — the hello already agrees on this.
- A machine with no twyx, or one too old, shows that and offers to run the install command there in a pane after a confirmation — twyx installs nothing by itself.
- twyx finds the remote command on `PATH`, then in `~/.local/bin` and `~/.cargo/bin` — an SSH command gets no login shell.
- `twyx attach <name>` also finds workspaces on other machines, as `<machine>:<name>` — attach is how a terminal picks its workspace.
- A file dropped on a pane of another machine is refused with a message — its path does not exist there.

## Out
- No move of a pane, a task or a worktree between machines, and no scheduling over machines.
- No port forwarding and no file copy.
- No typing prediction.
- No connection other than SSH.

## How I know it works
- `twyx machine add workbox`: within a few seconds the sidebar has a `workbox` group, in the TUI and the desktop app.
- An agent on `workbox` asks for a permission while this machine is in view: the inbox and a notification name `workbox`, and `enter` shows the pane.
- Turn the network off: `workbox` shows `offline`, and typing in a local pane feels the same.
- Turn it on again: the group comes back, and its panes never stopped.
- Pane 1 on both machines: input goes to the one in view.
- Remove twyx from `workbox`: the row says that twyx is missing and installs nothing by itself.
