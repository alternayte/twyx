//! `[[machine]]`: the other computers a client shows, each reached over SSH.

use serde::Deserialize;
use toml::Spanned;

use crate::config::ConfigError;

/// What rows call the computer the client runs on, once there are others.
pub const THIS: &str = "this machine";

/// A computer with its own daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    pub name: String,
    /// What `ssh` takes: a host, `user@host`, or a name from the user's SSH
    /// config.
    pub host: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawMachine {
    name: Spanned<String>,
    host: Spanned<String>,
}

pub(crate) fn read(
    raw: Vec<RawMachine>,
    fail: impl Fn(Option<std::ops::Range<usize>>, String) -> ConfigError,
) -> Result<Vec<Machine>, ConfigError> {
    let mut machines: Vec<Machine> = Vec::new();
    for machine in raw {
        let name = machine.name.get_ref();
        if let Err(why) = check_name(name) {
            return Err(fail(Some(machine.name.span()), why));
        }
        if machines.iter().any(|seen| seen.name == *name) {
            return Err(fail(
                Some(machine.name.span()),
                format!("machine {name:?} appears twice"),
            ));
        }
        if let Err(why) = check_host(machine.host.get_ref()) {
            return Err(fail(Some(machine.host.span()), why));
        }
        machines.push(Machine {
            name: name.clone(),
            host: machine.host.into_inner(),
        });
    }
    Ok(machines)
}

/// Whether a machine can have this name: `<machine>:<workspace>` splits at
/// the colon.
pub fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name == THIS
        || name.contains(':')
        || name.contains(char::is_whitespace)
        || crate::text::hides(name)
    {
        return Err(format!(
            "{name:?} is not a machine name: it needs a word without a colon"
        ));
    }
    Ok(())
}

/// Whether `ssh` takes this as a host, and as nothing else.
pub fn check_host(host: &str) -> Result<(), String> {
    if host.is_empty()
        || host.starts_with('-')
        || host.contains(char::is_whitespace)
        || crate::text::hides(host)
    {
        return Err(format!("{host:?} is not an SSH host"));
    }
    Ok(())
}

/// The name a machine gets from its host: `workbox` for `me@workbox`.
pub fn name_of(host: &str) -> String {
    let host = host.strip_prefix("ssh://").unwrap_or(host);
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    host.split([':', '/']).next().unwrap_or(host).to_owned()
}

/// The table that adds a machine to the end of `config.toml`.
pub fn table(machine: &Machine) -> String {
    let quote = |text: &str| toml::Value::String(text.to_owned()).to_string();
    format!(
        "[[machine]]\nname = {}\nhost = {}\n",
        quote(&machine.name),
        quote(&machine.host)
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_host_is_never_an_option_of_ssh_and_a_name_has_no_colon() {
        for host in ["", "-oProxyCommand=sh", "a b", "a\nb"] {
            assert!(check_host(host).is_err(), "{host:?}");
        }
        assert_eq!(check_host("me@workbox"), Ok(()));
        assert!(check_name("a:b").is_err());
        assert_eq!(name_of("me@workbox"), "workbox");
        assert_eq!(name_of("ssh://me@workbox:2222"), "workbox");
    }

    #[test]
    fn an_added_table_reads_back_after_any_config() {
        let machine = Machine {
            name: "workbox".to_owned(),
            host: "me@work\"box".to_owned(),
        };
        let text = format!("[theme]\nvariant = \"dark\"\n\n{}", table(&machine));
        let config = crate::config::parse(std::path::Path::new("config.toml"), &text).unwrap();
        assert_eq!(config.machines, [machine]);
    }
}
