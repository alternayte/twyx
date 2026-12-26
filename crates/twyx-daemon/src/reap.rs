//! Killing a holder that does not exit, with what its pane ran.
//!
//! A holder starts its command in a session of the command's own, on the
//! pane's terminal. Killing the holder hangs that terminal up, which ends
//! most commands but not one that ignores the hangup, such as a `nohup`
//! job. So the daemon first kills every process in the sessions the
//! holder's children lead, then the holder. A process that started a
//! session of its own has left the pane on purpose, and is left alone.

use rustix::process::{Pid, Signal, kill_process, kill_process_group};

/// One process, as the system lists it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Process {
    pid: i32,
    parent: i32,
    group: i32,
    /// The session, where the system says.
    session: Option<i32>,
}

/// Kills a holder that does not exit, and the processes of its command.
pub(crate) fn kill_holder(holder: Pid) {
    let processes = processes();
    let ours = rustix::process::getsid(None).ok().map(Pid::as_raw_nonzero);
    for target in command_processes(
        &processes,
        holder.as_raw_nonzero().get(),
        ours.map(i32::from),
    ) {
        match target {
            Target::Process(pid) => {
                if let Some(pid) = Pid::from_raw(pid) {
                    let _ = kill_process(pid, Signal::KILL);
                }
            }
            Target::Group(group) => {
                if let Some(group) = Pid::from_raw(group) {
                    let _ = kill_process_group(group, Signal::KILL);
                }
            }
        }
    }
    let _ = kill_process(holder, Signal::KILL);
}

/// What to kill for a holder's command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Process(i32),
    Group(i32),
}

/// Every process in a session one of the holder's children leads, or,
/// where the system does not say sessions, each child's process group.
/// Neither the holder's session nor the daemon's is ever a target.
fn command_processes(
    processes: &[Process],
    holder: i32,
    daemon_session: Option<i32>,
) -> Vec<Target> {
    let holder_session = processes
        .iter()
        .find(|process| process.pid == holder)
        .and_then(|process| process.session);
    let spared = |session: i32| {
        Some(session) == holder_session || Some(session) == daemon_session || session <= 1
    };
    let mut targets = Vec::new();
    for child in processes.iter().filter(|process| process.parent == holder) {
        match child.session {
            Some(session) if !spared(session) => targets.extend(
                processes
                    .iter()
                    .filter(|process| process.session == Some(session))
                    .map(|process| Target::Process(process.pid)),
            ),
            Some(_) => targets.push(Target::Process(child.pid)),
            None if child.group != holder && child.group > 1 => {
                targets.push(Target::Group(child.group));
            }
            None => targets.push(Target::Process(child.pid)),
        }
    }
    targets.sort_unstable_by_key(|target| match target {
        Target::Process(pid) | Target::Group(pid) => *pid,
    });
    targets.dedup();
    targets
}

/// A process and its parents, up to the first process.
pub(crate) fn lineage(pid: u32) -> Vec<u32> {
    ancestors(&processes(), pid)
}

fn ancestors(processes: &[Process], pid: u32) -> Vec<u32> {
    let mut found = vec![pid];
    let mut at = pid;
    while let Some(parent) = processes
        .iter()
        .find(|process| u32::try_from(process.pid) == Ok(at))
        .and_then(|process| u32::try_from(process.parent).ok())
        .filter(|parent| *parent > 1 && !found.contains(parent))
    {
        found.push(parent);
        at = parent;
    }
    found
}

/// The processes the system lists: from `/proc` on Linux, else from `ps`.
fn processes() -> Vec<Process> {
    if cfg!(target_os = "linux") {
        proc_processes()
    } else {
        ps_processes()
    }
}

fn proc_processes() -> Vec<Process> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
            parse_stat(&stat)
        })
        .collect()
}

/// Reads a `/proc/<pid>/stat` line. The command name sits in parentheses
/// and may hold spaces and parentheses itself, so the fields after it are
/// read from the last closing one.
fn parse_stat(stat: &str) -> Option<Process> {
    let (head, rest) = stat.rsplit_once(')')?;
    let pid = head.split_once('(')?.0.trim().parse().ok()?;
    let mut fields = rest.split_whitespace().skip(1);
    let parent = fields.next()?.parse().ok()?;
    let group = fields.next()?.parse().ok()?;
    let session = fields.next()?.parse().ok()?;
    Some(Process {
        pid,
        parent,
        group,
        session: Some(session),
    })
}

fn ps_processes() -> Vec<Process> {
    let Ok(output) = std::process::Command::new("ps")
        .args(["-A", "-o", "pid=", "-o", "ppid=", "-o", "pgid="])
        .stderr(std::process::Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace().map(str::parse::<i32>);
            Some(Process {
                pid: fields.next()?.ok()?,
                parent: fields.next()?.ok()?,
                group: fields.next()?.ok()?,
                session: None,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: i32, parent: i32, group: i32, session: Option<i32>) -> Process {
        Process {
            pid,
            parent,
            group,
            session,
        }
    }

    #[test]
    fn a_stat_line_with_parentheses_in_the_name_is_read_from_the_last_one() {
        let stat = "4242 (my (odd) cmd) S 10 4242 4242 34816 4242 4194304 0 0";
        assert_eq!(parse_stat(stat), Some(process(4242, 10, 4242, Some(4242))));
        assert_eq!(parse_stat("garbage"), None);
    }

    #[test]
    fn the_whole_session_of_the_holders_command_is_killed_and_nothing_else() {
        let processes = [
            // The daemon, and the holder in a session of its own.
            process(100, 1, 100, Some(90)),
            process(200, 100, 200, Some(200)),
            // The command leads its session; a job in its own group, a
            // nohup job, and a daemonized helper that left the session.
            process(300, 200, 300, Some(300)),
            process(301, 300, 301, Some(300)),
            process(302, 1, 300, Some(300)),
            process(303, 1, 303, Some(303)),
            // Another pane's command.
            process(400, 399, 400, Some(400)),
        ];
        assert_eq!(
            command_processes(&processes, 200, Some(90)),
            vec![
                Target::Process(300),
                Target::Process(301),
                Target::Process(302)
            ]
        );
    }

    #[test]
    fn a_child_in_the_holders_own_session_is_killed_alone() {
        let processes = [
            process(200, 1, 200, Some(200)),
            process(300, 200, 200, Some(200)),
            process(301, 1, 200, Some(200)),
        ];
        assert_eq!(
            command_processes(&processes, 200, None),
            vec![Target::Process(300)]
        );
    }

    #[test]
    fn without_sessions_each_childs_own_group_is_killed() {
        let processes = [
            process(200, 1, 200, None),
            process(300, 200, 300, None),
            process(301, 200, 200, None),
        ];
        assert_eq!(
            command_processes(&processes, 200, None),
            vec![Target::Group(300), Target::Process(301)]
        );
    }
}
