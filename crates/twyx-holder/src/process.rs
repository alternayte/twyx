//! The pane's foreground process, by the name agent kinds match.

/// The arguments a process runs with, as it shows them now.
#[cfg(target_os = "linux")]
fn argv(pid: u32) -> Option<Vec<String>> {
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    Some(
        raw.split(|byte| *byte == 0)
            .filter(|arg| !arg.is_empty())
            .map(|arg| String::from_utf8_lossy(arg).into_owned())
            .collect(),
    )
}

/// The arguments a process runs with, as it shows them now. `ps` joins them
/// with spaces, so a path with a space splits; the name is still its last
/// part's.
#[cfg(not(target_os = "linux"))]
fn argv(pid: u32) -> Option<Vec<String>> {
    let output = std::process::Command::new("ps")
        .args(["-ww", "-o", "args=", "-p", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(
        String::from_utf8_lossy(&output.stdout)
            .split_whitespace()
            .map(str::to_owned)
            .collect(),
    )
}

/// Whether these are what `ps` shows for a process that ended and waits for
/// its parent: its name in parentheses.
fn ended(argv: &[String]) -> bool {
    matches!(argv, [name] if name.starts_with('(') && name.ends_with(')'))
}

/// The name of process `pid`, and whether it is a shell at its prompt when
/// in the foreground; `None` when it is gone.
pub fn look(pid: u32) -> Option<(String, bool)> {
    let argv = argv(pid)?;
    if argv.is_empty() || ended(&argv) {
        return None;
    }
    Some((
        twyx_core::agent::process_name(&argv),
        twyx_core::agent::prompting_shell(&argv),
    ))
}

/// A process's parent and arguments, as the system shows them now.
#[cfg(target_os = "linux")]
fn parent_and_argv(pid: u32) -> Option<(u32, Vec<String>)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The name in parentheses may hold spaces and parentheses itself.
    let after_name = &stat[stat.rfind(')')? + 1..];
    let parent = after_name.split_whitespace().nth(1)?.parse().ok()?;
    Some((parent, argv(pid)?))
}

/// The processes from `pid`'s parent up to the holder of pane `pane`,
/// nearest first, by the name agent kinds match. `None` when the holder is
/// not among them, as for a process that left the pane's tree.
#[cfg(target_os = "linux")]
pub fn up_to_holder(pid: u32, pane: &str) -> Option<Vec<String>> {
    chain(pid, pane, parent_and_argv)
}

/// The processes from `pid`'s parent up to the holder of pane `pane`,
/// nearest first, by the name agent kinds match. `None` when the holder is
/// not among them, as for a process that left the pane's tree. One `ps`
/// reads every process, rather than one `ps` for each.
#[cfg(not(target_os = "linux"))]
pub fn up_to_holder(pid: u32, pane: &str) -> Option<Vec<String>> {
    let output = std::process::Command::new("ps")
        .args(["-axww", "-o", "pid=,ppid=,args="])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let table: std::collections::HashMap<u32, (u32, Vec<String>)> = text
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse().ok()?;
            let parent = fields.next()?.parse().ok()?;
            Some((pid, (parent, fields.map(str::to_owned).collect())))
        })
        .collect();
    chain(pid, pane, |pid| table.get(&pid).cloned())
}

/// Walks up from `pid` with `lookup`, which gives a process's parent and
/// arguments, until the holder of `pane`.
fn chain(
    pid: u32,
    pane: &str,
    lookup: impl Fn(u32) -> Option<(u32, Vec<String>)>,
) -> Option<Vec<String>> {
    let holder = |argv: &[String]| {
        argv.iter().any(|arg| arg == "holder")
            && argv
                .windows(2)
                .any(|pair| pair[0] == "--pane" && pair[1] == pane)
    };
    let mut names = Vec::new();
    let (mut next, _) = lookup(pid)?;
    // A pane's tree is never this deep; a loop in what the system said
    // ends here too.
    for _ in 0..64 {
        if next <= 1 {
            return None;
        }
        let (parent, argv) = lookup(next)?;
        if holder(&argv) {
            return Some(names);
        }
        names.push(twyx_core::agent::process_name(&argv));
        next = parent;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(rows: &[(u32, u32, &str)]) -> impl Fn(u32) -> Option<(u32, Vec<String>)> {
        let rows: Vec<(u32, u32, Vec<String>)> = rows
            .iter()
            .map(|(pid, parent, args)| {
                (
                    *pid,
                    *parent,
                    args.split_whitespace().map(str::to_owned).collect(),
                )
            })
            .collect();
        move |pid| {
            rows.iter()
                .find(|(seen, ..)| *seen == pid)
                .map(|(_, parent, argv)| (*parent, argv.clone()))
        }
    }

    #[test]
    fn the_chain_runs_from_the_parent_to_the_panes_holder() {
        let processes = table(&[
            (50, 40, "twyx notify working"),
            (40, 30, "/bin/sh -c twyx notify working"),
            (30, 20, "/usr/bin/claude"),
            (20, 10, "/bin/zsh -l"),
            (
                10,
                5,
                "/usr/bin/twyx holder --pane 1c --socket /run/1c.sock",
            ),
            (5, 1, "/usr/bin/twyx daemon run"),
        ]);
        assert_eq!(
            chain(50, "1c", &processes),
            Some(vec!["sh".to_owned(), "claude".to_owned(), "zsh".to_owned()])
        );
        // Another pane's holder is not this pane's.
        assert_eq!(chain(50, "1d", &processes), None);
        // A process that left the tree has no holder above it.
        assert_eq!(chain(40, "1c", table(&[(40, 1, "sh")])), None);
    }
}
