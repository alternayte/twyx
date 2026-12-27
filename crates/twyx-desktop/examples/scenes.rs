//! Renders the desktop window to PNG files without a screen: GPUI's headless
//! renderer draws the real window, driven by keys and clicks, against a real
//! daemon. For a person to look at, where no screen can be captured: over
//! SSH, on a locked screen, in CI.
//!
//!     TWYX_BINARY=target/debug/twyx cargo run -p twyx-desktop --example scenes -- <dir>
//!
//! Point `XDG_RUNTIME_DIR`, `XDG_STATE_HOME` and `XDG_CONFIG_HOME` at empty
//! directories, or the window attaches to your own daemon and changes your
//! layout.

#[path = "../src/dock.rs"]
mod dock;
#[allow(dead_code)]
#[path = "../src/highlight.rs"]
mod highlight;
#[allow(dead_code)]
#[path = "../src/keys.rs"]
mod keys;
#[allow(dead_code, unused_imports)]
#[path = "../src/paint.rs"]
mod paint;
#[allow(dead_code)]
#[path = "../src/panes.rs"]
mod panes;
#[allow(dead_code)]
#[path = "../src/terminal/mod.rs"]
mod terminal;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use gpui::{
    AnyWindowHandle, AppContext, ExternalPaths, FileDropEvent, HeadlessAppContext, Keystroke,
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput,
    Point, ScrollDelta, ScrollWheelEvent, point, px, size,
};

/// Lets the window and the daemon run for `wait`, then draws a frame.
fn pump(cx: &mut HeadlessAppContext, window: AnyWindowHandle, wait: Duration) -> Result<()> {
    let end = Instant::now() + wait;
    while Instant::now() < end {
        cx.advance_clock(Duration::from_millis(10));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    cx.update_window(window, |_, window, _| window.refresh())?;
    cx.run_until_parked();
    Ok(())
}

fn keys(cx: &mut HeadlessAppContext, window: AnyWindowHandle, keys: &[&str]) -> Result<()> {
    for key in keys {
        let keystroke = Keystroke::parse(key).with_context(|| format!("parse key {key}"))?;
        cx.update_window(window, |_, window, cx| {
            window.dispatch_keystroke(keystroke, cx);
        })?;
        pump(cx, window, Duration::from_millis(150))?;
    }
    Ok(())
}

/// One mouse event at a window point.
fn mouse(cx: &mut HeadlessAppContext, window: AnyWindowHandle, event: PlatformInput) -> Result<()> {
    cx.update_window(window, |_, window, cx| {
        window.dispatch_event(event, cx);
    })?;
    pump(cx, window, Duration::from_millis(150))
}

fn down(at: Point<Pixels>) -> PlatformInput {
    down_with(at, Modifiers::default())
}

fn down_with(at: Point<Pixels>, modifiers: Modifiers) -> PlatformInput {
    PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: at,
        modifiers,
        click_count: 1,
        first_mouse: false,
    })
}

/// A wheel turn of `lines` at a window point; positive scrolls back.
fn wheel(at: Point<Pixels>, lines: f32) -> PlatformInput {
    PlatformInput::ScrollWheel(ScrollWheelEvent {
        position: at,
        delta: ScrollDelta::Lines(point(0.0, lines)),
        ..ScrollWheelEvent::default()
    })
}

fn drag_to(at: Point<Pixels>) -> PlatformInput {
    PlatformInput::MouseMove(MouseMoveEvent {
        position: at,
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::default(),
    })
}

fn up(at: Point<Pixels>) -> PlatformInput {
    PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position: at,
        modifiers: Modifiers::default(),
        click_count: 1,
    })
}

/// A point in the window, `x` from the tab area's left edge, right of the
/// docked sidebar.
fn at(x: f32, y: f32) -> Point<Pixels> {
    point(px(twyx_core::theme::DESKTOP.sidebar + x), px(y))
}

fn click(cx: &mut HeadlessAppContext, window: AnyWindowHandle, at: Point<Pixels>) -> Result<()> {
    mouse(cx, window, down(at))?;
    mouse(cx, window, up(at))
}

fn shot(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
    out: &Path,
    name: &str,
) -> Result<()> {
    pump(cx, window, Duration::from_millis(600))?;
    let path = out.join(format!("{name}.png"));
    cx.capture_screenshot(window)?
        .save(&path)
        .with_context(|| format!("write {}", path.display()))?;
    println!("{}", path.display());
    Ok(())
}

/// Types text and enter. GPUI reads a typed dash as a separator, so the text
/// has none.
fn type_line(cx: &mut HeadlessAppContext, window: AnyWindowHandle, text: &str) -> Result<()> {
    for character in text.chars() {
        let key = match character {
            ' ' => "space".to_owned(),
            other => other.to_string(),
        };
        let mut keystroke = Keystroke::parse(&key)?;
        keystroke.key_char = Some(character.to_string());
        cx.update_window(window, |_, window, cx| {
            window.dispatch_keystroke(keystroke, cx);
        })?;
    }
    keys(cx, window, &["enter"])
}

/// Two panes: the top one scrolled back under the pointer while the bottom
/// one has the focus, output that arrives meanwhile, typing, copy mode, and a
/// drag past the top edge.
fn scroll(cx: &mut HeadlessAppContext, window: AnyWindowHandle, out: &Path) -> Result<()> {
    // The escape before this left a shell with vi keys in its command mode;
    // a new prompt takes text.
    keys(cx, window, &["enter"])?;
    type_line(cx, window, "seq 300; sleep 9; seq 301 312")?;
    keys(cx, window, &["ctrl-g", "p", "d", "escape"])?;
    pump(cx, window, Duration::from_secs(1))?;
    let top = at(200.0, 300.0);
    for _ in 0..10 {
        mouse(cx, window, wheel(top, 1.0))?;
    }
    shot(cx, window, out, "s1-top-scrolled-bottom-focused")?;
    type_line(cx, window, "echo to the bottom")?;
    pump(cx, window, Duration::from_secs(7))?;
    shot(cx, window, out, "s2-typed-bottom-new-output-top")?;
    click(cx, window, top)?;
    type_line(cx, window, "echo hello")?;
    shot(cx, window, out, "s3-typed-top-is-live")?;
    for _ in 0..5 {
        mouse(cx, window, wheel(top, 1.0))?;
    }
    keys(cx, window, &["ctrl-g", "c", "k", "k", "v", "k", "k"])?;
    shot(cx, window, out, "s4-copy-mode-at-the-view")?;
    keys(cx, window, &["escape"])?;
    // Out of the window's top, and held there.
    mouse(cx, window, down(top))?;
    mouse(cx, window, drag_to(at(200.0, 100.0)))?;
    mouse(cx, window, drag_to(at(200.0, -20.0)))?;
    pump(cx, window, Duration::from_secs(1))?;
    shot(cx, window, out, "s5-dragged-past-the-top")?;
    mouse(cx, window, up(at(200.0, -20.0)))?;
    keys(cx, window, &["cmd-c"])?;
    pump(cx, window, Duration::from_millis(500))?;
    let copied = cx.update(|cx| cx.read_from_clipboard().and_then(|item| item.text()));
    let copied = copied.context("the selection on the clipboard")?;
    let lines: Vec<&str> = copied.lines().collect();
    println!(
        "copied {} lines: {:?} to {:?}",
        lines.len(),
        lines.first(),
        lines.last()
    );
    Ok(())
}

/// What tells panes apart: shells in one directory over two tabs, Neovim, and
/// then what takes the focus from them.
fn names(cx: &mut HeadlessAppContext, window: AnyWindowHandle, out: &Path) -> Result<()> {
    keys(cx, window, &["enter"])?;
    keys(cx, window, &["ctrl-g", "n"])?;
    keys(cx, window, &["ctrl-g", "p", "d", "escape"])?;
    keys(cx, window, &["ctrl-g", "t", "n", "escape"])?;
    keys(cx, window, &["ctrl-g", "n"])?;
    pump(cx, window, Duration::from_secs(1))?;
    shot(cx, window, out, "n1-five-shells")?;
    type_line(cx, window, "nvim")?;
    shot(cx, window, out, "n2-neovim")?;
    keys(cx, window, &["ctrl-g", ":"])?;
    shot(cx, window, out, "n3-palette")?;
    keys(cx, window, &["escape", "ctrl-g", "?"])?;
    shot(cx, window, out, "n4-keys")?;
    keys(cx, window, &["escape", "ctrl-g", "i"])?;
    shot(cx, window, out, "n5-inbox")?;
    keys(cx, window, &["escape", "ctrl-g", "c"])?;
    shot(cx, window, out, "n6-copy-mode")
}

/// What the daemon already has open, such as agents a TUI started.
fn open(cx: &mut HeadlessAppContext, window: AnyWindowHandle, out: &Path) -> Result<()> {
    shot(cx, window, out, "o1-open")?;
    keys(cx, window, &["ctrl-g", "s"])?;
    shot(cx, window, out, "o2-switcher")
}

/// The newest landing in the inbox of a daemon that has one: its item, its
/// view, and the question before the merge.
fn landing(cx: &mut HeadlessAppContext, window: AnyWindowHandle, out: &Path) -> Result<()> {
    keys(cx, window, &["ctrl-g", "i"])?;
    shot(cx, window, out, "l1-inbox")?;
    keys(cx, window, &["enter"])?;
    pump(cx, window, Duration::from_secs(1))?;
    shot(cx, window, out, "l2-landing")?;
    keys(cx, window, &["m"])?;
    shot(cx, window, out, "l3-merge")?;
    keys(cx, window, &["escape"])
}

/// A review by the default agent: its form, its findings and its inbox item.
fn reviewer(cx: &mut HeadlessAppContext, window: AnyWindowHandle, out: &Path) -> Result<()> {
    keys(cx, window, &["ctrl-g", "v"])?;
    pump(cx, window, Duration::from_secs(1))?;
    keys(cx, window, &["g", "c", "r", "i", "t", "i", "c"])?;
    shot(cx, window, out, "a1-reviewer")?;
    keys(cx, window, &["enter"])?;
    pump(cx, window, Duration::from_secs(8))?;
    shot(cx, window, out, "a2-findings")?;
    keys(cx, window, &["]", "e"])?;
    shot(cx, window, out, "a3-edit")?;
    keys(cx, window, &["escape"])
}

/// The new task form: the open items, an issue taken, and its whole prompt.
fn task(cx: &mut HeadlessAppContext, window: AnyWindowHandle, out: &Path) -> Result<()> {
    keys(cx, window, &["ctrl-g", "w", "down"])?;
    shot(cx, window, out, "t0-ports")?;
    keys(cx, window, &["t", "shift-tab", "shift-tab", "shift-tab"])?;
    pump(cx, window, Duration::from_secs(1))?;
    keys(cx, window, &["down", "down"])?;
    shot(cx, window, out, "t1-items")?;
    keys(cx, window, &["enter"])?;
    pump(cx, window, Duration::from_secs(1))?;
    shot(cx, window, out, "t2-issue")?;
    keys(cx, window, &["shift-tab", "shift-tab", "pagedown"])?;
    shot(cx, window, out, "t3-prompt")?;
    keys(cx, window, &["escape"])
}

/// The smallest window: every mode's way out, and a key sheet that does not
/// fit.
fn smallest(cx: &mut HeadlessAppContext, window: AnyWindowHandle, out: &Path) -> Result<()> {
    keys(cx, window, &["ctrl-g", "c"])?;
    shot(cx, window, out, "m1-copy-mode")?;
    keys(cx, window, &["escape", "ctrl-g", "b", "ctrl-g", "c"])?;
    shot(cx, window, out, "m2-copy-mode-no-sidebar")?;
    keys(cx, window, &["escape", "ctrl-g", "?"])?;
    shot(cx, window, out, "m3-keys")?;
    keys(cx, window, &["end"])?;
    shot(cx, window, out, "m4-keys-end")
}

/// Another machine from the config, in the sidebar, the switcher and the
/// inbox; its workspace in view, a file dropped on its pane, and the
/// reconnect dialog once its connection is lost, for which there are twenty
/// seconds after the fifth picture.
fn machines(cx: &mut HeadlessAppContext, window: AnyWindowHandle, out: &Path) -> Result<()> {
    shot(cx, window, out, "h1-two-machines")?;
    keys(cx, window, &["ctrl-g", "s"])?;
    shot(cx, window, out, "h2-switcher")?;
    keys(cx, window, &["escape", "ctrl-g", "i"])?;
    shot(cx, window, out, "h3-inbox")?;
    keys(cx, window, &["enter"])?;
    pump(cx, window, Duration::from_secs(2))?;
    shot(cx, window, out, "h4-other-machine")?;
    let drop = |event| PlatformInput::FileDrop(event);
    let position = at(300.0, 300.0);
    let paths = ExternalPaths(vec![std::path::PathBuf::from("/tmp/a file")].into());
    mouse(cx, window, drop(FileDropEvent::Entered { position, paths }))?;
    mouse(cx, window, drop(FileDropEvent::Pending { position }))?;
    mouse(cx, window, drop(FileDropEvent::Submit { position }))?;
    shot(cx, window, out, "h5-drop-refused")?;
    pump(cx, window, Duration::from_secs(20))?;
    shot(cx, window, out, "h6-offline")?;
    keys(cx, window, &["ctrl-g", "w", "enter"])?;
    shot(cx, window, out, "h7-reconnect")
}

/// The pictures of the docs site, against the daemon that
/// `site/shots/scenes.ts` sets up: agents at work in three workspaces.
fn docs(cx: &mut HeadlessAppContext, window: AnyWindowHandle, out: &Path) -> Result<()> {
    shot(cx, window, out, "desktop")?;
    keys(cx, window, &["ctrl-g", ":"])?;
    keys(cx, window, &["w", "o", "r", "k"])?;
    shot(cx, window, out, "desktop-palette")?;
    keys(cx, window, &["escape", "ctrl-g", "i"])?;
    shot(cx, window, out, "desktop-inbox")?;
    // The lower right pane by its title, over the middle of the left one.
    keys(cx, window, &["escape"])?;
    mouse(cx, window, down(at(700.0, 412.0)))?;
    mouse(cx, window, drag_to(at(260.0, 200.0)))?;
    mouse(cx, window, drag_to(at(60.0, 300.0)))?;
    shot(cx, window, out, "desktop-drag")?;
    // Back where it was, so the layout stays.
    mouse(cx, window, drag_to(at(700.0, 412.0)))?;
    mouse(cx, window, up(at(700.0, 412.0)))?;
    keys(cx, window, &["ctrl-g", "v"])?;
    pump(cx, window, Duration::from_secs(2))?;
    keys(cx, window, &["j"])?;
    pump(cx, window, Duration::from_secs(1))?;
    shot(cx, window, out, "desktop-review")?;
    keys(cx, window, &["ctrl-g", "shift-f"])?;
    pump(cx, window, Duration::from_secs(1))?;
    keys(cx, window, &["j", "enter"])?;
    pump(cx, window, Duration::from_secs(1))?;
    shot(cx, window, out, "desktop-files")
}

fn main() -> Result<()> {
    let out = std::path::PathBuf::from(std::env::args().nth(1).context("an output directory")?);
    let text = gpui_platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(
        text,
        Arc::new(()),
        gpui_platform::current_headless_renderer,
    );
    cx.update(|cx| cx.set_reduce_motion(true));
    let file = twyx_core::paths::Paths::discover()?
        .config
        .join("config.toml");
    let watch = twyx_core::config::Watch::new(&file);
    let scenes = std::env::args().nth(2);
    let [width, height] = match scenes.as_deref() {
        Some("smallest") => twyx_core::theme::DESKTOP.window_min,
        _ => [1280.0, 800.0],
    };
    let window: AnyWindowHandle = cx
        .open_window(size(px(width), px(height)), |window, cx| {
            cx.new(|cx| {
                terminal::Terminal::new(
                    window,
                    cx,
                    twyx_core::config::load(&file).unwrap_or_default(),
                    Some(watch),
                    None,
                )
            })
        })?
        .into();
    let cx = &mut cx;
    pump(cx, window, Duration::from_secs(3))?;
    // The first window offers the agent integrations when any is on PATH; the
    // docs' daemon has none to offer.
    if scenes.as_deref() != Some("docs") {
        keys(cx, window, &["escape"])?;
    }
    // The second argument renders only the scenes of one subject.
    match scenes.as_deref() {
        Some("review") => return review(cx, window, &out, &file),
        Some("scroll") => return scroll(cx, window, &out),
        Some("names") => return names(cx, window, &out),
        Some("open") => return open(cx, window, &out),
        Some("landing") => return landing(cx, window, &out),
        Some("reviewer") => return reviewer(cx, window, &out),
        Some("task") => return task(cx, window, &out),
        Some("machines") => return machines(cx, window, &out),
        Some("docs") => return docs(cx, window, &out),
        Some("smallest") => return smallest(cx, window, &out),
        _ => {}
    }
    shot(cx, window, &out, "1-one-pane")?;
    keys(cx, window, &["ctrl-g", "n"])?;
    keys(cx, window, &["ctrl-g", "p", "d", "escape"])?;
    shot(cx, window, &out, "2-three-panes")?;
    click(cx, window, at(100.0, 300.0))?;
    shot(cx, window, &out, "3-clicked-left")?;
    // The bottom right pane by its title, to the left pane's left edge.
    mouse(cx, window, down(at(830.0, 410.0)))?;
    mouse(cx, window, drag_to(at(30.0, 300.0)))?;
    shot(cx, window, &out, "4-moving")?;
    mouse(cx, window, up(at(30.0, 300.0)))?;
    shot(cx, window, &out, "5-dropped-beside")?;
    // The right pane by its title, to the middle of the leftmost one.
    mouse(cx, window, down(at(900.0, 40.0)))?;
    mouse(cx, window, drag_to(at(160.0, 400.0)))?;
    shot(cx, window, &out, "6-moving-to-stack")?;
    mouse(cx, window, up(at(160.0, 400.0)))?;
    shot(cx, window, &out, "7-stacked")?;
    keys(cx, window, &["ctrl-g", "z"])?;
    shot(cx, window, &out, "8-zoom")?;
    keys(cx, window, &["ctrl-g", "z"])?;
    keys(cx, window, &["ctrl-g", "p", "f", "escape"])?;
    shot(cx, window, &out, "9-floating")?;
    // `n` ends tab mode, so an escape here would reach the new shell, which
    // reads it with the next key as one meta key.
    keys(cx, window, &["ctrl-g", "t", "n"])?;
    shot(cx, window, &out, "10-new-tab")?;

    // The palette narrows as you type; enter runs the choice.
    let (palette, copy) = if cfg!(target_os = "macos") {
        (&["cmd-shift-p"][..], "cmd-c")
    } else {
        (&["ctrl-g", ":"][..], "ctrl-shift-c")
    };
    keys(cx, window, palette)?;
    keys(cx, window, &["s", "p", "l", "i", "t", " ", "d"])?;
    shot(cx, window, &out, "10a-palette")?;
    keys(cx, window, &["enter"])?;
    shot(cx, window, &out, "10b-palette-ran")?;
    keys(cx, window, &["ctrl-g", "s"])?;
    shot(cx, window, &out, "10c-switcher")?;
    keys(cx, window, &["escape"])?;
    // A drag in a shell selects; copy puts the text on the clipboard. The
    // first click focuses the pane.
    click(cx, window, at(20.0, 52.0))?;
    mouse(cx, window, down(at(20.0, 52.0)))?;
    mouse(cx, window, drag_to(at(300.0, 75.0)))?;
    mouse(cx, window, up(at(300.0, 75.0)))?;
    keys(cx, window, &[copy])?;
    shot(cx, window, &out, "10d-selected")?;
    let copied = cx.update(|cx| cx.read_from_clipboard().and_then(|item| item.text()));
    println!("copied: {copied:?}");

    // A link from pane output asks before it opens: Cmd-click on macOS,
    // Ctrl-click on Linux.
    std::fs::write(
        "/tmp/twyxlink.sh",
        "printf '\\033[H\\033[2J\\033]8;;https://example.com/twyx\\033\\\\a link\\033]8;;\\033\\\\\\n'\n",
    )?;
    keys(
        cx,
        window,
        &"sh /tmp/twyxlink.sh"
            .split("")
            .filter(|key| !key.is_empty())
            .map(|key| if key == " " { "space" } else { key })
            .collect::<Vec<_>>(),
    )?;
    keys(cx, window, &["enter"])?;
    pump(cx, window, Duration::from_secs(1))?;
    let link = at(30.0, 52.0);
    let modifiers = if cfg!(target_os = "macos") {
        Modifiers {
            platform: true,
            ..Modifiers::default()
        }
    } else {
        Modifiers {
            control: true,
            ..Modifiers::default()
        }
    };
    mouse(cx, window, drag_to(link))?;
    shot(cx, window, &out, "10e-link-hover")?;
    mouse(cx, window, down_with(link, modifiers))?;
    mouse(cx, window, up(link))?;
    shot(cx, window, &out, "10f-open-link")?;
    keys(cx, window, &["escape"])?;

    // The wheel over a shell scrolls its history back, with no mode, and the
    // frame says how far.
    keys(
        cx,
        window,
        &["s", "e", "q", "space", "3", "0", "0", "enter"],
    )?;
    pump(cx, window, Duration::from_secs(1))?;
    for _ in 0..5 {
        mouse(cx, window, wheel(at(200.0, 200.0), 3.0))?;
    }
    shot(cx, window, &out, "10g-wheel-history")?;
    // Files dropped on the pane paste their quoted paths, which brings it
    // back to its live screen.
    let dropped = at(200.0, 200.0);
    let paths = ["/tmp/plain.txt", "/tmp/it's here"].map(std::path::PathBuf::from);
    mouse(
        cx,
        window,
        PlatformInput::FileDrop(FileDropEvent::Entered {
            position: dropped,
            paths: ExternalPaths(paths.into_iter().collect()),
        }),
    )?;
    mouse(
        cx,
        window,
        PlatformInput::FileDrop(FileDropEvent::Submit { position: dropped }),
    )?;
    shot(cx, window, &out, "10g-files-dropped")?;
    keys(cx, window, &["ctrl-c"])?;
    // A bell rung in a tab out of view marks the tab and its sidebar rows.
    std::fs::write("/tmp/twyxbell.sh", "sleep 2; printf '\\a'\n")?;
    keys(
        cx,
        window,
        &"sh /tmp/twyxbell.sh"
            .split("")
            .filter(|key| !key.is_empty())
            .map(|key| if key == " " { "space" } else { key })
            .collect::<Vec<_>>(),
    )?;
    keys(cx, window, &["enter", "ctrl-g", "1"])?;
    pump(cx, window, Duration::from_secs(3))?;
    shot(cx, window, &out, "10g-bell")?;

    // Open project asks for a directory; tab completes it. GPUI reads a
    // typed dash as a separator, so the name has none.
    let picked =
        repository_at(std::env::temp_dir().join(format!("twyxpicked{}", std::process::id())))?;
    let typed = format!(
        "{}/twyxpick",
        picked.parent().context("a parent")?.display()
    );
    keys(cx, window, &["ctrl-g", "w", "o", "backspace", "backspace"])?;
    let typed: Vec<String> = typed.chars().map(String::from).collect();
    keys(
        cx,
        window,
        &typed.iter().map(String::as_str).collect::<Vec<_>>(),
    )?;
    keys(cx, window, &["tab"])?;
    shot(cx, window, &out, "10h-open-project")?;
    keys(cx, window, &["enter"])?;
    pump(cx, window, Duration::from_secs(2))?;
    shot(cx, window, &out, "10i-project-opened")?;

    // A Git project, opened from the CLI, shows in the sidebar.
    let repo = repository("scenes")?;
    let twyx = std::env::var_os("TWYX_BINARY").context("TWYX_BINARY names the twyx binary")?;
    let opened = std::process::Command::new(twyx)
        .arg("open")
        .arg(&repo)
        .status()
        .context("run twyx open")?;
    anyhow::ensure!(opened.success(), "twyx open {} failed", repo.display());
    pump(cx, window, Duration::from_secs(2))?;
    shot(cx, window, &out, "11-project")?;
    keys(cx, window, &["ctrl-g", "w", "j"])?;
    shot(cx, window, &out, "12-workspace-mode")?;
    keys(cx, window, &["n", "t", "o", "p", "i", "c"])?;
    shot(cx, window, &out, "13-new-worktree")?;
    keys(cx, window, &["enter"])?;
    pump(cx, window, Duration::from_secs(3))?;
    shot(cx, window, &out, "14-worktree-made")?;
    keys(cx, window, &["ctrl-g", "w", "x"])?;
    pump(cx, window, Duration::from_secs(1))?;
    shot(cx, window, &out, "15-remove")?;
    keys(cx, window, &["escape", "ctrl-g", "b"])?;
    shot(cx, window, &out, "16-undocked")?;
    keys(cx, window, &["ctrl-g", "b", "ctrl-g", "?"])?;
    shot(cx, window, &out, "17-keys")?;
    keys(cx, window, &["escape"])?;
    review(cx, window, &out, &file)
}

/// A repository with changes since its base, opened and reviewed.
fn review(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
    out: &Path,
    file: &Path,
) -> Result<()> {
    let repo = repository("review")?;
    std::fs::write(repo.join("README.md"), "scenes\nwith a second line\n")?;
    std::fs::create_dir_all(repo.join("src"))?;
    let body: String = (1..=30)
        .map(|n| format!("pub fn step_{n}(value: u32) -> u32 {{\n    value + {n}\n}}\n\n"))
        .collect();
    std::fs::write(repo.join("src/lib.rs"), &body)?;
    git(&repo, &["add", "src/lib.rs"])?;
    git(
        &repo,
        &[
            "-c",
            "user.name=twyx",
            "-c",
            "user.email=twyx@example.invalid",
            "commit",
            "--quiet",
            "-m",
            "steps",
        ],
    )?;
    let edited = body
        .replace("value + 2\n", "value.saturating_add(2)\n")
        .replace(
            "pub fn step_15(value: u32) -> u32 {\n    value + 15\n}\n",
            "/// Fifteen on, saturating.\npub fn step_15(value: u32) -> u32 {\n    value.saturating_add(15)\n}\n",
        )
        .replace("pub fn step_28(value: u32) -> u32 {\n    value + 28\n}\n\n", "");
    std::fs::write(repo.join("src/lib.rs"), edited)?;
    let twyx = std::env::var_os("TWYX_BINARY").context("TWYX_BINARY names the twyx binary")?;
    let opened = std::process::Command::new(&twyx)
        .arg("open")
        .arg(&repo)
        .status()
        .context("run twyx open")?;
    anyhow::ensure!(opened.success(), "twyx open {} failed", repo.display());
    pump(cx, window, Duration::from_secs(2))?;
    keys(cx, window, &["ctrl-g", "v"])?;
    pump(cx, window, Duration::from_secs(2))?;
    shot(cx, window, out, "20-review")?;
    keys(cx, window, &["j"])?;
    shot(cx, window, out, "21-review-second-file")?;
    keys(cx, window, &["space"])?;
    pump(cx, window, Duration::from_secs(1))?;
    shot(cx, window, out, "22-review-marked")?;
    keys(cx, window, &["s", "n"])?;
    shot(cx, window, out, "23-review-sides")?;
    keys(cx, window, &["shift-c"])?;
    shot(cx, window, out, "24-review-commit")?;
    keys(cx, window, &["escape"])?;

    // Repository checks ask for trust, run, and leave inbox items.
    std::fs::create_dir_all(repo.join(".twyx"))?;
    std::fs::write(
        repo.join(".twyx/checks.toml"),
        "[[check]]\nname = \"test\"\ncommand = \"true\"\n\n[[check]]\nname = \"lint\"\ncommand = \"echo two warnings; exit 3\"\n",
    )?;
    keys(cx, window, &["ctrl-g", "e"])?;
    pump(cx, window, Duration::from_secs(1))?;
    shot(cx, window, out, "25-checks-untrusted")?;
    keys(cx, window, &["t"])?;
    shot(cx, window, out, "26-checks-trust")?;
    keys(cx, window, &["y", "ctrl-g", "e"])?;
    pump(cx, window, Duration::from_secs(1))?;
    keys(cx, window, &["enter"])?;
    pump(cx, window, Duration::from_secs(2))?;
    keys(cx, window, &["j", "enter"])?;
    pump(cx, window, Duration::from_secs(2))?;
    shot(cx, window, out, "27-checks-ran")?;
    keys(cx, window, &["escape", "ctrl-g", "i"])?;
    shot(cx, window, out, "28-inbox")?;
    keys(cx, window, &["x"])?;
    pump(cx, window, Duration::from_secs(1))?;
    shot(cx, window, out, "29-inbox-dismissed")?;
    keys(cx, window, &["enter"])?;
    shot(cx, window, out, "30-inbox-jumped")?;

    // A tab takes a new name; copy mode finds text in a shell.
    keys(cx, window, &["ctrl-g", "t", "r", "space", "r", "u", "n"])?;
    shot(cx, window, out, "30a-rename-tab")?;
    keys(cx, window, &["enter", "escape", "ctrl-g", "1"])?;
    keys(cx, window, &["ctrl-g", "c", "/", "t", "w", "y", "x"])?;
    shot(cx, window, out, "30b-copy-search")?;
    keys(cx, window, &["enter"])?;
    shot(cx, window, out, "30c-copy-found")?;
    keys(cx, window, &["escape"])?;

    // The file tree, quick open and find all open files in Neovim.
    keys(cx, window, &["ctrl-g", "shift-f"])?;
    pump(cx, window, Duration::from_secs(1))?;
    keys(cx, window, &["j", "enter", "j"])?;
    shot(cx, window, out, "33-files")?;
    keys(cx, window, &["enter"])?;
    pump(cx, window, Duration::from_secs(2))?;
    shot(cx, window, out, "34-file-in-neovim")?;
    keys(cx, window, &["ctrl-g", "o", "r", "e", "a", "d"])?;
    shot(cx, window, out, "35-open-file")?;
    keys(cx, window, &["enter"])?;
    pump(cx, window, Duration::from_secs(2))?;
    shot(cx, window, out, "36-opened-document")?;
    keys(cx, window, &["ctrl-g", "/", "s", "a", "t", "u", "r"])?;
    pump(cx, window, Duration::from_secs(1))?;
    shot(cx, window, out, "37-find")?;
    keys(cx, window, &["down", "enter"])?;
    pump(cx, window, Duration::from_secs(2))?;
    shot(cx, window, out, "38-found-in-neovim")?;
    keys(cx, window, &["ctrl-g", "shift-f"])?;

    // A Markdown document: its blocks, a chosen link, the end with its
    // images, and a remote address waiting for the reader.
    std::fs::create_dir_all(repo.join("docs"))?;
    std::fs::write(repo.join("docs/swatch.png"), SWATCH)?;
    std::fs::write(repo.join("docs/guide.md"), GUIDE)?;
    keys(cx, window, &["ctrl-g", "o"])?;
    pump(cx, window, Duration::from_secs(1))?;
    keys(cx, window, &["g", "u", "i", "d", "e", "enter"])?;
    pump(cx, window, Duration::from_secs(2))?;
    shot(cx, window, out, "39-document")?;
    keys(cx, window, &["tab", "tab"])?;
    shot(cx, window, out, "40-document-link")?;
    keys(cx, window, &["G"])?;
    shot(cx, window, out, "41-document-end")?;
    keys(cx, window, &["g", "escape", "tab", "enter"])?;
    shot(cx, window, out, "42-document-remote-link")?;
    keys(cx, window, &["escape"])?;

    // The theme follows config.toml as it changes; a bad file keeps it.
    std::fs::create_dir_all(file.parent().context("a config directory")?)?;
    std::fs::write(file, "[theme]\nvariant = \"dark\"\naccent = \"#c8401c\"\n")?;
    keys(cx, window, &["ctrl-g", "t", "2", "escape"])?;
    pump(cx, window, Duration::from_secs(2))?;
    shot(cx, window, out, "31-dark-theme")?;
    std::fs::write(file, "[theme]\nvariant = \"sepia\"\n")?;
    pump(cx, window, Duration::from_secs(2))?;
    shot(cx, window, out, "32-bad-config")?;
    std::fs::remove_file(file)?;
    pump(cx, window, Duration::from_secs(2))
}

/// A Git repository with one commit, in a new temporary directory named
/// after `name`.
fn repository(name: &str) -> Result<std::path::PathBuf> {
    repository_at(std::env::temp_dir().join(format!("twyx-{name}-{}", std::process::id())))
}

fn repository_at(repo: std::path::PathBuf) -> Result<std::path::PathBuf> {
    std::fs::create_dir_all(&repo)?;
    std::fs::write(repo.join("README.md"), "scenes\n")?;
    for args in [
        &["init", "--quiet", "--initial-branch=main"][..],
        &["add", "README.md"],
        &[
            "-c",
            "user.name=twyx",
            "-c",
            "user.email=twyx@example.invalid",
            "commit",
            "--quiet",
            "-m",
            "start",
        ],
    ] {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .context("run git")?;
        anyhow::ensure!(status.success(), "git {args:?} failed");
    }
    Ok(repo)
}

fn git(repo: &Path, args: &[&str]) -> Result<()> {
    let status = std::process::Command::new("git")
        .args(args)
        .current_dir(repo)
        .status()
        .context("run git")?;
    anyhow::ensure!(status.success(), "git {args:?} failed");
    Ok(())
}

/// A document with every kind of block.
const GUIDE: &str = "# Guide\n\n\
A paragraph with *emphasis*, **strong text**, ~~struck~~ and `inline code`, \
long enough to wrap. See [the site](https://example.com) or [the readme](../README.md).\n\n\
## Tasks\n\n- [x] parse the tree\n- [ ] draw the tree\n  1. headings\n  2. tables\n\n\
## Table\n\n| Name | Kind | Size |\n|:--|:--:|--:|\n| core | lib | 12 |\n| desktop | bin | 340 |\n\n\
## Code\n\n```rust\nfn main() {\n    let name = \"twyx\"; // a comment\n    println!(\"{name}\");\n}\n```\n\n\
> A quote that says [where to start](#guide).\n\n\
![a swatch](swatch.png)\n\n![a remote logo](https://example.com/logo.png)\n\n\
<script>alert(\"never runs\")</script>\n\n---\n\nThe end.\n";

/// A 64 by 16 PNG in one blue.
const SWATCH: &[u8] = include_bytes!("swatch.png");
