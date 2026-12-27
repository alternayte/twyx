---
title: "Config file"
description: "Each table and key of config.toml, with its values and its default."
sidebar:
  order: 3
filter: "scrollback, sound, clipboard"
---

twyx reads `~/.config/twyx/config.toml`, or `$XDG_CONFIG_HOME/twyx/config.toml` when that is set. A missing file means the defaults.

The TUI and the desktop app check the file once a second. A change takes effect at once. A file with an error keeps the last good config, and the status bar shows the error. At start, a file with an error gives the defaults, and the status bar shows the error. Every error gives the file, the line and the reason, and `twyx daemon status` shows it too.

A wrong binding in `[keys]` is not such an error: twyx skips that one binding, the key keeps its default, and the rest of the file applies. The status bar names the skipped binding. See [keys](/reference/keys/#change-a-key).

## All tables

| Table | Keys |
|---|---|
| [`[keys]`](#keys) | `prefix`, and one table for each mode, such as `[keys.normal]` |
| [`[theme]`](#theme) | `variant`, `accent` |
| [`[history]`](#history) | `enabled` |
| [`[worktrees]`](#worktrees) | `location`, `branch-prefix` |
| [`[agents]`](#agents) | `default`, `resume-after-restart` |
| [`[notifications]`](#notifications) | `needs-approval`, `turn-finished`, `failed`, `check-ended`, `loop`, `landing`, `review`, `sound`, `command`, `away-after` |
| [`[bell]`](#bell) | `audible` |
| [`[clipboard]`](#clipboard) | `osc52`, `native` |
| [`[mouse]`](#mouse) | `scroll-lines` |
| [`[terminal]`](#terminal) | `scrollback-lines`, `shell` |
| [`[[check]]`](#check) | `name`, `command`, `timeout`, `land` |
| [`[[machine]]`](#machine) | `name`, `host` |
| [`[landing]`](#landing) | `method` |

A file that sets a few of them:

```toml
[theme]
variant = "dark"

[agents]
default = "claude"
resume-after-restart = true

[notifications]
turn-finished = "inbox"

[terminal]
scrollback-lines = 50000

[landing]
method = "squash"
```

## `[keys]`

The prefix and the bindings of each mode.

| Key | Type | Default | What it does |
|---|---|---|---|
| `prefix` | key | `"ctrl-g"` | the one key that twyx takes from a pane. It opens command mode. |
| `normal` | bindings | none | keys that work without the prefix. Each needs `ctrl` or `alt`, or is `f1` to `f35`. |
| `command` | bindings | [the keys](/reference/keys/#command) | the keys after the prefix |
| `pane` | bindings | [the keys](/reference/keys/#pane) | pane mode |
| `tab` | bindings | [the keys](/reference/keys/#tab) | tab mode |
| `resize` | bindings | [the keys](/reference/keys/#resize) | resize mode |
| `move` | bindings | [the keys](/reference/keys/#move) | move mode |
| `floating` | bindings | [the keys](/reference/keys/#floating) | floating mode |
| `workspace` | bindings | [the keys](/reference/keys/#workspace) | workspace mode |
| `copy` | bindings | [the keys](/reference/keys/#copy) | copy mode. It takes only the commands that start with `copy-`. |

Each mode is a table of its own, such as `[keys.pane]`. In it, a key has the name of a [command](/reference/keys/#default-bindings), `"none"`, or a program to run in a new pane. `[keys.normal]` is empty by default, because shells and Neovim use `alt` and `ctrl` chords.

```toml
[keys]
prefix = "ctrl-a"

[keys.command]
g = { run = "lazygit", place = "float" }

[keys.pane]
v = "split-right"
s = "none"
```

[Change a key](/reference/keys/#change-a-key) has the names of keys and the rules.

## `[theme]`

The TUI draws its chrome on your terminal's own background and text colours. It mixes its greys from them. The desktop app uses its own light and dark paper.

| Key | Type | Default | What it does |
|---|---|---|---|
| `variant` | `"auto"`, `"light"` or `"dark"` | `"auto"` | light or dark colours. With `"auto"`, the TUI reads the background of your terminal, and the desktop app follows the system. |
| `accent` | colour, `"#rrggbb"` | the blue of the variant | the colour of the focused frame, the selection, the mode and the text that a search matches |

The variant sets the accent and the colours of agent states. `auto` asks the terminal for its background colour. A terminal that does not answer gets `dark`.

The TUI follows your terminal when it switches between light and dark. A terminal that reports the switch (mode 2031, as Ghostty and kitty do) is asked for its colours again at once; any other terminal is asked again when its window gets the focus back, at most every two seconds. The chrome takes the new colours, and so do the programs in the panes: a program that asks for the background, such as Neovim choosing its `background`, gets the new one, and one that asked to hear of switches hears of this one.

```toml
[theme]
variant = "light"
accent = "#c8401c"
```

## `[history]`

Each pane keeps its screen and scrollback on disk, so they survive a crash, a power loss and a host restart. A shell pane whose process is gone, after a restart or a crash, starts again by itself with its history above, in the directory the shell was last in. twyx learns that directory from OSC 7 when the shell sends it, and on Linux from the system. A command pane that ended shows its history, and "Run again" puts it above the new run; an agent pane keeps its offer to resume the agent, and with [`[agents] resume-after-restart`](#agents) it resumes by itself. Closing a pane deletes its history, and `twyx history purge` deletes all of it. The files are in `~/.local/state/twyx/history`, readable only by you.

A pane appends its output as it comes and rewrites its whole scrollback now and then: every ten seconds when the scrollback is small, and up to every five minutes when it is several megabytes, so a busy agent pane does not keep rewriting megabytes to disk.

| Key | Type | Default | What it does |
|---|---|---|---|
| `enabled` | boolean | `true` | keep the screen and the scrollback of each pane on disk |

`twyx pane new --no-history` turns history off for one pane.

## `[worktrees]`

`twyx worktree new <branch>` puts the new worktree next to the repository: `<repo parent>/<repo name>.worktrees/<branch>`.

| Key | Type | Default | What it does |
|---|---|---|---|
| `location` | path | `"{parent}/{repo}.worktrees/{branch}"` | where a new worktree goes |
| `branch-prefix` | string | none | text that the branch of each new task starts with, such as `"me/"` |

The path starts with `/`, `~/` or `{parent}`, and must contain `{branch}`. `{parent}` is the directory that holds the main worktree. `{repo}` is the main worktree's directory name.

```toml
[worktrees]
location = "~/worktrees/{repo}/{branch}"
```

## `[agents]`

| Key | Type | Default | What it does |
|---|---|---|---|
| `default` | agent kind | none | the agent that an agent pane starts: `"claude"`, `"pi"`, `"opencode"`, `"codex"`, `"cursor"`, or the name of a [rule file](/reference/agent-rules/). Without it, an agent pane runs your shell. |
| `resume-after-restart` | boolean | `false` | after a restart of the computer, resume the agent sessions without a question |

A recipe pane with `agent = true` starts the default agent.

```toml
[agents]
default = "claude"
resume-after-restart = true
```

An agent pane whose process is gone after a reboot offers to resume its agent session: `ctrl-g p e` resumes the focused pane's, or all of the workspace's. With `resume-after-restart = true`, they resume by themselves when the daemon starts: after the shells, two at a time, the workspace you were in first. The next starts when one of those reaches its prompt, or after ten seconds. Only an agent session whose kind can resume and whose integration reported its session ID can resume.

An agent resumes in the directory it last ran in, as twyx saw it, not the one its pane started in. When a resumed agent exits, your shell takes its place in that directory, with the agent's output above; the pane does not stay a dead command.

A [rule file](/reference/agent-rules/) in `~/.config/twyx/agents/<kind>.toml` adds an agent kind or replaces a built-in one. Its `headless` key is an argv with `{prompt}` in one argument that runs one task and exits, such as `["codex", "exec", "{prompt}"]`. A loop step uses it when the kind has no integration installed and does not report its own state: the step ends when the process exits. `reports_state = true` says that the CLI reports its state itself, with the terminal sequence OSC 7501. Claude Code, Codex and Pi do.

## `[notifications]`

Each kind of inbox item can be `off` (no inbox item), `inbox` (an inbox item only), `notify` (an inbox item and a notification) or `sound` (a notification with a sound).

| Key | Type | Default | What it does |
|---|---|---|---|
| `needs-approval` | `"off"`, `"inbox"`, `"notify"` or `"sound"` | `"sound"` | an agent waits for your approval |
| `turn-finished` | `"off"`, `"inbox"`, `"notify"` or `"sound"` | `"notify"` | an agent finished its turn |
| `failed` | `"off"`, `"inbox"`, `"notify"` or `"sound"` | `"notify"` | an agent stopped with an error |
| `check-ended` | `"off"`, `"inbox"`, `"notify"` or `"sound"` | `"notify"` | a check ended |
| `loop` | `"inbox"`, `"notify"` or `"sound"` | `"notify"` | a loop stopped. It cannot be off. |
| `landing` | `"off"`, `"inbox"`, `"notify"` or `"sound"` | `"notify"` | the state of a landing changed |
| `review` | `"off"`, `"inbox"`, `"notify"` or `"sound"` | `"notify"` | a review by an agent ended |
| `sound` | path | the sound of twyx | the sound file that the desktop app plays |
| `command` | shell command | none | runs [while you are away](#while-you-are-away) |
| `away-after` | integer, minutes | `5` | how long after your last input you count as away. `0`: always. |

No notification fires for a pane you can see in a focused client. When several clients are attached, the focused one notifies; when none is focused, the one you used last does. The TUI sends OSC 9 to Ghostty, iTerm2, WezTerm and kitty, and OSC 777 to foot and urxvt. Inside tmux it wraps OSC 9 in tmux's passthrough, which reaches your terminal only with `set -g allow-passthrough on`. With `sound`, the TUI also rings the bell.

```toml
[notifications]
turn-finished = "inbox"
```

### While you are away

`command` tells you about an inbox item when nobody is at a client, for example through a push service on your phone. It is off until you set it.

```toml
[notifications]
command = 'curl -fsS -d "$TWYX_ITEM_PROJECT: $TWYX_ITEM_KIND" ntfy.sh/your-topic'
away-after = 5
```

The daemon runs the command with `sh` when no client is attached, or when no client had a key, a click or a paste for `away-after` minutes. A client that is open and shows the pane does not stop it. With `away-after = 0` it runs each time. It runs for the kinds that are `notify` or `sound`, at most once a second, and at most once in 5 seconds for one pane.

The command gets the item in its environment. A variable with nothing to say is empty.

| Variable | Value |
|---|---|
| `TWYX_ITEM_KIND` | the kind, as in the table above: `needs-approval`, `turn-finished`, `failed`, `check-ended`, `loop`, `landing` or `review` |
| `TWYX_ITEM_PROJECT` | the project, or the workspace when there is no project |
| `TWYX_ITEM_WORKTREE` | the worktree |
| `TWYX_ITEM_AGENT` | the kind of the agent, such as `claude` |
| `TWYX_ITEM_MESSAGE` | what the agent, the check, the loop or the landing says |

- `TWYX_ITEM_MESSAGE` is text from the pane. It can hold private text. Anyone who knows the name of a topic on a public push service can read the topic, so the example does not send the message.
- Keep the variables in double quotes. twyx never puts their text into the command.
- A command that fails, or runs for more than 30 seconds, stops. The status bar and the daemon's log say so.
- Each [machine](#machine) runs the command of its own config, so it works while your own computer is off.

## `[bell]`

A bell from a pane with no agent session, as `printf '\a'` rings it, rings through the client that shows the pane's workspace, else through the one you used last, at most once a second. A notification a program sends with OSC 9 or OSC 777 goes out as an agent's does, to one client and never for a pane you can see (see [`[notifications]`](#notifications)), without a sound.

A bell or a notification from a pane you cannot see marks the pane with `♪` until you see it: its tab in the tab bar, and its row and the rows of its workspace, worktree and project in the sidebar. A pane counts as seen once it is in view in a focused client. An agent session's bell and notifications are the agent's: they move its state and its inbox item instead.

| Key | Type | Default | What it does |
|---|---|---|---|
| `audible` | boolean | `true` | the bell of a pane makes a sound, in your terminal or with the system bell in the desktop app |

With `false`, a bell still marks the pane.

```toml
[bell]
audible = false
```

## `[clipboard]`

A program in a pane can set your clipboard with the OSC 52 escape sequence. No pane can read it.

| Key | Type | Default | What it does |
|---|---|---|---|
| `osc52` | `"focused"`, `"allow"` or `"deny"` | `"focused"` | which panes can set the clipboard: the one with the focus, any, or none |
| `native` | boolean | `true` | a TUI on this machine also copies with the tool of the system |

```toml
[clipboard]
osc52 = "deny"
```

The TUI puts what you copy, a mouse selection, a copy-mode yank or a pane's OSC 52 request, on the clipboard through your terminal with OSC 52, which works over SSH. Some terminals ignore OSC 52, such as Terminal.app and those built on VTE, such as GNOME Terminal. So when the TUI runs on your own machine, with no `SSH_CONNECTION` or `SSH_TTY` in its environment, it also hands the text to the system's own tool: `pbcopy` on macOS, `wl-copy` when `WAYLAND_DISPLAY` is set, else `xclip` or `xsel` when `DISPLAY` is set. A tool that is not installed is skipped. The desktop app always uses the system clipboard.

With `native = false`, the TUI copies with OSC 52 only.

```toml
[clipboard]
native = false
```

## `[mouse]`

The wheel scrolls the pane under the pointer. See [keys](/reference/keys/#the-mouse).

| Key | Type | Default | What it does |
|---|---|---|---|
| `scroll-lines` | integer, 1 to 100 | `3` | the lines that one notch of the wheel scrolls. A trackpad in the desktop app follows your fingers instead. |

A program on the alternate screen gets that many arrow keys a notch. A program that asked for the mouse gets the wheel itself, a notch at a time.

```toml
[mouse]
scroll-lines = 5
```

## `[terminal]`

Settings for new panes. A change applies to the next pane that starts, a pane that runs again included; a pane that runs keeps what it started with.

| Key | Type | Default | What it does |
|---|---|---|---|
| `scrollback-lines` | integer, 0 to 100000 | `10000` | the lines of history that a pane keeps above its screen |
| `shell` | program | `$SHELL` of the daemon | the shell that a shell pane runs: a path, or a name on `PATH`, without arguments |

A pane needs about a kilobyte of memory for each line of scrollback, and up to two kilobytes at 250 columns. 100000 lines take from 120 to 200 MiB a pane. A pane wider than about 250 columns keeps fewer lines than `scrollback-lines`, within the same memory. All panes together keep at most 2 GiB: a new pane that does not fit under that gets half of what is left. On macOS the shell starts as a login shell, the configured one too. A configured shell is the pane's `SHELL` as well.

```toml
[terminal]
scrollback-lines = 50000
shell = "/opt/homebrew/bin/fish"
```

## A pane's environment

A pane's process starts with the environment of the daemon, which has the environment of the `twyx` that started it, and these variables over it:

| Variable | Value |
|---|---|
| `TERM` | `xterm-256color` |
| `COLORTERM` | `truecolor` |
| `TERM_PROGRAM` | `twyx` |
| `TERM_PROGRAM_VERSION` | the version of twyx, such as `0.5.1` |
| `TWYX_PANE_ID` | the pane's id |
| `TWYX_SOCKET` | the daemon's socket |
| `TWYX_PORT` | the first of the worktree's ten ports; a pane outside a worktree has none |

### Ports

Each worktree has ten ports, which it keeps until it is removed. `TWYX_PORT` holds the first, so a project can use `TWYX_PORT`, `TWYX_PORT + 1` and so on for its servers, and the servers of two worktrees do not clash. The panes, the setup commands and the checks of a worktree all get it. The ports lie between 21000 and 30999, below those macOS and Linux give out by themselves. When twyx gives a worktree its ports, it skips a range in which a program already listens. `twyx ls` shows the ports of each worktree, and the status bar shows those of the worktree under the cursor in workspace mode.

twyx only picks the numbers. Your project's config has to read the variable, such as `port: Number(process.env.TWYX_PORT ?? 3000)` for a dev server.

### What a pane does not inherit

A program in a pane runs in twyx, not in the terminal that started the daemon, so a pane does not inherit the variables by which a terminal, a multiplexer or an agent CLI names itself: `TERM_SESSION_ID`, `COLORFGBG`, `ITERM_SESSION_ID`, `ITERM_PROFILE`, `LC_TERMINAL`, `LC_TERMINAL_VERSION`, `KITTY_WINDOW_ID`, `KITTY_PID`, `KITTY_PUBLIC_KEY`, `KITTY_LISTEN_ON`, `KITTY_INSTALLATION_DIR`, `VTE_VERSION`, `GNOME_TERMINAL_SCREEN`, `GNOME_TERMINAL_SERVICE`, `TILIX_ID`, `TERMINATOR_UUID`, `WT_SESSION`, `WT_PROFILE_ID`, `TERMINAL_EMULATOR`, `XTERM_VERSION`, `TMUX`, `TMUX_PANE`, `STY`, `ZELLIJ`, `ZELLIJ_SESSION_NAME`, `ZELLIJ_PANE_ID`, `CLAUDECODE`, `CLAUDE_CODE_ENTRYPOINT`, `CLAUDE_CODE_SESSION_ID`, `CLAUDE_CODE_CHILD_SESSION`, `CODEX_THREAD_ID`, the `TWYX_PORT` of another worktree, and every variable that starts with `GHOSTTY_`, `WEZTERM_`, `ALACRITTY_` or `KONSOLE_`. A recipe pane's `env` can still set any of them.

On macOS, a shell pane starts your shell, or the one [`[terminal] shell`](#terminal) names, as a login shell, as Terminal.app, iTerm2 and Ghostty do, so `~/.zprofile` and `~/.bash_profile` run in each pane. On Linux it starts an interactive shell that is not a login shell, as most Linux terminals do.

On Linux with a systemd user manager, the daemon runs as a systemd unit, which starts with the user manager's environment. Of the `twyx` that started it, the daemon keeps `PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `LANG`, `LANGUAGE`, every `LC_` variable, `TZ`, `TMPDIR`, the `XDG_` directories, `XDG_CURRENT_DESKTOP`, `XDG_SESSION_TYPE`, `SSH_AUTH_SOCK`, `DISPLAY`, `WAYLAND_DISPLAY`, `XAUTHORITY`, `DBUS_SESSION_BUS_ADDRESS`, `BROWSER`, `EDITOR`, `VISUAL`, `PAGER`, `TERMINFO_DIRS`, `SSL_CERT_FILE`, `SSL_CERT_DIR` and the proxy variables, such as `https_proxy`. A proxy URL with a password in it stays out, as the values pass on a command line that other users can read. Set any other variable in your shell's startup file. The daemon keeps these values until it stops, so after you log in again, a new pane still has the `SSH_AUTH_SOCK` of the session that started the daemon; see [Over SSH](/remote/ssh/#keep-the-ssh-agent).

## `[[check]]`

A check is a command whose result twyx ties to the source it ran on. Your checks in `config.toml` apply to every worktree. A repository can add its own in `.twyx/checks.toml`, with the same table. Repository checks run only after you trust that file as it is; a change to the file asks again. A repository check with the name of one of yours does not show.

| Key | Type | Default | What it does |
|---|---|---|---|
| `name` | string | required | the name you run it by |
| `command` | shell command | required | what `/bin/sh -c` runs in the directory of the worktree |
| `timeout` | integer, seconds | none | twyx stops the check after this time |
| `land` | boolean | `false` | a [landing](#landing) needs this check to pass |

```toml
[[check]]
name = "test"
command = "cargo test"
timeout = 900
```

Each run has a pane that is in no tab until you open it. `ctrl-g e` lists the checks: `enter` runs one, `o` shows its pane, `x` cancels it. From a shell, `twyx check list`, `twyx check run <name>`, `twyx check status [<name>]` and `twyx check trust` do the same; `twyx check run` waits and exits non-zero unless the check passes.

twyx takes the source key, the Git tree of the tracked files and the untracked files that are not ignored, before the run and after it. The result is:

- `pass`: the command exited 0 and the source key did not change.
- `fail`: the command exited with another code or a signal, and the source key did not change.
- `inconclusive`: the source changed during the run.
- `timed out`: the run passed its timeout; twyx killed its whole process group.
- `cancelled`: you stopped the run, or closed its pane.

A pass or a fail shows as `stale` once the source changes after it. A result keeps the exit code and the last 20 lines of output. A pass is evidence, not proof: the command exited 0 on that source.

## `[[machine]]`

A machine that you reach over SSH and that runs twyx too. The clients on this machine show its workspaces, agents and inbox beside their own. See [Over SSH](/remote/machines/).

| Key | Type | Default | What it does |
|---|---|---|---|
| `host` | string | required | a host as `ssh` takes it: a name from `~/.ssh/config`, a hostname, or `user@hostname` |
| `name` | string | required | what twyx calls the machine: one word without a `:` |

```toml
[[machine]]
name = "workbox"
host = "me@workbox.example.com"
```

`twyx machine add <host>` tests the connection and writes the table. Without `--name`, the name is the hostname.

## `[landing]`

Landing gets a worktree's branch into its base branch. `ctrl-g L` opens the landing view. It shows what stops the merge: uncommitted changes, unreviewed hunks, checks, conflicts, and the CI, reviews and comments of a watched pull request. The sidebar shows the state as a word: `ci running`, `ci failed`, `conflict`, `changes asked`, `ready` or `merged`.

| Key | Type | Default | What it does |
|---|---|---|---|
| `method` | `"squash"`, `"merge"` or `"rebase"` | `"squash"` | how the branch gets into the base: one commit, a merge commit, or each commit again on the base |

```toml
[landing]
method = "merge"

[[check]]
name = "test"
command = "cargo test"
land = true
```

`m` merges. twyx lists what is not in order and asks first.

- With an open pull request, twyx runs `gh pr merge --match-head-commit` in a pane. GitHub's rules decide.
- Without one, twyx merges the base into the branch and runs the checks with `land = true` on the result. Then it moves the base to that exact tree. When a check fails or the merge conflicts, the base does not move. One branch of a project lands at a time. After the landing, twyx offers to push the base.

twyx reads GitHub only for a pull request you watch: one you open from twyx, or one you choose with `w`. It reads with `gh`, once a minute while CI runs and every five minutes otherwise. It stops when the pull request merges or closes.

`f` puts the failed jobs or the files in conflict into the prompt of the worktree's agent. `c` does the same with the open review comments, and `enter` with one comment. twyx shows you the text first, because anyone can comment on a public pull request. You send the prompt.

`u` fixes until ready. An agent gets each failure in a fresh step, up to the cap you set. twyx pushes the branch after a step whose `land` checks pass, and never forces a push. The loop waits as `waiting for ci`, and ends when the branch is ready. You merge.
