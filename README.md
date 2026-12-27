# twyx

A developer workspace: a terminal multiplexer and a native desktop app over one
persistent local daemon.

twyx runs Neovim, shells and agent CLIs unmodified, locally or over SSH. It needs
no account, no cloud, no model and no credentials.

**[Read the docs](https://twyx-docs.pages.dev)**: [quick start](https://twyx-docs.pages.dev/start/quick-start/), [from tmux or Zellij](https://twyx-docs.pages.dev/start/from-tmux-or-zellij/), [keys](https://twyx-docs.pages.dev/reference/keys/), [config](https://twyx-docs.pages.dev/reference/config/), [API](https://twyx-docs.pages.dev/automate/api/).

![twyx with an agent at work in a worktree, Neovim on the file it changes, a test pane, and the sidebar with each agent's state](site/src/assets/shots/workspace.dark.png)

- **Work that stays.** Each pane has its own process. It survives a closed terminal, a lost connection and a restart of the daemon.
- **A place for each branch.** Each Git worktree has its own tabs, panes and ports.
- **An inbox.** It lists the agents that need you, with their question.
- **A review.** Read each hunk, send notes to the agent, and see only what is new the next time.
- **Landing.** The base branch only gets the files that your checks passed on, with or without a pull request.
- **Loops.** An agent works through a plan in fresh sessions, up to a cap that you set.
- **Machines.** One client shows this computer and the ones that you reach over SSH.

## Install

On macOS or Linux, on arm64 or x86_64, with Git 2.38 or later:

```sh
curl -fsSL https://raw.githubusercontent.com/alternayte/twyx/main/install.sh | sh
```

This puts `twyx` and `twyx-desktop` in `~/.local/bin`. [The install page](https://twyx-docs.pages.dev/start/install/) has the options, the packages that the desktop app needs on Linux, and how to update and remove twyx.

To build from source, you need Rust through rustup, and Zig 0.17:

```sh
git clone https://github.com/alternayte/twyx.git
cd twyx
cargo install --locked --path crates/twyx
cargo install --locked --path crates/twyx-desktop
```

## Start

Run `twyx` in a repository. The prefix is `ctrl-g`; every other key goes to the focused pane. `ctrl-g ?` shows every key, and `ctrl-g d` detaches while the panes keep running.

## Work on twyx

- `just check` is the gate: format, lints, tests and licences. `just` lists the other recipes.
- `just docs-dev` shows the docs site, which is in `site/`. `just docs-shots` takes its pictures again.
- [docs/conformance.md](docs/conformance.md) lists what the terminal tests cover.

Licence: MIT.
