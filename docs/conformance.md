# Conformance

What twyx checks, and how each item runs. A pass means the item ran on macOS and
Linux with the versions named in the run.

## Status

The matrix is the target for 0.1.0. The automated runners listed below arrive
with the conformance harness; until then, `docs/performance.md` and the release
notes carry the measured results.

## Terminal rendering

| Item | Runs as | Oracle |
|---|---|---|
| Undercurl and underline colour | Neovim `:hi` with `guisp` and `t.underline=curl` | Neovim's own screen model via its RPC socket |
| Truecolor | Neovim `:hi` with a 24-bit colour | the engine's screen model and the known RGB value |
| Wide cells and grapheme clusters | CJK text, ZWJ emoji, combining marks | the cursor column from Neovim's RPC does not drift |
| Osc 8 hyperlinks | a link printed by a program | the client's link state and the visible cells |
| Synchronized output | a program that holds its screen (mode 2026) while it draws | no frame shows a redraw halfway; a hold that never ends shows after a second |
| Whole frames from twyx | a resize, a sidebar toggle and a reattach | each frame reaches the outer terminal in one write, its clear inside the synchronized update and the cursor hidden until the frame is done (`crates/twyx-tui/src/emitter.rs` tests) |
| Cursor shape and blink | Neovim's insert and replace modes, `CSI 5 SP q` from a shell | the engine's cursor shape; the outer terminal gets DECSCUSR only when the shape changes, and its own cursor (`CSI 0 SP q`) and window title back on exit |
| Wide graphemes in the chrome | a CJK tab name and pane title, a floating pane over half of a wide cell | every wide cell on screen is followed by its spacer, and no spacer stands alone (`crates/twyx-tui/src/compositor.rs` tests) |
| Reverse video | `CSI ? 5 h` from a pane, as Vim's visual bell | the pane's cells shown inverted |
| Hidden cursor | a program that hides the cursor (`CSI ? 25 l`) and draws its own | the outer terminal's cursor parked, hidden, at the program's cursor, inside the pane (`crates/twyx-tui/src/emitter.rs` and `compositor.rs` tests) |
| Light and dark switch | the outer terminal reports a switch with `CSI ? 997 ; 1 n` | the TUI asks for OSC 10 and 11 again, and a pane's OSC 11 answer changes (`crates/twyx/tests/terminal.rs`) |
| Bell | `printf '\a'` in a pane in a background tab | one BEL to the outer terminal and a mark on the tab (`crates/twyx/tests/terminal.rs`, `daemon.rs`) |
| Scroll region and alternate screen | Neovim entering and leaving the alternate screen | screen content after leave |
| OSC 52 write | Neovim `yy` with `clipboard=unnamed` | the clipboard contains the yanked text |

## Input

| Item | Runs as | Oracle |
|---|---|---|
| `<C-i>`, `<Tab>`, `<S-CR>`, `<C-S-x>` arrive as different keys | Ghostty, kitty keyboard protocol on | Neovim's `:map` for each key, each mapping reported separately |
| Legacy keys through tmux | tmux as the outer terminal | Neovim receives the same keys as above, except the ones legacy encoding cannot express |
| A 1 MB bracketed paste arrives intact | a script that pastes a generated 1 MB line | byte count in the pane and no lost paste markers |
| Focus gained and lost | switching windows, and moving between panes, tabs and workspaces | Neovim's `FocusGained` and `FocusLost` autocmds fire |
| Mouse drag resizes a Neovim split | a drag on a split border | Neovim's window layout after the drag |
| Mouse wheel scrolls a TUI | wheel events in a pager | the visible line range |
| Alternate scroll (DECSET 1007) | the wheel over `less`, and over a program that sent `CSI ? 1007 l` | three arrow keys a notch reach the program, and none once it turned alternate scroll off (`crates/twyx-tui/src/mouse.rs` tests) |
| The wheel scrolls a shell's history without copy mode | the wheel over a shell after `seq 1 300`, down at the bottom, then a typed command | down at the bottom draws nothing; up shows older lines and the frame says how far; the status bar stays in normal mode; the typed command runs and the pane is back at the bottom (`crates/twyx/tests/terminal.rs`, `crates/twyx-holder/tests/scroll.rs`) |
| The wheel reaches the pane under the pointer | the wheel over a pane without the focus | that pane scrolls and the focus stays; what a script sends it leaves it scrolled (`crates/twyx/tests/daemon.rs`) |
| A scrolled pane stays where the user reads | output, focus reports and key releases in a scrolled pane; then its program ends | the viewport stays on the same text while the history grows under it; only typing brings it back; an ended pane shows its live screen last (`crates/twyx-holder/tests/scroll.rs`) |
| Copy mode leaves the view where the wheel had it | the wheel scrolls a shell back after `seq 1 200`, copy mode opens, searches and goes to the top, then closes | the viewport is back on the lines the wheel showed, and a typed key brings it to the bottom (`crates/twyx-holder/tests/scroll.rs`) |

## Agent CLIs

Local only, because they need credentials.

| Item | Runs as | Oracle |
|---|---|---|
| Multiline input | three lines typed with Shift+Enter between them | the three lines on three rows of the input, nothing submitted |
| Interrupt during streaming output | the agent's own interrupt key mid-answer: Ctrl-C for Claude Code, Escape for Pi, Escape twice for OpenCode | the answer stops short and the agent keeps running |
| Resize during streaming output | resize to 70x24 and back mid-answer | the pane is back at its size and the last line of the answer is on screen |
| A permission prompt | an agent asks for approval | status `awaiting-approval` in the inbox |
| Done detection | an agent finishes a turn | status `awaiting-prompt`, then `idle` once seen |

## Escape sequences

| Item | Runs as | Oracle |
|---|---|---|
| Cursor, erase, insert and delete, scroll regions, origin mode, tab stops, autowrap, save and restore, alternate screen | `crates/twyx-holder/tests/escapes.rs`: twyx's own cases in esctest's categories, written from the xterm control sequence documentation | the expected screen and cursor in the engine's model |
| Clipboard read refused | OSC 52 read from pane output | nothing is returned to the pane |
| Link targets outside `http`, `https`, `file` | an OSC 8 link with `javascript:` | the client does not offer to open it |

## Lifecycle

| Item | Runs as | Oracle |
|---|---|---|
| A pane survives the client | close the client, reattach | the same process, the same screen |
| A pane survives a daemon crash | `kill -9` the daemon, start it again | the pane is adopted with its screen |
| A pane survives a daemon upgrade | replace the daemon while a pane runs | the pane is adopted by the new daemon |
| Pane history after a holder crash | `kill -9` a holder | the restored screen equals the last write, plus any recorded gap |
| Restore after a host restart | restart the machine | layouts restore; shell panes run again in their last directory with their history above; command panes show as ended with history |
| A shell survives its holder | `kill -9` a shell pane's holder | a new shell runs in the same leaf and directory, the old output above |
| No pane stays in copy mode or scrolled back without a client | a client in copy mode goes away, the last client goes away, the daemon goes away; the focus moves while a client is in copy mode | the next client finds every pane at its live screen and out of copy mode; copy mode another client still has open stays open; Esc closes copy mode in the pane it opened in (`crates/twyx/tests/daemon.rs`, `crates/twyx-holder/tests/scroll.rs`) |

## Running the items

- `just conformance` runs the automated items: escape-sequence cases, paste,
  focus, mouse, clipboard policy and lifecycle. It drives the real binaries on
  real PTYs in a temporary runtime directory.
- `crates/twyx-holder/tests/neovim.rs` runs the Neovim items in a holder: it
  starts Neovim on a real PTY, sends input events as a client does, and reads
  Neovim's state over its RPC socket and the screen from the holder's frames.
  It needs Neovim 0.11 or later on PATH. The OSC 52 item checks the yank inside
  the pane; the SSH leg runs by hand.
- `just conformance-agents` runs the agent CLI items with the agent CLIs
  installed and signed in on this machine. It never runs in CI.
- CI runs the Neovim items on Ubuntu and macOS, in Ghostty and inside tmux where
  the runner provides them.
- Every item names the terminal it ran in, the terminal version, and the twyx
  commit.
