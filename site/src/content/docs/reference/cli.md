---
title: "Command line"
description: "Each twyx command with its arguments and options, from the program itself."
sidebar:
  order: 1
filter: "worktree, --json, wait"
---

This page comes from the definitions behind `twyx --help`. A test compares the two.

- `twyx` with no command attaches this terminal. In a Git repository it shows its workspace, elsewhere the one you used last.
- Each command that needs the daemon starts it when none runs.
- `-h` and `--help` work on each command.
- A command exits with `0` when it worked, with `1` when it failed, and with `2` for a wrong option. The reason is on the standard error output.
- `--json` prints the result of the API method behind the command. [The JSON API](/automate/api/#methods) lists the fields of each one.
- `twyx --version` prints the version.
- `twyx --nested` attaches even in a twyx pane.

## twyx daemon

Start, stop and inspect the daemon.

### twyx daemon run

Run the daemon in the foreground.

```sh
twyx daemon run
```

### twyx daemon start

Start the daemon in the background.

```sh
twyx daemon start [OPTIONS]
```

`--json` prints the result as JSON.

### twyx daemon connect

Join standard input and output to the daemon, which starts when none runs: how a client on another machine reaches it over SSH.

```sh
twyx daemon connect
```

### twyx daemon stop

Stop the daemon. Panes keep running.

```sh
twyx daemon stop [OPTIONS]
```

`--json` prints the result as JSON.

### twyx daemon status

Report whether the daemon runs, and any holders too old to adopt.

```sh
twyx daemon status [OPTIONS]
```

`--json` prints the result as JSON.

### twyx daemon kill-legacy

End the holders too old for this daemon to adopt, with their panes.

```sh
twyx daemon kill-legacy [OPTIONS]
```

`--json` prints the result as JSON.

### twyx daemon log

Print the end of the daemon's log, or of one pane's holder.

```sh
twyx daemon log [OPTIONS]
```

| Argument | Meaning |
|---|---|
| `--pane <PANE>` | The pane whose holder log to print. |
| `--lines <LINES>` | How many lines from the end. Default: `50`. |

## twyx pane

Work with panes.

### twyx pane new

Start a pane. Run inside a pane, it goes beside that pane, in its tab; elsewhere, beside the focused pane of the tab the user last looked at.

```sh
twyx pane new [OPTIONS] [ARGV]...
```

| Argument | Meaning |
|---|---|
| `--cwd <CWD>` | Directory the command starts in. |
| `--place <PLACE>` | Where the pane goes, next to the pane it goes beside. One of `right`, `down`, `stack`, `float`, `tab`. Default: `right`. |
| `--beside <PANE>` | The pane it goes beside, in that pane's tab. No client changes tab or focus for it. Inside a pane, the default is that pane. |
| `--no-history` | Keep no history of this pane on disk. |
| `--json` | Print the result as JSON. |
| `<ARGV>` | The command and its arguments. The login shell when empty. |

### twyx pane list

List the panes.

```sh
twyx pane list [OPTIONS]
```

`--json` prints the result as JSON.

### twyx pane kill

Kill a pane's process.

```sh
twyx pane kill [OPTIONS] <PANE>
```

| Argument | Meaning |
|---|---|
| `<PANE>` | The pane to kill. |
| `--json` | Print the result as JSON. |

### twyx pane focus

Show a pane in the client that last had input.

```sh
twyx pane focus [OPTIONS] <PANE>
```

| Argument | Meaning |
|---|---|
| `<PANE>` | The pane's id, as `twyx pane list` shows it. |
| `--json` | Print the result as JSON. |

### twyx pane send

Type text and keys into a pane, through the same queue as a client's keys.

```sh
twyx pane send [OPTIONS] <PANE>
```

| Argument | Meaning |
|---|---|
| `<PANE>` | The pane's id, as `twyx pane list` shows it. |
| `--text <TEXT>` | Text to type. |
| `--paste` | Send the text as one paste instead of typing it. |
| `--key <KEYS>` | A key to press after the text, such as enter or ctrl-c. Repeat it for more keys. |
| `--json` | Print the result as JSON. |

### twyx pane read

Print a pane's text: its screen, or the last lines of its history and screen. A line the pane wrapped prints as one line.

```sh
twyx pane read [OPTIONS] <PANE>
```

| Argument | Meaning |
|---|---|
| `<PANE>` | The pane to read; `twyx pane list` gives the IDs. |
| `--lines <N>` | The last N lines, counted up from the last line with text. |
| `--scrollback` | The whole history and the screen. |
| `--ansi` | Keep colours and styles as escape sequences. |
| `--json` | Print the result as JSON. |

### twyx pane wait

Wait until a line of a pane matches a regular expression, and print that line, or until the agent in it reaches a state. Exits non-zero when the time is up or the pane ends first.

```sh
twyx pane wait [OPTIONS] <PANE>
```

| Argument | Meaning |
|---|---|
| `<PANE>` | The pane to watch. |
| `--text <TEXT>` | The regular expression a line must match. |
| `--state <STATE>` | The agent state to wait for. A state the agent is in already counts. One of `working`, `awaiting-approval`, `awaiting-prompt`. |
| `--timeout <SECONDS>` | Seconds to wait. Default: `30`. |
| `--lines <N>` | How many of the last lines, the screen and the history above it, to look at. Default: `100`. |
| `--json` | Print the result as JSON. |

## twyx tab

Work with the tabs of the current directory's workspace.

### twyx tab list

List the tabs.

```sh
twyx tab list [OPTIONS]
```

`--json` prints the result as JSON.

### twyx tab select

Show a tab in the client that last had input.

```sh
twyx tab select [OPTIONS] <TAB>
```

| Argument | Meaning |
|---|---|
| `<TAB>` | The tab's id, as `twyx tab list` shows it. |
| `--json` | Print the result as JSON. |

## twyx events

Print the daemon's events as JSON lines until it stops.

```sh
twyx events [OPTIONS]
```

| Argument | Meaning |
|---|---|
| `--kind <KINDS>` | An event kind to print: agent, pane, workspace, overview, inbox, check, ship or loop. Every kind when left out. |
| `--json` | The output is JSON lines already; this is accepted for uniformity. |

## twyx attach

Attach this terminal to a workspace; the active one when left out.

```sh
twyx attach [TARGET]
```

| Argument | Meaning |
|---|---|
| `<TARGET>` | A workspace id or name, a project name, a worktree name or branch, or a path; `<machine>:<name>` on another machine. |

## twyx machine

Show the workspaces and agents of other machines, over SSH.

### twyx machine add

Connect to a machine over SSH and add it to the config, so that the clients show it.

```sh
twyx machine add [OPTIONS] <HOST>
```

| Argument | Meaning |
|---|---|
| `<HOST>` | What ssh takes: a host, user@host, or a name from your SSH config. |
| `--name <NAME>` | What the clients call it; the host's name when left out. |
| `--json` | Print the result as JSON. |

## twyx open

Open the project a path is in and show its workspace: outside twyx, attach this terminal to it; inside a pane, show it in the client that last had input.

```sh
twyx open [OPTIONS] [PATH]
```

| Argument | Meaning |
|---|---|
| `<PATH>` | A path in a repository, or a plain directory. A Markdown file also shows as a document. Default: `.`. |
| `--no-switch` | Only record it; switch no client and attach nothing. |
| `--json` | Print the result as JSON. |

## twyx ls

List projects, worktrees and workspaces, with branch and dirty state.

```sh
twyx ls [OPTIONS]
```

`--json` prints the result as JSON.

## twyx workspace

Work with workspaces.

### twyx workspace list

List the workspaces.

```sh
twyx workspace list [OPTIONS]
```

`--json` prints the result as JSON.

### twyx workspace switch

Show a workspace in the client that last had input.

```sh
twyx workspace switch [OPTIONS] <TARGET>
```

| Argument | Meaning |
|---|---|
| `<TARGET>` | A workspace id or name, a worktree name or branch, or a path. |
| `--json` | Print the result as JSON. |

## twyx worktree

Work with the worktrees of a project.

### twyx worktree list

List the worktrees of a project, with branch and dirty state.

```sh
twyx worktree list [OPTIONS]
```

| Argument | Meaning |
|---|---|
| `--project <PROJECT>` | A project name or id; the project of the current directory when left out. |
| `--json` | Print the result as JSON. |

### twyx worktree new

Create a worktree and its workspace.

```sh
twyx worktree new [OPTIONS] <BRANCH>
```

| Argument | Meaning |
|---|---|
| `<BRANCH>` | The branch: checked out when it exists, else made from `--from`. |
| `--from <FROM>` | Where a new branch starts; the base branch when left out. |
| `--project <PROJECT>` | A project name or id; the project of the current directory when left out. |
| `--recipe <RECIPE>` | A recipe to open in the new worktree's workspace. |
| `--json` | Print the result as JSON. |

### twyx worktree rm

Remove a worktree after showing what it would lose.

```sh
twyx worktree rm [OPTIONS] <WORKTREE>
```

| Argument | Meaning |
|---|---|
| `<WORKTREE>` | A worktree name, branch, path or id. |
| `--project <PROJECT>` | A project name or id; needed when more than one project has the worktree. |
| `--yes` | Remove without asking. |
| `--delete-branch` | Delete the worktree's branch too: with git branch -d, or -D when the prompt listed its unmerged commits. |
| `--json` | Print the result as JSON. |

### twyx worktree setup

Show a worktree's .twyx/worktree.toml, trust it as it is now, and set the worktree up: copies, links and the setup commands in a pane.

```sh
twyx worktree setup [OPTIONS] <WORKTREE>
```

| Argument | Meaning |
|---|---|
| `<WORKTREE>` | A worktree name, branch, path or id. |
| `--project <PROJECT>` | A project name or id; needed when more than one project has the worktree. |
| `--yes` | Trust without asking. |

## twyx recipe

List, run and trust recipes.

### twyx recipe list

List the recipes of the current directory's workspace: built in, yours, and the repository's.

```sh
twyx recipe list [OPTIONS]
```

`--json` prints the result as JSON.

### twyx recipe run

Open a recipe's tabs in the current directory's workspace, and show them in the client that last had input.

```sh
twyx recipe run [OPTIONS] <NAME>
```

| Argument | Meaning |
|---|---|
| `<NAME>` | The recipe's name, as `twyx recipe list` shows it. |
| `--branch <BRANCH>` | Open it in a new worktree on this branch. |
| `--no-switch` | Switch no client. |
| `--json` | Print the result as JSON. |

### twyx recipe trust

Show what a repository recipe runs, and trust it as it is now.

```sh
twyx recipe trust [OPTIONS] <NAME>
```

| Argument | Meaning |
|---|---|
| `<NAME>` | The recipe's name, as `twyx recipe list` shows it. |
| `--yes` | Trust without asking. |

## twyx history

Work with pane history.

### twyx history purge

Delete every pane's history. Running panes start a new one.

```sh
twyx history purge [OPTIONS]
```

`--json` prints the result as JSON.

## twyx notify

Report an agent's state for the pane this runs in. Agent integrations run this from their hooks.

```sh
twyx notify [OPTIONS] <EVENT>
```

| Argument | Meaning |
|---|---|
| `<EVENT>` | One of `working`, `awaiting-approval`, `awaiting-prompt`, `turn-finished`, `error`, `session`, `tool-finished`. |
| `--agent <AGENT>` | The agent kind; needed when the pane has no agent session yet. |
| `--session <SESSION>` | The agent's own reference to its session, for resume. |
| `--session-from-stdin <FIELD>` | Read a JSON object from stdin and take the session reference from this field, as a hook gets it. |

## twyx inbox

List the inbox: the agent sessions and panes that need you, newest first.

```sh
twyx inbox [OPTIONS]
```

`--json` prints the result as JSON.

## twyx review

Review the changes of the current worktree since its base.

### twyx review open

Show the review in the client that last had input.

```sh
twyx review open [OPTIONS]
```

`--json` prints the result as JSON.

### twyx review status

Show the base and each changed file's review state.

```sh
twyx review status [OPTIONS]
```

`--json` prints the result as JSON.

### twyx review stage

Stage files on the main index; every change without paths.

```sh
twyx review stage [OPTIONS] [PATHS]...
```

| Argument | Meaning |
|---|---|
| `<PATHS>` | The files, from the worktree's root as `twyx review status` prints them. |
| `--reviewed` | Stage the files whose changes are all reviewed. |
| `--json` | Print the result as JSON. |

### twyx review unstage

Unstage files; every change without paths.

```sh
twyx review unstage [OPTIONS] [PATHS]...
```

| Argument | Meaning |
|---|---|
| `<PATHS>` | The files, from the worktree's root as `twyx review status` prints them. |
| `--json` | Print the result as JSON. |

### twyx review commit

Commit the staged changes. The hooks run in a pane you can watch.

```sh
twyx review commit [OPTIONS] --message <MESSAGE>
```

| Argument | Meaning |
|---|---|
| `-m, --message <MESSAGE>` | The commit message. |
| `--json` | Print the result as JSON. |

### twyx review push

Push the branch, and set its upstream on the first push.

```sh
twyx review push [OPTIONS]
```

`--json` prints the result as JSON.

### twyx review note

Leave and list notes on lines of the changed files.

### twyx review note add

Leave a note. From the pane of an agent it is that agent's finding, which the user keeps or dismisses.

```sh
twyx review note add [OPTIONS] --lines <LINES> --text <TEXT> <PATH>
```

| Argument | Meaning |
|---|---|
| `<PATH>` | The file, from the worktree's root as `twyx review status` prints it. |
| `--lines <LINES>` | The lines in the file as it is now, from 1: `12`, or `10-14`. |
| `--text <TEXT>` | The note's text. |
| `--json` | Print the result as JSON. |

### twyx review note list

List the notes of the worktree.

```sh
twyx review note list [OPTIONS]
```

`--json` prints the result as JSON.

### twyx review pr

Open a pull request for the branch with gh.

```sh
twyx review pr [OPTIONS] --title <TITLE>
```

| Argument | Meaning |
|---|---|
| `--title <TITLE>` | The pull request's title. |
| `--body <BODY>` | The pull request's text; empty when left out. |
| `--json` | Print the result as JSON. |

## twyx check

Run the checks of the current worktree and read their results.

### twyx check list

List the checks: yours from config.toml, then the repository's.

```sh
twyx check list [OPTIONS]
```

`--json` prints the result as JSON.

### twyx check run

Run a check and wait for its result. Exits non-zero unless it passes.

```sh
twyx check run [OPTIONS] <NAME>
```

| Argument | Meaning |
|---|---|
| `<NAME>` | The check's name, as `twyx check list` shows it. |
| `--no-wait` | Print the run's pane and return at once. |
| `--json` | Print the result as JSON. |

### twyx check status

Show the last result of each check, or one check's with its output.

```sh
twyx check status [OPTIONS] [NAME]
```

| Argument | Meaning |
|---|---|
| `<NAME>` | The check's name; every check when left out. |
| `--json` | Print the result as JSON. |

### twyx check trust

Show what the repository check file runs, and trust it as it is now.

```sh
twyx check trust [OPTIONS]
```

| Argument | Meaning |
|---|---|
| `--yes` | Trust without asking. |

## twyx task

Start tasks: a worktree per agent, with the prompt.

### twyx task new

Start a task in the repository of the current directory.

```sh
twyx task new [OPTIONS]
```

| Argument | Meaning |
|---|---|
| `--name <NAME>` | The task name; the branch is its slug. Made from the prompt when left out. |
| `--from <START>` | The start ref: a branch, a commit or a remote branch. The base branch when left out. |
| `--issue <ISSUE>` | Start from a GitHub issue, by number or URL: it names the branch, its text follows `--prompt`, and the task's pull request closes it. |
| `--pr <PR>` | Start from a pull request, by number or URL: the worktree has its branch, and twyx watches it. |
| `--agent <AGENTS>` | The agent kind, or `shell`. Give it once per worktree to run different agents; the last one fills the rest of `--count`. |
| `--count <COUNT>` | How many worktrees, each with the same prompt. Default: `1`. |
| `--prompt <PROMPT>` | The first message for the agent; with `--loop`, what each step does. |
| `--loop` | Run each agent as a loop with the prompt, after setup. |
| `--cap <CAP>` | With `--loop`: the most steps each loop runs before it waits for you. |
| `--check <CHECKS>` | With `--loop`: a check that must pass before a loop acts on a step's report. Repeat it for more checks. |
| `--json` | Print the result as JSON. |

## twyx loop

Start, list, show, stop and continue loops: an agent run as fresh steps until it reports done or the loop reaches its cap.

### twyx loop start

Start a loop in a new tab of the current worktree: each step a fresh session of the agent with the prompt, until the agent reports done or the loop reaches its cap.

```sh
twyx loop start [OPTIONS] --agent <AGENT> --prompt <PROMPT> --cap <CAP>
```

| Argument | Meaning |
|---|---|
| `--agent <AGENT>` | The agent kind. |
| `--prompt <PROMPT>` | What each step does, unless a step names the next one. |
| `--cap <CAP>` | The most steps the loop runs before it waits for you. |
| `--check <CHECKS>` | A check that must pass on the worktree's source key before the loop acts on a step's report. Repeat it for more checks. |
| `--json` | Print the result as JSON. |

### twyx loop list

List the loops, newest first.

```sh
twyx loop list [OPTIONS]
```

`--json` prints the result as JSON.

### twyx loop show

Show a loop's steps: each prompt, report, source key and gate result.

```sh
twyx loop show [OPTIONS] <ID>
```

| Argument | Meaning |
|---|---|
| `<ID>` | The loop's id, as `twyx loop list` shows it. |
| `--json` | Print the result as JSON. |

### twyx loop stop

End a loop after its running step. The agent keeps running in its pane.

```sh
twyx loop stop [OPTIONS] <ID>
```

| Argument | Meaning |
|---|---|
| `<ID>` | The loop's id, as `twyx loop list` shows it. |
| `--now` | End the agent's process too. |
| `--json` | Print the result as JSON. |

### twyx loop continue

Move a waiting loop on, as the inbox's continue key does: run the approved step, or a fresh step after a block or the cap.

```sh
twyx loop continue [OPTIONS] <ID>
```

| Argument | Meaning |
|---|---|
| `<ID>` | The loop's id, as `twyx loop list` shows it. |
| `--answer <ANSWER>` | Text the next step's prompt starts with. |
| `--json` | Print the result as JSON. |

## twyx step

Report how a loop step ended, from the pane it runs in.

### twyx step done

Report how this step ended. The loop acts on it when the agent's turn ends.

```sh
twyx step done [OPTIONS] <OUTCOME>
```

| Argument | Meaning |
|---|---|
| `<OUTCOME>` | One of `continue`, `done`, `blocked`, `approve`. |
| `--next <NEXT>` | The prompt for the next step, in place of the loop's prompt. |
| `--note <NOTE>` | What the step did, for `twyx loop show`. |
| `--question <QUESTION>` | What the user must answer or approve. |
| `--in <TARGET>` | For approve: the worktree the next step runs in, as a path or `main`. This worktree when left out. |

## twyx integration

Install, show and remove agent integrations.

### twyx integration install

Show the change to the agent's config and the twyx skills it adds, and write them after you confirm.

```sh
twyx integration install [OPTIONS] <AGENTS>...
```

| Argument | Meaning |
|---|---|
| `<AGENTS>` | The agent kinds, such as claude, pi, opencode, codex or cursor. |
| `--yes` | Write without asking. |

### twyx integration status

Show which integrations are installed, and their version.

```sh
twyx integration status
```

### twyx integration remove

Show the change that removes the integration, and write it after you confirm.

```sh
twyx integration remove [OPTIONS] <AGENTS>...
```

| Argument | Meaning |
|---|---|
| `<AGENTS>` | The agent kinds, such as claude, pi, opencode, codex or cursor. |
| `--yes` | Write without asking. |

## twyx doctor

Print what the outer terminal supports.

```sh
twyx doctor
```

## twyx skill

Print a skill file that teaches an agent to use twyx; `setup` prints the one that sets a repository up for twyx.

```sh
twyx skill [WHICH]
```

| Argument | Meaning |
|---|---|
| `<WHICH>` | One of `setup`. |

## twyx specimen

Show the theme specimen: the chrome over sample panes.

```sh
twyx specimen [OPTIONS]
```

| Argument | Meaning |
|---|---|
| `--paper <PAPER>` | Paint a reference sheet instead of drawing on the terminal's own paper. One of `light`, `dark`. |
