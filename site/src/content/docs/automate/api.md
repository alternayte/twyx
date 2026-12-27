---
title: "The JSON API"
description: "Drive the daemon over its socket: the methods, the events, and examples in Python."
sidebar:
  order: 2
  label: "JSON API"
---

The twyx daemon takes JSON requests on its socket. Agents, scripts and editors use this API to drive twyx. The `twyx` CLI is its reference client: each CLI subcommand that talks to the daemon uses the methods below, and `--json` prints their results.

## Connect

The socket is `$XDG_RUNTIME_DIR/twyx/twyx.sock`, or `/tmp/twyx-<uid>/twyx.sock` when `XDG_RUNTIME_DIR` is not set. Inside a twyx pane, `TWYX_SOCKET` holds the path. Only your own user can connect.

Any process of your user that can reach the socket can run commands as you, outside any agent sandbox. An agent sandbox that allows the socket contains nothing.

The daemon must run. `twyx daemon start` starts it, and most other `twyx` subcommands start it too.

## Lines

Each message is one JSON object on one line.

A request:

```json
{"id": 1, "method": "check.run", "params": {"worktree": 3, "name": "test"}}
```

The answer to it:

```json
{"id": 1, "result": {"pane": 12}}
```

Or, when the method fails:

```json
{"id": 1, "error": {"message": "no check named \"test\" in this worktree"}}
```

- `id` is a number you choose. The answer carries the same `id`.
- `params` can be left out when a method needs none.
- The daemon answers the requests of one connection one at a time, in the order they arrive.
- The first request must be `hello`.

## hello

```json
{"id": 1, "method": "hello", "params": {"version": 1}}
```

The result has `version`, `minor`, `build`, `pid` and `clients`, the number of interactive clients attached. A daemon that does not speak the version answers with an error and closes the connection.

## Methods

IDs come from earlier results: `open` and `overview` give workspace, project and worktree IDs; `pane.list` gives pane IDs.

| Method | Params | Result |
|---|---|---|
| `daemon.status` | | `pid`, `build`, `legacy` holders |
| `daemon.stop` | | none; the connection closes. Panes keep running. |
| `daemon.kill_legacy` | | `null` |
| `open` | `path`, `switch` (bool) | `workspace`, `client`: the project of `path` opens; with `switch`, the client that last had input shows it |
| `document.open` | `path` (absolute), `switch` (bool) | `null`: the file shows as a Markdown document in the workspace that holds it; with `switch`, the client that last had input shows it |
| `overview` | `refresh` (bool) | projects, worktrees with branch and dirty state, workspaces |
| `workspace.switch` | `workspace` | `workspace`, `client` |
| `tab.list` | `workspace` | the workspace's tabs |
| `tab.select` | `tab` | `null`; the client that last had input shows the tab |
| `pane.list` | | every pane, with its state and agent session; `cwd` is the directory the pane started in |
| `pane.new` | `cwd`, `argv` (empty: your shell), `place` (`right`, `down`, `stack`, `float`, `tab`), `history` (bool), `beside` (a pane; since minor 1) | the new pane, see below |
| `pane.send` | `pane`, `text`, `paste` (bool: the text as one paste, whose control characters but tab and line ends become spaces), `keys` (names such as `enter`, `ctrl-c`) | `null` |
| `pane.focus` | `pane` | `null`; a pane without a leaf gets a tab |
| `pane.kill` | `pane` | `null` |
| `pane.read` | `pane`, `lines`, `scrollback` (bool), `ansi` (bool); since minor 2 | `pane`, `text`, `truncated`, see below |
| `pane.wait` | `pane`, `text` (a regular expression) or `state` (since minor 3), `timeout` (seconds, 30 without it), `lines` (100 without it); since minor 2 | `pane`, and `line`: the newest line that matched, or `state`; see below |
| `worktree.new` | `project`, `branch`, `start` | `worktree`, `workspace`, `setup` |
| `worktree.plan_removal` | `worktree` | what removal would lose, with a `plan` ID |
| `worktree.remove` | `plan`, `delete_branch` (bool) | `worktree`, `branch` |
| `worktree.setup_file` | `worktree` | the setup file and its hash, or `null` |
| `worktree.trust_setup` | `worktree`, `hash` | `null` |
| `worktree.run_setup` | `worktree` | what setup copied, linked and ran |
| `recipe.list` | `workspace` | the recipes |
| `recipe.run` | `workspace`, `name`, `branch` (a new worktree), `switch` | `workspace`, `tabs`, `client` |
| `recipe.trust` | `workspace`, `name`, `hash` | `null` |
| `task.new` | `workspace`, `name`, `start`, `agents` (one kind or `null` per worktree), `prompt`, `loop` (`cap`, `checks`: each agent runs as a loop); since minor 3 `issue` (a number or URL: the task's pull request closes it) or `pull` (a number or URL: the worktree has its branch; no `start`, one agent) | one entry per new worktree |
| `task.item` | `workspace`, `item` (a number or URL); since minor 3 | the issue or pull request: `kind` (`Issue`, `Pull`), `number`, `title`, `url`, `body`, `branch`, `fork` |
| `loop.start` | `worktree`, `agent`, `prompt`, `cap`, `checks` (names) | `id`, `pane`, `note`: why its steps run headless, if they do |
| `loop.report` | `pane`, `report` (`{"Continue": {"next", "note"}}`, `{"Done": {"note"}}`, `{"Blocked": {"question"}}`, `{"Approve": {"question", "next", "target"}}`; `target` is `"Main"`, `{"Path": "..."}` or `null`) | `null`; the loop acts on it when the step ends |
| `loop.list` | | every loop, newest first |
| `loop.show` | `id` | `loop` and its `steps`: each prompt, report, source key and gate result |
| `loop.stop` | `id`, `now` (bool: end the agent's process too) | `null` |
| `loop.continue` | `id`, `answer` | `null`: the approved step, or a fresh step after a block or the cap |
| `inbox.list` | | the inbox, newest first. An item about a landing has `pane` `null`, and `landing` with its `worktree` and `state`. An item about the end of an agent's review has `review`, with its `worktree`, `agent`, `findings` (a count) and `changed` (the source changed during the review) |
| `inbox.mark_unread` | `item` | `null` |
| `inbox.dismiss` | `item` | `null` |
| `review.status` | `worktree` | the base and each changed file, with its diff and index state |
| `review.open` | `worktree` | `null`; the client that last had input shows the review |
| `review.mark` | `worktree`, `path`, `hunks` (IDs; the whole file without them) | the review; refused from an agent's pane |
| `review.stage` | `worktree`, `path` (every change without it), `hunks`, `unstage` (bool) | the Git command and its output |
| `review.stage_reviewed` | `worktree` | the Git command and its output |
| `review.commit` | `worktree`, `message`, `wait` (bool) | the command, its pane and, with `wait`, its output and result |
| `review.push` | `worktree`, `wait` (bool) | as `review.commit` |
| `review.pull_request` | `worktree`, `title`, `body`, `wait` (bool) | as `review.commit`; the output has the URL |
| `notes.list` | `worktree` | the review notes; `agent` is `null` for the user's own, and else the agent's `kind` and `session` |
| `notes.add` | `worktree`, `path`, `lines` (`[first, last]`), `body`, `pane` (the pane the caller runs in; since minor 3) | the review notes. From an agent's pane, the note is that agent's and starts as `Proposed` |
| `notes.keep`, `notes.dismiss` | `note`; since minor 3 | the review notes; refused from an agent's pane |
| `notes.edit` | `note`, `body`; since minor 3 | the review notes: the note has the new text and is kept; refused from an agent's pane |
| `notes.send` | `worktree`, `pane` | sends the user's notes and the kept ones; `pane`, `result`: pasted, or why it went to the clipboard |
| `check.list` | `worktree` | the checks, each with its last run and `stale` |
| `check.run` | `worktree`, `name`, `wait` (bool) | `pane`; with `wait`, the finished run |
| `check.cancel` | `worktree`, `name` | `null` |
| `check.trust` | `worktree`, `hash` | the checks |
| `notify` | `pane`, `agent`, `event` (`Working`, `AwaitingApproval`, `AwaitingPrompt`, `TurnFinished`, `Error`, `Session`, and since minor 1 `ToolFinished`: working only if the agent awaited approval), `session` | `null` |
| `history.purge` | | `null` |
| `events.subscribe` | `kinds` (empty: all) | `null`; events follow |

twyx never commits, pushes or opens a pull request unless a client calls the method for it. The one exception is a fix-until-ready loop, which the user starts and which pushes its branch.

### pane.new

With `beside`, the new pane goes into that pane's tab, placed by `place` next to that pane; `tab` opens a new tab in that pane's workspace. No client changes tab or focus for it, and the tab keeps its focus and its zoom, so the person goes on where they were; `pane.focus` shows the new pane. With `stack`, the new pane is the one its stack shows. Without `cwd`, the pane starts in the directory the `beside` pane is in now. A `beside` pane that is not in a tab is an error.

Without `beside`, the new pane goes into the workspace that the interactive client that last had input shows, beside the focused pane of its tab, and takes that tab's focus. Without `cwd`, it starts in the workspace's directory.

`twyx pane new` run inside a pane sends the pane it runs in as `beside`. `minor` in the `hello` result says whether a daemon takes `beside`; a daemon before minor 1 refuses it as an unknown field.

### pane.read and pane.wait

`pane.read` gives a pane's text as twyx's terminal engine has it: the screen, without `lines`; the last `lines` lines of the history and the screen, counted up from the last line with text; or with `scrollback`, the whole history and the screen. A line the program soft-wrapped reads as one line, the blanks at the end of each line and the blank lines at the end are left out, and lines end with `\n`. With `ansi`, the text keeps colours and styles as escape sequences, and nothing else: no cursor moves, modes or palette. A read gives at most 4 MiB; a longer text keeps its end from a whole line, and `truncated` says so. It does not move the pane's viewport or selection.

`pane.wait` answers once a line of the pane matches `text`, a regular expression in Rust's syntax, matched one line at a time: `^` and `$` are the line's start and end. It looks at the last `lines` lines, from 1 to 10000, the screen and the history above it, so text that is already there counts: match on what only the new output prints. It looks again each time the pane shows new output, and answers with the newest line that matched. When `timeout` passes first, from 0 to 86400 seconds, it answers with an error; so does a pane that ends, or closes, before a line matches.

With `state` in place of `text`, `pane.wait` answers once the pane's agent is in that state: `working`, `awaiting-approval` or `awaiting-prompt`. A state it is in already counts. A program that is no agent counts too when it reports its own state. An agent that ends first is an error.

A pane whose command ended can still be read until it closes or the daemon stops: the daemon keeps its last 2000 lines, as plain text. A read takes from them its screen's worth of lines, or `lines`, `ansi` or not, and a wait matches against them at once. `pane.read` has no text for a pane that a reboot ended, although the client shows its history.

`minor` in the `hello` result says whether a daemon has them: a daemon before minor 2 answers `no method`.

## Events

After `events.subscribe`, the daemon also writes event lines:

```json
{"event": "agent", "data": {"pane": 12, "agent": {"kind": "claude", "state": "AwaitingApproval", "source": "Program", "observed_ms": 1792517230732, "session": "6f1c…", "need": "Approval", "message": "Run cargo test?"}}}
```

| Kind | Events | Data |
|---|---|---|
| `agent` | `agent` | `pane`, and its agent session, or `null` once it ends |
| `pane` | `pane`, `pane.closed` | the pane; the ID of a closed pane |
| `workspace` | `workspace` | a workspace's tabs and layout |
| `overview` | `overview` | the overview, after each change |
| `inbox` | `inbox` | the inbox, after each change |
| `check` | `check.started`, `check.ended` | `worktree`, `name`, `pane`; the finished run. `check.started` comes only for runs this connection starts. |
| `ship` | `ship` | the steps of the review view: a commit, push or pull request step, as it starts and as it ends |
| `loop` | `loop` | a loop, after each change of its state or step |

An agent's `state` is `Working`, `AwaitingApproval`, `AwaitingPrompt`, `Unknown` or `None`. Its `source` says where the state came from: `Program`, `Integration`, `Screen`, `Terminal` or `Process`. `Program` is the agent itself, which reports with the terminal sequence OSC 7501. While it is `AwaitingApproval`, `need` says what it waits for: `Approval`, `Answer` or `SignIn`. `message` is the agent's own text for its state, or `null`. It is untrusted text from the pane.

An event can arrive between a request and its answer. A client that reads answers must keep the events it reads.

`twyx events --kind agent` prints the same events, one line each.

## Check results

A loop's `state` is `Running`, `Gating` (its gate checks run), `AwaitingApproval`, `Queued` (it waits for its worktree's running step), `Blocked`, `CapReached`, `WaitingForCi` (it waits for the branch to be ready to land), `Done` or `Stopped`.

A worktree's `landing` in the overview is `CiRunning`, `CiFailed`, `Conflict`, `ChangesAsked`, `Ready`, `Merged` or `null`. Landing itself has no method: only the user merges, in the TUI or the desktop app.

A run's `outcome` is `Pass`, `Fail`, `Inconclusive` (the source changed during the run), `TimedOut` or `Cancelled`. `check.list` marks a pass or a fail `stale` once the worktree's source changes after it. A pass is evidence, not proof: the command exited 0 on that source.

## Examples

The examples use Python with only its standard library. Any language that can open a Unix socket and read lines works.

```python
import json, os, socket

def socket_path():
    if os.environ.get("TWYX_SOCKET"):
        return os.environ["TWYX_SOCKET"]
    runtime = os.environ.get("XDG_RUNTIME_DIR")
    if runtime:
        return os.path.join(runtime, "twyx", "twyx.sock")
    return f"/tmp/twyx-{os.getuid()}/twyx.sock"

class Twyx:
    def __init__(self):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.connect(socket_path())
        self.lines = self.sock.makefile("r")
        self.next = 0
        self.events = []
        self.call("hello", version=1)

    def call(self, method, **params):
        self.next += 1
        self.sock.sendall((json.dumps({"id": self.next, "method": method, "params": params}) + "\n").encode())
        while True:
            line = json.loads(self.lines.readline())
            if "event" in line:
                self.events.append(line)
            elif line["id"] == self.next:
                if "error" in line:
                    raise RuntimeError(line["error"]["message"])
                return line["result"]

    def event(self):
        if self.events:
            return self.events.pop(0)
        return json.loads(self.lines.readline())
```

### Open a worktree with a recipe

This opens the repository at `~/src/app`, makes a worktree on a new branch `fix-login`, and opens the recipe `editor-agent-tests` in it.

```python
twyx = Twyx()
opened = twyx.call("open", path=os.path.expanduser("~/src/app"))
done = twyx.call("recipe.run", workspace=opened["workspace"],
                 name="editor-agent-tests", branch="fix-login", switch=True)
print("tabs", done["tabs"], "in workspace", done["workspace"])
```

A repository recipe runs only after you trust it. `recipe.list` gives its `hash`, and `recipe.trust` trusts that content. Show the recipe to the person first.

### Wait until an agent needs input

```python
twyx = Twyx()
twyx.call("events.subscribe", kinds=["agent"])
while True:
    event = twyx.event()
    agent = event["data"]["agent"]
    if agent and agent["state"] in ("AwaitingApproval", "AwaitingPrompt"):
        print("pane", event["data"]["pane"], agent["kind"], agent["state"])
        break
```

The inbox gives the same answer for agents that already wait: `inbox.list`.

### Run checks and read the result

```python
twyx = Twyx()
here = twyx.call("open", path=os.getcwd())
overview = twyx.call("overview")
worktree = next(w["worktree"] for w in overview["workspaces"]
                if w["workspace"] == here["workspace"])
for check in twyx.call("check.list", worktree=worktree)["checks"]:
    run = twyx.call("check.run", worktree=worktree, name=check["check"]["name"], wait=True)
    print(run["name"], run["outcome"], "exit", run["exit"])
    print(run["tail"])
```

From a shell, `twyx check run test --json` does the same for one check and exits non-zero unless it passes.
