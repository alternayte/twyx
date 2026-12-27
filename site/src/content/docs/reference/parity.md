---
title: "TUI and desktop"
description: "Each feature and its level in the terminal client and in the desktop app."
sidebar:
  order: 9
---

twyx has two clients: the TUI and the desktop app. Both attach to the same daemon and use the same keymap. This page lists each feature and its level in each client.

- **full**: the feature works as described.
- **partial**: some of the feature works. The note says what is missing.
- **none**: the client does not have the feature. The note says why.

## Panes and layout

| Feature | TUI | Desktop |
|---|---|---|
| Tabs: new, close, rename, go to by number | full | full |
| Nested splits, focus, resize, swap | full | full |
| Stacked panes | full | full |
| Floating panes: new, move, resize | full | full |
| Zoom | full | full |
| A zoomed pane marked on its tab and on its frame | full | partial: on its tab only |
| Click a tab, the wheel over the tab bar, drag a tab to move it | full | full |
| Move a tab left or right with a key | full | full |
| Ask before closing a pane or a tab that runs a program | full | full |
| Drag a pane by its title to split, stack or float it | none | full |
| Drag a rule between panes to resize | full | full |
| Copy mode with search | full | full |
| Select text with the mouse and copy it, as the engine has it: a wrapped line as one line | full | full |
| Double click for a word, triple click for a line | full | full |
| A drag past the pane's edge scrolls its history | full | full |
| Copy on release, with a note of what was copied | full | none: `cmd-c` copies |
| Mouse wheel to the pane | full | full |
| Wheel scrollback without copy mode, on the pane under the pointer, with its position and `N new` on the frame | full | full: a trackpad moves the text with the fingers |
| Open a link from pane output (OSC 8) | full: your terminal opens it | full: cmd-click shows the target first |
| Click a plain URL or a `file:line` path in pane output, wrapped or not, to open it in the browser or in Neovim | full: `ctrl`-click or `alt`-click; over SSH the URL is copied | full: `cmd`-click, `ctrl`-click on Linux |
| Underline a URL or a path while the modifier is held | none: the TUI does not see the modifier alone | none: only OSC 8 links are underlined |
| Files dropped on a pane paste their paths, quoted for a shell | none: your terminal pastes them, into the focused pane | full |
| Two clients on one tab, with the size lease | full | full |
| A scroll position, copy cursor, selection and search for each client | full | full |

## Projects and workspaces

| Feature | TUI | Desktop |
|---|---|---|
| Sidebar: projects, worktrees, workspaces, panes, agents | full | full |
| Sidebar opens by itself when an agent runs | full, from 140 columns | none: it is open from the start |
| Pane names from the agent, the program or the directory | full | full |
| Agent state as a word in the sidebar, palette and switcher | full | full |
| Prefix in the status bar | full | full |
| Hint bar for the open mode, the way out first | full | full |
| Status marks and their roll-up | full | full |
| Worktree actions: new, remove, set up | full | full |
| Workspace switcher | full | full |
| Recipes | full | full |
| New task | full | full |

## Agents and the inbox

| Feature | TUI | Desktop |
|---|---|---|
| Inbox list: jump, mark unread, dismiss | full | full |
| Inbox in the sidebar | none: the inbox list shows it | full |
| Notifications | full: OSC 9 or OSC 777 and the bell | full: OS notification and sound |
| A pane's own bell | full: rings the terminal's bell and marks the tab and the sidebar | full: rings the system's bell, and marks the same; on Wayland it rings only where the compositor has a system bell |
| Following light and dark | full: mode 2031, else on focus | full: the system appearance |
| Command for an inbox item while you are away | full: the daemon runs it | full: the daemon runs it |
| Unread count on the Dock icon | none: a terminal has no Dock icon | full on macOS |
| Resume agent sessions | full | full |
| Agent integrations offer | full | full |

## Review and checks

| Feature | TUI | Desktop |
|---|---|---|
| File list with review state | full | full |
| Unified diff | full | full |
| Side-by-side diff | partial: only when the pane is wide enough | full |
| Line numbers in the diff | none | full |
| Syntax highlighting | none | full |
| Hunk navigation and mark reviewed | full | full |
| Notes and send to agent | full | full |
| Stage, commit, push, pull request | full | full |
| Checks: run, cancel, output, trust | full | full |

## Files and documents

| Feature | TUI | Desktop |
|---|---|---|
| File tree | none: by design, quick open opens files | full |
| Quick open | full | full; the palette also lists the files |
| Find in files | full | full |
| Markdown documents: headings, lists, task lists, tables, code, links, reload on change | full | full |
| Images in documents | partial: the description shows; a terminal shows no picture | full |
| Syntax highlighting in document code | none | full |
| Open in Neovim | full | full |

## Chrome

| Feature | TUI | Desktop |
|---|---|---|
| Command palette | full | full |
| Key sheet | full | full |
| Themes from `[theme]` | full: on the terminal's own colours | full: on the app's own paper |
| Config reload | full | full |
| Motion: travelling focus, tab and selection marks, mark cross-fade | none: the TUI stays still | full |
| Reduced motion | not needed | full |
| One pane at a time on a narrow screen | full: below 60 columns | none: the window has a smallest size |
| Other machines over SSH in one client: sidebar groups, one inbox, reconnect | full | full |
| Runs in an SSH session | full | none: add the machine to the desktop app |
