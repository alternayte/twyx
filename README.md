# twyx

A developer workspace: a terminal multiplexer and a native desktop app over one
persistent local daemon.

twyx runs Neovim, shells and agent CLIs unmodified, locally or over SSH. It needs
no account, no cloud, no model and no credentials.

Status: early. Version 0.1.0 is the first release.
The terminal client works. The desktop client is in early use. [docs/parity.md](docs/parity.md) lists what each client does.

![twyx with Claude Code at work in a task worktree, Neovim on the file it changes, a test pane, and the sidebar with each agent's state](docs/images/workspace.png)

## Install

Install the latest release on macOS or Linux, on arm64 or x86_64:

```sh
curl -fsSL https://raw.githubusercontent.com/alternayte/twyx/main/install.sh | sh
```

This puts `twyx` and the desktop app, `twyx-desktop`, in `~/.local/bin`. Keep the two in the same directory: the desktop app starts the daemon from the `twyx` next to it. Set `TWYX_INSTALL_DIR` to use another directory, and `TWYX_VERSION` (for example `v0.1.0`) to install one release. You need Git 2.34 or later on PATH. Review uses `git apply --cached --3way`, which older Git refuses. On Linux, the desktop app also needs a Vulkan driver, fontconfig, libxkbcommon, libxkbcommon-x11 and libwayland-client.

To update, run the same command again. Then run `twyx daemon stop`. Your panes keep running, and the next `twyx` starts the new daemon, which adopts them.

### Build from source

You need these on PATH:

- Rust through rustup. The repository pins the toolchain, and rustup installs it on the first build.
- Zig 0.17. The terminal engine builds with it.

```sh
git clone https://github.com/alternayte/twyx.git
cd twyx
cargo install --locked --path crates/twyx
cargo install --locked --path crates/twyx-desktop
```

This puts `twyx` and `twyx-desktop` in `~/.cargo/bin`. Install both from the same source: the daemon and the desktop app must be the same build.

## Start

Run `twyx` in your terminal. It starts the daemon when none runs, and it attaches the TUI. In a Git repository it shows that repository's workspace. Elsewhere it shows the workspace you used last. Inside a twyx pane, `twyx` alone refuses, as the pane is already in twyx: use the prefix keys there, or a command such as `twyx open <path>`. `twyx --nested` attaches a client inside the pane anyway.

Run `twyx-desktop` to open the desktop app. It attaches to the same daemon, so it shows the same panes. Like `twyx`, it shows the workspace of the repository it starts in.

The prefix is `ctrl-g`. Every other key goes to the focused pane.

- `ctrl-g n` splits the pane. `ctrl-g x` closes it.
- `ctrl-g h`, `j`, `k`, `l` move the focus.
- `ctrl-g t` then `n` opens a new tab. `ctrl-g 1` to `9` go to a tab.
- `ctrl-g :` opens the palette, which finds panes and commands.
- `ctrl-g ?` shows every key, by mode. It reads your own bindings.
- `ctrl-g d` detaches. The panes keep running. Run `twyx` again to attach.
- `twyx attach <name>` attaches this terminal to a workspace by workspace name, project name, worktree, branch or path. Other clients stay where they are.
- `ctrl-g ctrl-g` sends `ctrl-g` to the pane.

[docs/keys.md](docs/keys.md) lists every key and tells you how to change them.

## Projects and worktrees

A workspace is the tabs of one Git worktree or one plain directory. twyx starts in a default workspace at your home directory.

- `twyx open <path>` opens the project that the path is in and attaches this terminal to its workspace. A Markdown file also opens as a document. If the workspace is already open, it attaches to it. In a twyx pane, it shows the workspace in the client that last had input.
- `ctrl-g w o`, the palette's `open project`, or the desktop sidebar's `open project` row asks for a directory and opens it as a project. `tab` completes the directory.
- `ctrl-g b` shows or hides the sidebar: projects, worktrees, workspaces and their panes. In a terminal of 140 columns or more it opens by itself when an agent runs.
- `ctrl-g s` opens the workspace switcher.
- `ctrl-g w` opens workspace mode. In it, `n` makes a worktree and `x` removes one.
- `twyx ls` lists projects, worktrees and workspaces, with the branch and dirty state.
- `twyx worktree new <branch>` makes a worktree. `twyx worktree rm <branch>` removes one. Before it removes anything, it shows the changes and commits that you lose and the panes that it ends.
- `twyx recipe list` lists the recipes. `twyx recipe run <name>` opens the tabs and panes of a recipe.

Every command takes `--help`. Every command except `twyx attach` takes `--json`.

## Agents and the inbox

twyx knows Claude Code, Codex, Cursor CLI, OpenCode and Pi. Claude Code, Codex and Pi tell twyx their state themselves, with no setup, and the inbox shows what they ask. For the others, twyx reads the state from the screen, and from their hooks when you install the integration that twyx offers on the first run. The integration also reports the session to resume. The sidebar, the tabs and the status bar mark each agent: `●` working, `!` needs you, `✓` done, `○` idle, `✗` failed.

- `twyx task new --agent claude --prompt "..."` makes a worktree on a new branch and starts the agent there with the prompt. `ctrl-g w t` does the same from the TUI.
- `twyx task new --issue 42` starts from a GitHub issue: its title names the branch, its text is the prompt, and the task's pull request closes it. `--pr 57` puts a pull request's branch in a new worktree and watches it. The form takes both in its `from` field, and lists the open ones. They need `gh`.
- Each worktree has ten ports of its own. `TWYX_PORT` holds the first, so [the servers of parallel tasks do not clash](docs/config.md#ports).
- `ctrl-g i` opens the inbox: the agents that need you, finished turns, failed panes and check results. `twyx inbox` lists it.
- twyx notifies you through your terminal when an agent needs you, except for a pane you can see.
- While you are away, twyx can run a command of yours for each inbox item, such as one that sends a push message to your phone. See [docs/config.md](docs/config.md#while-you-are-away).
- An agent that a pane's agent starts as a tool, such as `claude -p` or `codex exec`, reports nothing for the pane: the pane keeps its own agent's state and session.

![The inbox over a workspace: a failed check, a passed check, an agent that needs approval and an idle agent](docs/images/inbox.png)

## Review and ship

`ctrl-g v` opens the review of the worktree: every change since the branch left its base, file by file and hunk by hunk. Mark hunks reviewed, leave notes on lines, and send the notes to an agent as one paste. Then stage, commit, push and open a pull request from the same view. Commit hooks and pushes run in a pane you can watch.

![The review view: a note on a hunk, one file reviewed, and the diff side by side](docs/images/review.png)

`g` starts an agent of the kind you choose that reviews the changes, for example Codex on what Claude Code wrote. Its findings show as proposed notes under its name. `y` keeps one, `e` edits it and `d` dismisses it, and only what you keep goes to the working agent. [docs/keys.md](docs/keys.md#review-view) has the keys.

`twyx review status` prints the review state, and `twyx review stage|commit|push|pr` ship from a shell.

## Landing

`ctrl-g L` shows what stands between a branch and its base: uncommitted changes, unreviewed hunks, checks, conflicts, and the CI and reviews of a pull request you watch. `m` merges, with a pull request through `gh` or with no forge at all. `f` sends a failure to the worktree's agent, and `u` lets an agent fix the branch until it is ready. [docs/config.md](docs/config.md#landing) has the details.

## Checks

A check is a command, such as your tests, whose result twyx ties to the exact files it ran on. Add checks to `config.toml`, or to `.twyx/checks.toml` in a repository, which runs only after you trust it. `ctrl-g e` lists them and runs one. A result turns `stale` when the files change after it. [docs/config.md](docs/config.md) has the details.

## Automation

The daemon takes JSON requests on its socket, and `twyx events` streams changes. [docs/api.md](docs/api.md) documents the API with examples. `twyx skill` prints a skill file that teaches an agent to drive twyx.

## Configure

twyx reads `~/.config/twyx/config.toml`. A missing file means the defaults. [docs/config.md](docs/config.md) lists every setting.

## Over SSH

Install twyx on the other machine. Then use one of these:

- Run `twyx machine add <host>` here. The workspaces, agents and inbox of that machine then show in your own TUI and desktop app, beside those of this one.
- Run `twyx` there, in an SSH session.

[docs/ssh.md](docs/ssh.md) describes both. It also tells you how to keep panes after you log out and how to copy to your local clipboard.

## When something is wrong

- `twyx doctor` prints what your terminal supports.
- `twyx daemon status` tells you if the daemon runs, and where its log is.
- `twyx daemon log` prints the end of the daemon's log, and `twyx daemon log --pane ID` the log of one pane's holder. The logs are in `~/.local/state/twyx/logs`; each is moved aside to a `.1` file past 2 MiB.
- `twyx daemon stop` stops the daemon and returns once it has exited. The panes keep running, and the next `twyx` starts a new daemon. A `twyx` that is still open starts one at once.
- The daemon keeps its database and pane history in `~/.local/state/twyx`.
- Only one daemon runs at a time. When several terminal tabs start `twyx` at once, as after a reboot, they all attach to the same daemon.

Licence: MIT.
