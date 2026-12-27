//! The `twyx` binary: CLI, TUI client, and the hidden daemon and holder
//! processes.

/// Prints a line with every control character but tabs written as an
/// escape: repository and pane text must not drive the terminal.
macro_rules! say {
    ($($arg:tt)*) => {
        $crate::put(&format!("{}\n", twyx_core::text::printable(&format!($($arg)*))))
    };
}

/// Writes CLI output as it is. A reader that went away, as `head` does once
/// it has its lines, ends the command quietly with success; `println!`
/// would panic. Only the CLI prints here: the daemon and the holders keep
/// SIGPIPE ignored and see a closed peer as an error, so they never die of
/// one.
pub(crate) fn put(text: &str) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    if let Err(error) = out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        if error.kind() == std::io::ErrorKind::BrokenPipe {
            std::process::exit(0);
        }
        eprintln!("twyx: write the output: {error}");
        std::process::exit(1);
    }
}

mod checks;
mod cli;
#[cfg(test)]
mod docs;
mod integrations;
mod loops;
mod machines;
mod projects;
mod recipes;
mod review;
mod tasks;

fn main() {
    if let Err(error) = cli::run() {
        eprintln!(
            "twyx: {}",
            twyx_core::text::printable(&format!("{error:#}"))
        );
        std::process::exit(1);
    }
}
