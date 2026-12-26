# twyx

## What this is
twyx is a developer workspace: a terminal multiplexer TUI and a native GPUI desktop app, both clients of one persistent per-user daemon that owns panes, worktrees, agents and review.
It runs Neovim, shells and agent CLIs unmodified, locally or over SSH, with no account and no AI requirement.

## Run
- `cargo run -p twyx --bin twyx` starts the TUI and starts the daemon when none answers.
- `cargo run -p twyx-desktop` starts the desktop client.
- `cargo run -p twyx --bin twyx -- --help` lists the daemon and pane subcommands.

## Test
- `just test` runs the full suite. `just conformance` runs the conformance cases alone.
- `just conformance-agents` runs real agent CLIs with this machine's sign-in. Never in CI.
- `just bench` measures twyx against Zellij and Herdr when they are on PATH.
- The Neovim conformance tests need Neovim 0.11 or later on PATH.

## Release
- To release, bump `version` in the root Cargo.toml in a `chore(release): X.Y.Z` commit and add the notes as `docs/releases/X.Y.Z.md`.
- When that commit reaches main, the Release workflow builds it, tags it `vX.Y.Z` and publishes the release with those notes. It does nothing for a version that is already tagged.
- Pushing a tag `vX.Y.Z` by hand releases that tag the same way.

## Stack rules
- Rust stable in one Cargo workspace, not Go.
- The terminal engine is libghostty-vt through libghostty-rs. Only twyx-holder touches the PTY and the engine.
- The desktop client uses GPUI. TUI chrome uses Ratatui and Crossterm; pane cells go only through the twyx emitter.
- Storage is SQLite, and only the daemon opens it. No Postgres.
- twyx ships as local binaries for macOS and Linux. No Kubernetes.
- Git runs only as the Git CLI in a subprocess, never through a Git library.
- The licence is MIT. Reading the source of Herdr, muxel, ThinkTerm and Zed is allowed; copying or adapting their code line by line is not. muxel, ThinkTerm and Zed are GPL or AGPL. Herdr is Apache-2.0, so copied code would bring its licence and notices into twyx.

## Domain words
- daemon: the one per-user twyx process that owns layouts, workspaces, agents, review, checks, the API and the database. Avoid: coordinator, mux server.
- holder: the per-pane process that owns one PTY, its terminal engine, input encoders and scrollback. Avoid: shim, PTY host.
- client: the TUI or the desktop app, attached to the daemon. Avoid: frontend, viewer.
- pane: one process tree on one PTY, run by one holder. Avoid: window, tile.
- project: one Git repository or one plain directory that twyx opens. Avoid: folder.
- worktree: one Git worktree of a project, the main one or a linked one. Avoid: checkout, clone.
- workspace: the tabs for exactly one worktree or plain directory. Avoid: mux session, layout.
- size lease: the right of one client to set the pane sizes of one tab. Avoid: input owner, resize owner.
- prefix: the one key twyx takes from a pane; it opens command mode. Avoid: leader, hotkey.
- agent session: one run of a known agent CLI in a pane. Avoid: agent run, conversation.
- inbox: the list of agent sessions and panes that need the user. Avoid: attention queue, attention item.
- review state: the per-worktree record of reviewed changes, kept as a review index and a ref. Avoid: checkpoint.
- base: the merge-base of HEAD and the base branch, where review starts. Avoid: fork point, parent.
- check: a configured command whose result is tied to a source key. Avoid: verification, verification run.
- source key: the Git tree ID of a worktree's tracked files and non-ignored untracked files. Avoid: source state, state hash.
- recipe: a TOML file that opens tabs, layouts, commands and worktrees. Avoid: template, layout file.
- loop: a series of steps of one agent CLI that the daemon runs until the agent reports done, a step is blocked, or the step cap is reached. Avoid: pipeline, chain, run.
- step: one fresh agent session in a loop, which ends with one outcome from twyx step done. Avoid: iteration, turn.
- gate check: a check that a loop needs to pass on the current source key before it acts on continue, approve or done. Avoid: gate, verification.
- landing: getting a worktree's branch into its base branch and then removing the worktree. Avoid: ship, delivery.
- machine: a computer with its own twyx daemon, which a client reaches locally or over SSH. Avoid: host, server, remote.
