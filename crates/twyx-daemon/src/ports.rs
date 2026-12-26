//! The ports of each worktree: ten in a row, its own for its life, so the
//! servers of parallel tasks do not clash.

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};

use twyx_core::tuning::{PORT_FIRST, PORT_LAST, PORT_WAIT, PORTS};

use crate::daemon::Daemon;

/// The first range that no worktree has and in which nothing listens.
fn free_range(taken: &BTreeSet<u16>, used: impl Fn(u16) -> bool) -> Option<u16> {
    (PORT_FIRST..=PORT_LAST)
        .step_by(usize::from(PORTS))
        .filter(|first| !taken.contains(first))
        .find(|first| !(*first..first + PORTS).any(&used))
}

/// Whether a program of this machine listens on the port. A connection asks
/// it: to bind the port could make the macOS firewall ask the user.
fn in_use(port: u16) -> bool {
    [
        SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
    ]
    .iter()
    .any(
        |address| match TcpStream::connect_timeout(address, PORT_WAIT) {
            Ok(_) => true,
            Err(error) => matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock),
        },
    )
}

impl Daemon {
    /// Gives every worktree without ports its ten.
    pub(crate) fn assign_ports(&mut self) {
        let mut taken: BTreeSet<u16> = self
            .worktrees
            .values()
            .filter_map(|worktree| worktree.port)
            .collect();
        for (id, worktree) in &mut self.worktrees {
            if worktree.port.is_some() {
                continue;
            }
            let Some(port) = free_range(&taken, in_use) else {
                eprintln!("twyx daemon: no ports are left for {}", worktree.path);
                return;
            };
            if let Err(error) = self.store.set_port(*id, port) {
                eprintln!("twyx daemon: {error:#}");
                continue;
            }
            taken.insert(port);
            worktree.port = Some(port);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_range_with_a_port_in_use_or_of_another_worktree_is_skipped() {
        let taken = BTreeSet::from([PORT_FIRST]);
        let used = |port| port == PORT_FIRST + PORTS + 7;
        assert_eq!(free_range(&taken, used), Some(PORT_FIRST + 2 * PORTS));
        assert_eq!(free_range(&BTreeSet::new(), |_| true), None);
        let last = free_range(&BTreeSet::new(), |port| port <= PORT_LAST - PORTS).unwrap();
        assert_eq!(last + PORTS - 1, PORT_LAST);

        let server = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        assert!(in_use(server.local_addr().unwrap().port()));
    }
}
