//! The machines a client reaches over SSH: adding one, and the end of the
//! connection on the machine it reaches.

use std::fs::File;
use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::mpsc::channel;

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use serde_json::json;
use twyx_core::machine::{self, Machine};
use twyx_core::paths::Paths;
use twyx_core::tuning;
use twyx_protocol::connection as client;
use twyx_protocol::machines::{self, Trouble};

#[derive(Debug, Subcommand)]
pub enum MachineCommand {
    /// Connect to a machine over SSH and add it to the config, so that the
    /// clients show it.
    Add {
        /// What ssh takes: a host, user@host, or a name from your SSH
        /// config.
        host: String,
        /// What the clients call it; the host's name when left out.
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

pub fn run(command: MachineCommand) -> Result<()> {
    let MachineCommand::Add { host, name, json } = command;
    let paths = Paths::discover()?;
    let name = name.unwrap_or_else(|| machine::name_of(&host));
    let added = Machine { name, host };
    machine::check_host(&added.host)
        .and_then(|()| machine::check_name(&added.name))
        .map_err(anyhow::Error::msg)?;
    let file = paths.config.join("config.toml");
    // Before SSH asks the user for anything.
    let addition = addition(&file, &added)?;
    let trouble = match machines::test(&paths, &added.host) {
        Ok(()) => None,
        // SSH works: the clients show what is wrong with the rest.
        Err(trouble @ (Trouble::Missing | Trouble::TooOld | Trouble::TooNew)) => Some(trouble),
        Err(Trouble::Offline(why) | Trouble::SignIn(why)) => bail!("{why}; nothing is added"),
    };
    std::fs::create_dir_all(&paths.config)
        .with_context(|| format!("create {}", paths.config.display()))?;
    File::options()
        .append(true)
        .create(true)
        .open(&file)
        .and_then(|mut file| file.write_all(addition.as_bytes()))
        .with_context(|| format!("write {}", file.display()))?;
    if json {
        return crate::projects::print_json(&json!({
            "name": added.name,
            "host": added.host,
            "problem": trouble.map(|trouble| trouble.reason()),
        }));
    }
    say!("added {} to {}", added.name, file.display());
    match trouble {
        Some(Trouble::TooNew) => say!("its twyx is newer; update twyx on this machine"),
        Some(trouble) => say!(
            "{}: {}; choose it in the sidebar to install twyx there",
            added.name,
            trouble.reason()
        ),
        None => {}
    }
    Ok(())
}

/// What to append to the config file for `added`: the file stays as the
/// user wrote it, and must still read afterwards.
fn addition(file: &std::path::Path, added: &Machine) -> Result<String> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error).with_context(|| format!("read {}", file.display())),
    };
    let config = twyx_core::config::parse(file, &text)?;
    if config.machines.iter().any(|known| known.name == added.name) {
        bail!(
            "{} has a machine {} already; --name gives this one another name",
            file.display(),
            added.name
        );
    }
    let gap = match text.as_str() {
        "" => "",
        text if text.ends_with('\n') => "\n",
        _ => "\n\n",
    };
    let addition = format!("{gap}{}", machine::table(added));
    twyx_core::config::parse(file, &format!("{text}{addition}"))?;
    Ok(addition)
}

/// Says that this process already has the login shell's `PATH`.
const LOGIN: &str = "TWYX_LOGIN_PATH";

/// Joins standard input and output to this machine's daemon until either
/// side ends.
pub fn connect(paths: &Paths) -> Result<()> {
    // A command over SSH has no login shell, and a daemon keeps the
    // environment it starts with: every pane would miss the user's PATH.
    if twyx_protocol::peer::dial(&paths.socket()).is_err()
        && std::env::var_os(LOGIN).is_none()
        && let Some(path) = login_path()
    {
        let error = Command::new(std::env::current_exe().context("find the twyx binary")?)
            .args(["daemon", "connect"])
            .env("PATH", path)
            .env(LOGIN, "1")
            .exec();
        return Err(error).context("start again with the login shell's PATH");
    }
    drop(client::attach(paths, 80, 24, false, None, |_| false)?);
    let mut daemon = twyx_protocol::peer::dial(&paths.socket()).context("connect to the daemon")?;
    let file = |fd: std::os::fd::BorrowedFd<'_>| fd.try_clone_to_owned().map(File::from);
    let mut input = file(std::io::stdin().as_fd()).context("open standard input")?;
    let mut output = file(std::io::stdout().as_fd()).context("open standard output")?;
    let mut to_daemon = daemon.try_clone().context("clone the socket")?;
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut input, &mut to_daemon);
        // The client went away: the daemon hears it, and closes.
        let _ = to_daemon.shutdown(Shutdown::Both);
    });
    let _ = std::io::copy(&mut daemon, &mut output);
    Ok(())
}

/// The `PATH` of the user's login shell, when it says it in time.
fn login_path() -> Option<String> {
    let shell = std::env::var_os("SHELL")?;
    let mut child = Command::new(shell)
        .args(["-l", "-c", "printf '\\n%s%s\\n' twyx-path: \"$PATH\""])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()?;
    let mut output = child.stdout.take()?;
    let (said, hears) = channel();
    std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = output.read_to_end(&mut text);
        let _ = said.send(String::from_utf8_lossy(&text).into_owned());
    });
    let text = hears.recv_timeout(tuning::LOGIN_SHELL);
    let _ = child.kill();
    let _ = child.wait();
    text.ok()?
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("twyx-path:"))
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_machine_goes_after_the_users_own_text_and_never_twice() {
        let dir = std::env::temp_dir().join(format!("twyx-machine-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.toml");
        let machine = Machine {
            name: "workbox".to_owned(),
            host: "me@workbox".to_owned(),
        };
        let table = "[[machine]]\nname = \"workbox\"\nhost = \"me@workbox\"\n";
        assert_eq!(addition(&file, &machine).unwrap(), table);
        std::fs::write(&file, "# mine\n[theme]\nvariant = \"dark\"").unwrap();
        assert_eq!(addition(&file, &machine).unwrap(), format!("\n\n{table}"));
        std::fs::write(&file, table).unwrap();
        assert!(addition(&file, &machine).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
