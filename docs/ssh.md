# Over SSH

There are two ways to work on another machine. Both need twyx installed there.

- Add the machine to your own twyx. One client then shows this machine and the others.
- Run `twyx` in an SSH session. twyx runs there as an ordinary terminal program, the same as at the host's own terminal.

## Machines in one client

```sh
twyx machine add workbox
```

`workbox` is a host as `ssh` takes it: a name from your `~/.ssh/config`, a hostname, or `user@hostname`. The command tests the connection. When twyx answers there, it writes a [`[[machine]]`](config.md#machine) table to your config. `--name` gives the machine another name in twyx.

The sidebar of the TUI and of the desktop app then has a group for each machine. The inbox, the notifications, the palette and the switcher cover all of them, and name the machine when it is not this one. `twyx attach workbox:api` starts the TUI on the workspace `api` of `workbox`.

Each machine keeps its own daemon, panes and agents. The client runs `ssh <host> twyx daemon connect`, which joins it to that daemon and starts the daemon when none runs. twyx uses your SSH config, keys and host-key checks, and changes none of them. The other machine gets no way into this one. Only the machine in view sends screens.

A machine out of reach keeps its rows. Its heading says why:

| Heading | Meaning | What `enter` offers |
|---|---|---|
| `offline 40s` | the connection is lost since then; twyx tries again by itself | to reconnect |
| `sign in` | SSH needs a password, a passphrase or an answer about a host key | to reconnect |
| `no twyx` | twyx is not on `PATH` there, nor in `~/.local/bin` or `~/.cargo/bin` | to install it |
| `twyx too old` | its daemon speaks an older protocol | to install this version |
| `twyx too new` | its daemon speaks a newer protocol | the reason; update twyx here |

Reconnect opens a pane on this machine that runs `ssh`. Sign in there. The background connection then uses the same SSH connection. Install opens a pane that runs the install command on the machine, after you confirm it. twyx installs nothing by itself.

A file dropped on a pane of another machine is refused, because its path does not exist there. twyx forwards no ports and copies no files.

## From a phone

Any SSH app that shows a terminal can run `twyx` on the machine. Below 60 columns the TUI shows [one pane at a time](keys.md), and taps work as clicks. To hear from an agent while you are away, set a [notification command](config.md#while-you-are-away).

## Panes that outlive the session

On Linux with a systemd user manager, twyx starts the daemon as the transient user unit `twyx-daemon`, and each pane's holder in a transient scope of its own. Stopping the daemon's unit leaves the panes running.

By default, systemd ends a user's processes when the last session of that user closes. To keep panes after you log out, turn on lingering once:

```sh
loginctl enable-linger "$USER"
```

Without a systemd user manager, twyx starts the daemon and the holders in sessions of their own. They outlive the SSH connection unless the host ends every process of the user at logout.

When the connection drops, the TUI on the host ends and the panes keep running; run `twyx` again to see them. A TUI ended any other way, by `kill` or a hangup, gives your terminal back as it found it: no alternate screen, mouse reporting or keyboard protocol is left behind. A TUI stopped and continued takes the screen again and draws it whole.

If the daemon goes away, the TUI shows `reconnecting to the daemon…` and starts a new one, which takes over the running panes. It keeps trying for a minute, and the detach key (`ctrl-g d`) leaves at any time.

## The SSH agent

A pane's `git push` reaches your SSH agent through `SSH_AUTH_SOCK`, which the daemon takes from the `twyx` that started it. With agent forwarding, each SSH connection has an agent socket of its own, so after you reconnect, panes still name the socket of the connection that started the daemon, which is gone. To keep one path for every connection, put this in your shell's startup file on the host, such as `~/.profile`:

```sh
if [ -S "$SSH_AUTH_SOCK" ] && [ "$SSH_AUTH_SOCK" != "$HOME/.ssh/agent.sock" ]; then
  ln -sfn "$SSH_AUTH_SOCK" "$HOME/.ssh/agent.sock"
  export SSH_AUTH_SOCK="$HOME/.ssh/agent.sock"
fi
```

Each login points the link at the new connection's agent, and panes, old and new, use the link.

## Clipboard

A copy in twyx (a mouse selection or a copy-mode yank) reaches your local clipboard through OSC 52, a request that twyx writes to the terminal on your side of the connection. Your local terminal must allow programs to set the clipboard. Ghostty, kitty, WezTerm and iTerm2 do, some after a setting. Inside tmux on either side, set `set-clipboard on`. On your own machine the TUI also copies with the system's own tool, for terminals without OSC 52; see [the config](config.md#clipboard).
