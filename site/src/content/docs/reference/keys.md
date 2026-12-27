---
title: "Keys"
description: "Each default key by mode, the mouse, text fields, and the exact rules of how twyx reads a key."
sidebar:
  order: 2
filter: "split, copy, focus-left"
---

This page is the full reference. To learn the keys, read [the prefix and the modes](/terminal/keys/) and [change the keys](/terminal/change-keys/). The [rules of how twyx reads a key](#how-keys-work) come after the tables.

## Default bindings

Press the prefix, `ctrl-g`, and then one of these. A key that opens a mode leads to the table of that mode.

### command

| Key | Command |
|---|---|
| `p` | `mode-pane` |
| `t` | `mode-tab` |
| `r` | `mode-resize` |
| `m` | `mode-move` |
| `f` | `mode-floating` |
| `c` | `mode-copy` |
| `n` | `split-right` |
| `x` | `close-pane` |
| `z` | `toggle-zoom` |
| `:` | `palette` |
| `?` | `help` |
| `d` | `detach` |
| `w` | `mode-workspace` |
| `s` | `switcher` |
| `b` | `toggle-sidebar` |
| `i` | `inbox` |
| `v` | `review` |
| `e` | `checks` |
| `L` | `landing` |
| `o` | `open-file` |
| `/` | `find-in-files` |
| `F` | `files` |
| `h` | `focus-left` |
| `left` | `focus-left` |
| `j` | `focus-down` |
| `down` | `focus-down` |
| `k` | `focus-up` |
| `up` | `focus-up` |
| `l` | `focus-right` |
| `right` | `focus-right` |
| `1` | `go-to-tab-1` |
| `2` | `go-to-tab-2` |
| `3` | `go-to-tab-3` |
| `4` | `go-to-tab-4` |
| `5` | `go-to-tab-5` |
| `6` | `go-to-tab-6` |
| `7` | `go-to-tab-7` |
| `8` | `go-to-tab-8` |
| `9` | `go-to-tab-9` |
| `;` | `last-pane` |
| `tab` | `last-tab` |

### pane

| Key | Command |
|---|---|
| `r` | `split-right` |
| `d` | `split-down` |
| `s` | `new-stacked` |
| `f` | `toggle-floating` |
| `z` | `toggle-zoom` |
| `x` | `close-pane` |
| `a` | `run-again` |
| `e` | `resume` |
| `h` | `focus-left` |
| `left` | `focus-left` |
| `j` | `focus-down` |
| `down` | `focus-down` |
| `k` | `focus-up` |
| `up` | `focus-up` |
| `l` | `focus-right` |
| `right` | `focus-right` |

### tab

| Key | Command |
|---|---|
| `n` | `new-tab` |
| `r` | `rename-tab` |
| `x` | `close-tab` |
| `h` | `previous-tab` |
| `left` | `previous-tab` |
| `l` | `next-tab` |
| `right` | `next-tab` |
| `1` | `go-to-tab-1` |
| `2` | `go-to-tab-2` |
| `3` | `go-to-tab-3` |
| `4` | `go-to-tab-4` |
| `5` | `go-to-tab-5` |
| `6` | `go-to-tab-6` |
| `7` | `go-to-tab-7` |
| `8` | `go-to-tab-8` |
| `9` | `go-to-tab-9` |
| `tab` | `last-tab` |
| `H` | `move-tab-left` |
| `L` | `move-tab-right` |

### resize

| Key | Command |
|---|---|
| `h` | `resize-left` |
| `left` | `resize-left` |
| `j` | `resize-down` |
| `down` | `resize-down` |
| `k` | `resize-up` |
| `up` | `resize-up` |
| `l` | `resize-right` |
| `right` | `resize-right` |

### move

| Key | Command |
|---|---|
| `h` | `swap-left` |
| `left` | `swap-left` |
| `j` | `swap-down` |
| `down` | `swap-down` |
| `k` | `swap-up` |
| `up` | `swap-up` |
| `l` | `swap-right` |
| `right` | `swap-right` |

### floating

| Key | Command |
|---|---|
| `n` | `new-floating` |
| `f` | `toggle-floating` |
| `h` | `move-floating-left` |
| `left` | `move-floating-left` |
| `j` | `move-floating-down` |
| `down` | `move-floating-down` |
| `k` | `move-floating-up` |
| `up` | `move-floating-up` |
| `l` | `move-floating-right` |
| `right` | `move-floating-right` |

### copy

| Key | Command |
|---|---|
| `v` | `copy-select` |
| `V` | `copy-select-line` |
| `y` | `copy-yank` |
| `enter` | `copy-yank` |
| `/` | `copy-search` |
| `?` | `copy-search-back` |
| `n` | `copy-next` |
| `N` | `copy-previous` |
| `h` | `copy-left` |
| `left` | `copy-left` |
| `j` | `copy-down` |
| `down` | `copy-down` |
| `k` | `copy-up` |
| `up` | `copy-up` |
| `l` | `copy-right` |
| `right` | `copy-right` |
| `w` | `copy-word-forward` |
| `b` | `copy-word-back` |
| `e` | `copy-word-end` |
| `W` | `copy-big-word-forward` |
| `B` | `copy-big-word-back` |
| `E` | `copy-big-word-end` |
| `0` | `copy-line-start` |
| `$` | `copy-line-end` |
| `g` | `copy-top` |
| `G` | `copy-bottom` |
| `ctrl-u` | `copy-half-page-up` |
| `ctrl-d` | `copy-half-page-down` |
| `ctrl-b` | `copy-page-up` |
| `ctrl-f` | `copy-page-down` |
| `pageup` | `copy-page-up` |
| `pagedown` | `copy-page-down` |
| `[` | `copy-previous-prompt` |
| `]` | `copy-next-prompt` |

### workspace

| Key | Command |
|---|---|
| `enter` | `sidebar-open` |
| `n` | `new-worktree` |
| `t` | `new-task` |
| `x` | `remove-worktree` |
| `u` | `setup-worktree` |
| `o` | `open-project` |
| `s` | `switcher` |
| `b` | `toggle-sidebar` |
| `j` | `sidebar-down` |
| `down` | `sidebar-down` |
| `k` | `sidebar-up` |
| `up` | `sidebar-up` |
| `l` | `next-workspace` |
| `right` | `next-workspace` |
| `h` | `previous-workspace` |
| `left` | `previous-workspace` |
| `tab` | `last-workspace` |
| `1` | `go-to-workspace-1` |
| `2` | `go-to-workspace-2` |
| `3` | `go-to-workspace-3` |
| `4` | `go-to-workspace-4` |
| `5` | `go-to-workspace-5` |
| `6` | `go-to-workspace-6` |
| `7` | `go-to-workspace-7` |
| `8` | `go-to-workspace-8` |
| `9` | `go-to-workspace-9` |

## Desktop shortcuts

The desktop client also takes these keys from the panes. They are fixed.

| macOS | Linux | Action |
|---|---|---|
| `cmd-t` | none: use `ctrl-g t n` | new tab |
| `cmd-d` | none: use `ctrl-g n` | split right |
| `cmd-shift-d` | none: use `ctrl-g p d` | split down |
| `cmd-w` | none: use `ctrl-g x` | close the pane |
| `cmd-shift-p` | none: use `ctrl-g :` | palette |
| `cmd-p` | none: use `ctrl-g o` | open a file |
| `cmd-shift-f` | none: use `ctrl-g /` | find in files |
| `cmd-shift-e` | none: use `ctrl-g F` | show the files or the spaces in the sidebar |
| `cmd-c` | `ctrl-shift-c` | copy the selection |
| `cmd-v` | `ctrl-shift-v` | paste |

A mouse drag in a pane selects text, unless the pane's program asked for the mouse. Hold `shift` to select in such a pane.

A program in a pane can print a link (OSC 8). In the desktop client, the link is underlined while the mouse is over it. `cmd`-click on the link (`ctrl`-click on Linux) shows its target, and `y` opens it. Only `http`, `https` and `file` links open. The TUI passes links to your terminal, which opens them in its own way.

The same click on a plain URL or a file path in pane output opens the URL in your browser at once, since what the pane shows is the address, and the path in Neovim at its line. See [Open a URL or a path](#open-a-url-or-a-path).

Files dropped on a pane paste their paths into it, with a space after each, and the pane gets the focus. A path with a space or another character a shell reads is in single quotes, as `'/tmp/my file'`. A name with a line break or another control character is written `$'/tmp/a\nb'`, which bash, zsh and ksh read, so a drop never runs a command by itself. A pane in copy mode and a pane that ended take nothing.

## How keys work

Every key goes to the focused pane, except the prefix and the [keys you bind without it](#keys-without-the-prefix). The prefix is `ctrl-g`.

- The prefix opens command mode for one key.
- In command mode, a mode key opens a sticky mode. A sticky mode stays open for keys you press again and again, such as moving the focus or resizing, until you press `esc`. A key that makes, closes or names something, such as a split, a new tab, closing a pane, renaming a tab, zoom, float or going to a tab, closes the mode, as in Zellij, so what you type next reaches the pane.
- The prefix in a sticky mode goes back to command mode.
- The prefix twice sends the prefix to the pane.
- A key with no binding in a mode does nothing.
- The TUI and the desktop client use the same keymap.
- The status bar always shows the prefix: `ctrl-g commands`.
- In a mode, the hint bar shows the keys of that mode. It starts with `esc back`. Hints that do not fit are left out whole; `ctrl-g ?` has them all.
- `ctrl-g ?` shows every bound key, by mode, with your own bindings. `j` and `k` scroll it. `esc` or `?` closes it.
- A split, a new tab and a new floating pane start in the directory the focused pane is in now: the one its shell last reported with OSC 7, else, on Linux and macOS, the one the system reports for its foreground process, else the one the pane started in.
- `ctrl-[` is `esc` wherever twyx takes the key, as in a terminal without the kitty keyboard protocol: it leaves a mode, copy mode, a dialog or a list. A pane still gets `ctrl-[` as your terminal sent it.
- `ctrl-g ;` (`last-pane`) focuses the pane the tab had the focus on before, and `ctrl-g tab` (`last-tab`) shows the tab the workspace showed before. Pressed again, each goes back again, so they switch between two. Each client keeps its own history, from the time it attached; a pane or tab that has closed since is not gone back to.
- While the palette, a list or a dialog is open, it takes every key. No pane has the accent border then, and the status bar shows its name.

Copy mode (`ctrl-g c`) moves a cursor over the pane and its whole scrollback, with vim's keys. `v` starts a selection, and `V` selects whole lines, from the line it starts on to the cursor's line whichever way the cursor goes; a line the pane wrapped is copied as one line. `v` and `V` switch a selection between the two, and pressed again drop it. `y` or `enter` copies the selection to the clipboard and leaves copy mode. `w`, `b` and `e` move by words, where letters, digits and `_` make a word and other characters one of their own; `W`, `B` and `E` move by runs of anything but blanks. `ctrl-b` and `ctrl-f` move by a page, `ctrl-u` and `ctrl-d` by half a page. `[` and `]` move to the shell prompt above and below, in a shell that marks its prompts with OSC 133, as a shell set up with a terminal's shell integration does; in a shell that does not, they stay where they are and say so.

`/` searches down from the copy cursor toward newer output, and `?` searches up toward older output, the whole scrollback, and both go on from the other end when they reach the end. `n` goes on the way the last search went, and `N` the other way. A search with a capital letter matches its case, and one without matches either case; letters outside ASCII always match their exact case. The bar at the bottom shows which match the cursor is on and how many there are, as `3/17`, or `no match`, and the other matches on the screen are marked. In a pane started before twyx 0.3.0, `/` searches up as `?` does, and the motions new in 0.3.0 only say that the pane is too old for them.

Output that arrives while copy mode is open does not move the view, so what you select stays where it is. Each client has its own scroll position, copy cursor, selection and search, so two clients of one pane do not move each other. In a pane started before twyx 0.4.0, every client shares them until the pane ends. Copy mode opened in a pane the wheel scrolled back starts on the last row it shows, and leaving it goes back to that view; copy mode opened at the bottom leaves to the bottom. In copy mode the wheel moves the copy cursor's view. Copy mode stays in the pane it opened in when the focus moves, as with `twyx pane focus`, so `esc` still closes it there. Copy mode closes with its client.

Workspace mode (`ctrl-g w`) shows the sidebar while it is open and moves a cursor over it: `j` and `k` move, `enter` shows the workspace, worktree or pane under the cursor, `h` and `l` go to the previous and next workspace, `n` makes a worktree of the project under the cursor, `x` removes the worktree under the cursor after a prompt, and `u` sets it up again, and `o` opens a project: type its directory, `tab` completes it, and `enter` opens it. The desktop sidebar has an `open project` row that does the same. `1` to `9` show the first to the ninth workspace in the sidebar's order, as `ctrl-g 1` to `9` show a tab, and `tab` (`last-workspace`) shows the workspace this client showed before; each closes workspace mode. `ctrl-g s` opens the workspace switcher, which also lists the agent sessions with their states.

With a [`[[machine]]`](/reference/config/#machine) in the config, the sidebar has a group for each machine, and all these keys go over the rows of every machine. `n`, `x` and `u` work on the machine of the row under the cursor. `o` and `t` work on the machine in view. `enter` on a row of a machine out of reach offers to reconnect. See [Over SSH](/remote/machines/).

`ctrl-g b` opens and closes the sidebar beside the panes. Until you press it, the TUI's sidebar opens by itself when an agent session runs and the terminal has at least 140 columns. It closes when the terminal gets narrower, and stays when the agents end. After you press it, twyx keeps your choice for every later TUI.

A terminal with fewer than 60 columns, such as an SSH app on a phone, shows one pane at a time over the full width. The tab bar shows which one, as `2/3`. `ctrl-g h`, `j`, `k`, `l` and `ctrl-g ;` go to another pane, as they do on a wide terminal. The layout of the tab does not change, and the panes that are not in view keep their sizes. Lists, dialogs, the landing view and the sidebar take the full width too. `ctrl-g b` shows the sidebar over the pane until you choose a row.

A click, or a tap on a phone, on a row of a list does what `enter` does on it. A click on a key that a list or a dialog names presses that key.

These are all the keys twyx can take from a pane: the prefix, the keys below once the prefix has opened a mode, the keys you bind in `[keys.normal]`, and the desktop shortcuts.

A key twyx takes is twyx's until you let it go. Its release never reaches the pane, and a key held in a sticky mode, such as `h` in resize mode or `j` in copy mode, repeats. Holding the prefix, or a key that ran a command and left the mode, does nothing more once the key repeats, with one exception: most terminals send the first repeat after a pause, as a second press, so that one still counts. So when you hold the prefix, the pane gets it once, as when you press it twice.

## Names

The frames, the tabs, the sidebar and the palette use one name for a pane. It is the first of these that exists:

1. The title of the agent session in the pane.
2. The program in the foreground, when it is not the shell.
3. The last part of the shell's directory.

twyx does not use a title that a shell or another program sets. Panes of one workspace with the same name get a number: `api`, `api 2`. A tab without a name of its own takes the name of its focused pane. A name that does not fit ends with `…`, and a path that does not fit starts with `…`.

## Tabs, zoom, resize and closing

`move-tab-left` and `move-tab-right` (`ctrl-g t H` and `L`) move the tab you are on one place along the tab bar, from one end to the other at the ends. The tab order is kept when the daemon restarts. With a daemon from before twyx 0.3.0 they do nothing, and the status bar says to restart it.

A tab whose pane is zoomed (`toggle-zoom`) has `Z` after its name in the tab bar, and in the TUI the zoomed pane's frame says `zoomed`.

Resize mode grows the focused pane toward the side of the key. A pane at that edge of the tab, with no pane beyond it, shrinks instead: its rule on the other side moves toward the edge, as in tmux and Zellij.

`close-pane` and `close-tab` ask first, `Close the pane running nvim?`, when a pane they would close runs a program: its foreground process is not its shell, it runs an agent session, or it was started with a command that still runs. `y` closes it, and `n` or `esc` keeps it. A shell at its prompt, and a pane whose program ended, close at once. A daemon from before twyx 0.3.0 closes at once, as it did.

## Keys in the TUI

The TUI asks your terminal for the kitty keyboard protocol when it has one, with disambiguated keys and the shifted key of each chord: `ctrl-i` and `tab`, `esc` and `alt` chords arrive as different keys, `alt-shift-.` reaches a shell as `alt->`, and the terminal sends no key releases. A program in a pane that asks the kitty protocol for releases or repeats therefore gets presses only, and a held key as more presses.

On a keyboard layout that is not Latin, such as Russian, Greek or Hebrew, a `ctrl` or `alt` chord is the key the US layout has in the same place, when your terminal says which one that is, as terminals with the kitty protocol do. `ctrl` with `п` on a Russian layout is `ctrl-g`, the prefix, and `ctrl` with `ф` reaches a shell as `ctrl-a`. A program that asks the kitty protocol for alternate keys gets both the key you typed and the US layout's key; one that asks only to disambiguate gets the key you typed, as your terminal would send it. Typing without `ctrl` or `alt` is the layout's own characters.

Without the protocol, `esc` reaches a pane after 25 milliseconds, the time the TUI waits to tell it from the start of a longer key. `esc` and another key in that time are `alt` with that key, as in any terminal program, and so are `alt-]`, `alt-_` and the other chords whose bytes begin a terminal's answer. `esc` followed fast by `O` or `[` and a key that no terminal sends after them, as `esc O h` in vim, stays `esc` and the keys you typed. The answers your terminal gives to the TUI's questions never reach a pane, however late they come or however their bytes are split.

A paste larger than 8 MiB is cut to its first 8 MiB, and the status bar says so.

A paste reaches a pane as text, never as keys, in both clients: every control character in it except tab and the line ends becomes a space, as xterm and Ghostty paste. So a paste cannot end a program's bracketed paste early with the `ESC [201~` it carries and run what follows, and a `ctrl-c`, `ctrl-u` or `esc` in the clipboard does not reach the program as a key. A program that did not ask for bracketed paste gets each line end as a carriage return, as the `enter` key sends it.

### The mouse

A click on a pane focuses it. A drag on a rule between panes resizes them.

A click on a tab in the tab bar shows it. When the tabs do not all fit, the bar shows the tab you are on and as many of its neighbours as fit, and counts the rest at each end as `+3`; a click on a count shows the nearest tab it hides. The wheel over the tab bar shows the previous or the next tab, and stops at the first and the last. A tab dragged along the bar moves to the place of the tab the pointer goes over, so you can put the tabs in any order; the desktop app's tab bar takes the same click, wheel and drag. Moving a tab needs a daemon from twyx 0.3.0 or later: with an older one, the status bar says to restart it.

The wheel goes to the pane under the pointer, whether it has the focus or not, and leaves the focus where it is. Over a shell or any program on the main screen, the wheel scrolls the pane back through its history, three lines a notch (`[mouse] scroll-lines` in the [config](/reference/config/#mouse) changes that). No mode opens and the status bar does not change. The pane's frame shows how far it is scrolled on its bottom rule, as `lines up / lines of history`, with a thumb on its right rule. Output that arrives meanwhile does not pull the pane down: the frame says `N new`. A click on the position goes back to the bottom. Only the client you scroll in moves. The wheel down brings it back, and does nothing at the bottom. A key typed or a paste into the pane brings it back to the bottom at once and reaches the program; a focus change does not, nor does what a script sends with `twyx pane send`. A pane whose program ended shows its live screen last, and the wheel does nothing over a pane whose holder is gone.

A program on the alternate screen, such as `less` or Neovim, gets arrow keys from the wheel, three a notch, as most terminals send them, unless it turned that off (alternate scroll, `CSI ? 1007 l`). A program that asked for the mouse gets the wheel itself, a notch at a time.

In the desktop app, a trackpad moves the text with your fingers, a line for each line's height, whatever `scroll-lines` is. A program on the alternate screen gets an arrow key for each line, and one that asked for the mouse gets the wheel once for each line.

A drag over the focused pane selects text, unless the program in it asked for the mouse; with `shift` held it always selects. A double click selects a word and a triple click the whole line, and a drag after either goes on by words or lines. A word is letters, digits and `_-./~:@%+#?=&`, so a double click takes all of a path such as `src/main.rs:12` or a URL. The terminal engine in the pane's holder keeps the selection, so a line that wrapped because it was too long for the pane copies as one line, and wide characters copy as they are. A drag past the pane's top or bottom scrolls its history, faster the further past it the pointer is, for as long as the button is held. The selection stays on its text while output arrives or the pane scrolls.

Drag past the top or bottom edge of the pane to scroll while you select. The TUI copies the selection when you let go of the button, and the status bar says how many characters it copied. The selection stays shown until the next click, a key typed or a paste into the pane, or until its text is gone: erased, written over, or dropped off the top of the history. The desktop app copies it with `cmd-c` (`ctrl-shift-c` on Linux). Only the client you select in shows the selection. In copy mode, and in a pane whose holder is from twyx 0.2 or earlier, a selection covers only the cells on screen, and a wrapped line copies as several. See [the config](/reference/config/#clipboard) for how the copy reaches the clipboard.

#### Open a URL or a path

A click with `ctrl` held on a URL or a file path in a pane opens it; `alt` does the same, for terminals that keep `ctrl`-click for themselves. In the desktop app it is `cmd`-click on macOS and `ctrl`-click on Linux. The click works on any pane, focused or not, and a drag with the modifier held still selects.

- A URL is one that starts with `http://`, `https://`, `file://`, `ssh://`, `git://` or `www.`. Punctuation after it, such as `.,;:!?` and quotes, is left off, and so is a closing bracket with no opening one in the URL, so `(see https://example.com/a_(b)).` opens `https://example.com/a_(b)`.
- A path is relative, such as `src/main.rs`, `./a` or `../b`, absolute, or under `~/`, with a line and a column after it if there are: `src/main.rs:12`, `src/main.rs:12:5`, grep's `src/main.rs:12:text`, `main.cs(12,5)`, and Python's `File "main.py", line 12` and Perl's `at main.pl line 12`. A word with no `/`, no `.` and no line number is no path.
- The holder gives the whole line under the pointer, so a URL or a path that wrapped onto the next row opens whole from either row. In a pane whose holder is from twyx 0.2 or earlier, only the row on screen counts.

A URL opens with `open` on macOS and `xdg-open` elsewhere. When the TUI runs over SSH (`SSH_CONNECTION` or `SSH_TTY` is set), the browser you see is on another machine, so the TUI copies the URL instead and the status bar says so. Only `http`, `https` and `file` URLs open; another scheme, such as `ssh://`, is copied.

A path opens in the Neovim of the pane's workspace at its line, or in a new Neovim beside the pane when none runs, as "open a file" does. The daemon looks for it in the directory the pane is in now, the one its shell went to with `cd`, then in the workspace's directory; a path from a Git diff, as `a/src/main.rs`, is found without its `a/` or `b/`. A path that names no file says so in the status bar.

A program that asked for the mouse, such as Neovim with `mouse` set, gets its own `ctrl`-click and `alt`-click: Neovim jumps to a tag on `ctrl`-click. Hold `shift` too to open what is under the pointer instead, as `shift` makes a drag select. In the desktop app on macOS `cmd`-click is always twyx's, since a program never sees `cmd`.

The TUI cannot see `cmd`: mouse reports carry no `cmd`, and most terminals keep `cmd`-click and open URLs themselves, but they see only the part of a URL on one row of a pane. A link a program printed with OSC 8 goes to your terminal, which opens it in its own way; the desktop app shows its target first. Nothing is underlined while the modifier is held, except an OSC 8 link under the pointer in the desktop app.

## Text fields

Every line you type in, in both clients, edits the same way: a prompt such as rename tab or a commit message, each field of a form such as new task, and the query of the palette, the switcher, quick open and find in files. The keys are a shell's:

| Key | Does |
|---|---|
| `left`, `right`, `ctrl-b`, `ctrl-f` | move one character |
| `home`, `end`, `ctrl-a`, `ctrl-e` | move to the start or the end |
| `alt-b`, `alt-f`, `ctrl-left`, `ctrl-right`, `alt-left`, `alt-right` | move one word back or on |
| `backspace`, `ctrl-h` | delete the character before the cursor |
| `delete`, `ctrl-d` | delete the character at the cursor |
| `ctrl-w` | delete back to a blank: the word before the cursor and its punctuation |
| `alt-backspace`, `ctrl-backspace` | delete back to the start of a word |
| `alt-d`, `ctrl-delete`, `alt-delete` | delete on to the end of a word |
| `ctrl-u` | delete from the start to the cursor |
| `ctrl-k` | delete from the cursor to the end |

A word is letters and digits, as in readline, so `alt-backspace` takes `rs` from `src/main.rs` where `ctrl-w` takes all of it. A wide character, an emoji or a letter with its accents moves and deletes as one. `enter`, `esc` and `tab` keep their meaning in each dialog, and `up` and `down` move through a list or between the fields of a form. In the TUI without the kitty keyboard protocol, most terminals send `ctrl-backspace` as `ctrl-h`, which deletes one character.

A value twyx fills in for you, such as the tab's name in rename tab or the agent and the count in new task, starts selected. The first character you type replaces it, and so does a paste. `backspace` or `delete` clears it. Any other key keeps it and works as usual: `end` and then typing adds to it, and `ctrl-w` deletes its last word. The `~/` that open project starts with is not selected: what you type goes on from it.

The `from` field of new task takes a ref, or a GitHub issue or pull request by number or URL. When you enter the field, it lists the open ones. Type to filter the list, choose with `up` and `down`, and take one with `enter` or `tab`. An issue fills the name and the prompt, which you can edit. The whole prompt shows under the fields; `pageup` and `pagedown` scroll it. `enter` starts the task only after the end of the prompt was on screen, and until then scrolls it.

A paste goes in at the cursor as one line: line breaks at its end are left off, a line break inside it and a tab become a space, and other control characters are dropped.

While a field is open, the TUI shows your terminal's cursor in it as a bar, so an input method for Chinese, Japanese or Korean opens its window there. A line longer than the field scrolls to keep the cursor in view.

Otherwise your terminal's cursor stays where the focused pane has its cursor, even when the program hides it, as Claude Code and Codex do while they draw their own. So an input method's window, and the keyboard of a phone over SSH, open where the program types, not at a random spot.

## Change a key

Put bindings in `~/.config/twyx/config.toml`. A binding replaces the default for the same key in the same mode, and `none` removes it.

```toml
[keys]
prefix = "ctrl-a"

[keys.pane]
v = "split-right"
s = "none"
```

A key is a character (`h`, `H`, `|`), a name (`enter`, `tab`, `esc`, `space`, `backspace`, `delete`, `insert`, `home`, `end`, `pageup`, `pagedown`, `up`, `down`, `left`, `right`, `f1` to `f35`), and any of `ctrl-`, `alt-` and `shift-` before it. A shifted character is its own key: write `H`, not `shift-h`.

The tables are `[keys.normal]` for [keys without the prefix](#keys-without-the-prefix), `[keys.command]`, `[keys.pane]`, `[keys.tab]`, `[keys.resize]`, `[keys.move]`, `[keys.floating]`, `[keys.copy]` and `[keys.workspace]`, one per mode below. Copy mode has its own commands, the ones that start with `copy-`: `[keys.copy]` takes only those, and no other mode takes them.

```toml
[keys.copy]
Y = "copy-yank"
N = "none"
```

You cannot bind the prefix or `esc` in a mode, nor `ctrl-[`, which is `esc`.

A binding can also [run a program](#run-a-program) instead of a command.

A binding with a wrong key or command, or one twyx cannot make, is skipped: that key keeps its default, and every other setting in the file applies. The status bar names the first skipped binding with its line and the reason, and `twyx daemon status` lists them all. A wrong prefix is skipped the same way, and the prefix stays `ctrl-g`. Any other error, such as a table that is not a mode or a file that is not TOML, keeps the last good config, or gives the defaults when twyx starts; see [config](/reference/config/).

### Keys without the prefix

`[keys.normal]` binds keys that work without the prefix, while no mode is open. Such a key is twyx's and never reaches a pane; every other key still does. In a mode, a key is that mode's. `ctrl-g ?` lists your keys without the prefix first.

There are none by default, because programs in panes use these chords too: `alt-l` lowercases a word in bash and zsh, `alt-b` and `alt-f` move by words, `ctrl-r` searches the history, and many Neovim setups map `alt` and `ctrl` chords of their own. Once twyx takes a chord, no pane gets it. A key without the prefix needs `ctrl` or `alt`, or is `f1` to `f35`, so text you type still reaches the pane; the prefix and `esc` cannot be one either.

This set is close to Zellij's keys without a mode. Paste it into your config and change what clashes with your programs:

```toml
[keys.normal]
"alt-h" = "focus-left"
"alt-j" = "focus-down"
"alt-k" = "focus-up"
"alt-l" = "focus-right"
"alt-n" = "split-right"
"alt-f" = "toggle-floating"
"alt-z" = "toggle-zoom"
"alt-[" = "previous-tab"
"alt-]" = "next-tab"
```

A mode key, such as `"alt-r" = "mode-resize"`, opens its mode without the prefix. In a terminal without the kitty keyboard protocol, `alt-[` is the start of the bytes the terminal sends for other keys, so a key typed fast after it can join it; there, choose another key.

### Run a program

A binding can run a program in a new pane, in any table but `[keys.copy]`:

```toml
[keys.command]
g = { run = "lazygit", place = "float" }

[keys.normal]
"alt-t" = { run = ["htop", "-d", "10"], place = "tab", cwd = "workspace" }
```

| Key | Values | Default |
|---|---|---|
| `run` | the program and its arguments, as a string or an array | none: it must be there |
| `place` | `float`, `right`, `down` or `tab` | `float` |
| `cwd` | `pane`, the directory the focused pane is in now, or `workspace`, the workspace's directory | `pane` |

An array is the program and its arguments as they are. A string is split into words as a shell splits them, with its quotes and backslashes, but no shell runs it: `$HOME`, `~`, `*`, `|` and `;` stay as you typed them. For those, run a shell: `run = ["sh", "-c", "git log | less"]`. The daemon finds the program on its own `PATH`.

The new pane takes the focus, and the mode closes. When the program ends, its pane stays with what it showed last: `ctrl-g p a` runs it again, and `ctrl-g x` closes it. The key sheet shows the program on its key.

## Review view

These keys work while a review leaf has the focus. They are fixed. The view shows them on its last three rows.

| Key | Action |
|---|---|
| `j` `k` | next and previous file |
| `n` `p` | next and previous hunk |
| `space`, `enter` | mark the hunk reviewed |
| `f` | mark the file reviewed |
| `s` | one side or two sides |
| `c` | add a note on the hunk |
| `S` | send your notes and the kept ones to an agent pane |
| `r` | read the review again |
| `a` `A` | stage the hunk, the file |
| `u` `U` | unstage the hunk, the file |
| `+` `-` | stage, unstage every change |
| `R` | stage the files whose changes are all reviewed |
| `C` | commit the staged changes; the hooks run in a new tab |
| `P` | push the branch, after you confirm; the first push sets the upstream |
| `O` | open a pull request with `gh` |
| `g` | start an agent that reviews the changes |
| `]` `[` | next and previous proposed note |
| `y` | keep the proposed note |
| `e` | edit the proposed note and keep it |
| `d` | dismiss the proposed note |

`g` asks for the agent kind and for a line to add to the prompt. The agent starts in a new tab of the worktree. Its findings show as proposed notes on the lines they are about, with the agent's name. The file list counts the proposed notes of each file. twyx sends a proposed note to no agent until you keep it. A finding that repeats one you decided on does not come back.

When the agent ends its turn, the inbox gets one item with the number of findings. The prompt tells the agent to change no file. twyx does not enforce that, but the item says when the source changed during the review. `enter` on the item opens the review.

## Checks

`ctrl-g e` lists the checks of the worktree. In the list, `enter` runs the check, `o` shows its last run's pane, `x` cancels a running check, and `t` asks to trust the repository's check file.

## Landing

`ctrl-g L` shows the landing of the worktree. In the view, `m` merges, `w` watches the branch's pull request or stops, `f` sends the failure to the worktree's agent, `c` sends the open comments and `enter` sends the one under the cursor. `u` fixes until ready, `P` pushes the branch, `O` opens a pull request, and `x` removes the worktree after the merge. In the inbox, `enter` on a landing opens the view, or the removal once the branch landed. See [`[landing]`](/reference/config/#landing).

## Loops

`new-loop` in the palette starts a loop in the worktree: the agent kind, the cap, the gate checks and the prompt. In the inbox, `c` moves a loop's item on: it runs the approved step, or a fresh step after a block or the cap, which grants the cap's steps again. `a` types an answer that the next step's prompt starts with; it shows when the step's session is not there to answer in.

## Files

`ctrl-g o` lists the files of the workspace. Type to narrow the list, and `enter` opens the file: a Markdown file as a document, any other file in Neovim. `ctrl-g /` finds text in the files: type the text, and `enter` opens the chosen line in Neovim. A query with no capital letter ignores case. The list has the tracked files and the untracked files that Git does not ignore. In a directory that is not a Git repository, the list has the files that its ignore files do not hide. The default workspace, at your home directory, has no file list: open a project first.

twyx opens the file in the Neovim of a pane in the workspace. With no Neovim in the workspace, it starts Neovim in a new pane.

In the desktop client, `ctrl-g F` shows the file tree in the sidebar and gives it the keys. In the tree, `j` and `k` move, `enter` opens a directory or opens a file, `l` opens a directory, `h` closes it or goes to its parent, and `esc` gives the keys back to the panes. The TUI has no file tree.

## Documents

A document shows a Markdown file in a tab of its own. `twyx open README.md` opens one from the shell. The document reads the file again when it changes.

| Key | Action |
|---|---|
| `j` `k`, `down` `up` | scroll a line |
| `space`, `page down`, `ctrl-d` | next page |
| `page up`, `ctrl-u` | previous page |
| `g` `G`, `home` `end` | top, end |
| `tab`, `shift-tab` | choose the next or previous link |
| `enter` | follow the chosen link |
| `esc` | drop the chosen link |
| `e` | open the file in Neovim |
| `a` | load the remote images, or hide them again (desktop) |

A link to a Markdown file in the project opens it as a document. A link to another file in the project opens it in Neovim. A link to a heading goes to the heading. A link to an `http` or `https` address shows the address first; `enter` again opens it in the browser, and any other key cancels. Over SSH, the TUI copies the address to the clipboard instead.

HTML in a document shows as its source and never runs. Images and links to files outside the project do not open. A remote image loads only after you press `a`, and only for that document while it is open. The TUI shows each image as its description.
