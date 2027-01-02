//! systemd services over SSH: what runs, starting and stopping it, its log.
//!
//! Commands are built from validated unit names only. Changes need root: they
//! go through sudo for other users, whose password is only ever passed on
//! standard input.

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::SshSession;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Service {
    /// With `.service`.
    pub unit: String,
    pub description: String,
    /// `active`, `inactive`, `failed`, `activating`, …
    pub active: String,
    /// `running`, `exited`, `dead`, `auto-restart`, …
    pub sub: String,
    /// `enabled`: starts at boot. `disabled`, `static`, `masked`, ….
    pub boot: String,
    pub memory_bytes: Option<u64>,
}

impl Service {
    pub fn failed(&self) -> bool {
        self.active == "failed"
    }
}

/// `env`, not `VAR=…`: the login shell may not be a POSIX one.
const LIST: &str = "env LC_ALL=C systemctl show '*.service' --no-pager -p Id,Description,LoadState,ActiveState,SubState,UnitFileState,MemoryCurrent";
/// Also has those that systemd has not loaded because nothing uses them.
const FILES: &str =
    "env LC_ALL=C systemctl list-unit-files --type=service --no-legend --no-pager --full";

/// Every service: failed ones first, then by name.
pub async fn list(session: &SshSession) -> Result<Vec<Service>> {
    let (loaded, files) = tokio::try_join!(session.exec(LIST), session.exec(FILES))?;
    if !loaded.success() {
        let why = loaded.stderr_str();
        if loaded.exit_status == Some(127)
            || why.contains("not been booted with systemd")
            || why.contains("No such file")
        {
            bail!("this server does not use systemd");
        }
        bail!("systemctl failed: {}", why.trim());
    }
    Ok(parse(&loaded.stdout_str(), &files.stdout_str()))
}

fn parse(loaded: &str, files: &str) -> Vec<Service> {
    // By name: an alias shows the service it stands for once more.
    let mut all = BTreeMap::new();
    for block in loaded.split("\n\n") {
        let mut s = Service::default();
        let mut load = "";
        for (key, value) in block.lines().filter_map(|l| l.split_once('=')) {
            match key {
                "Id" => s.unit = value.into(),
                "Description" => s.description = value.into(),
                "LoadState" => load = value,
                "ActiveState" => s.active = value.into(),
                "SubState" => s.sub = value.into(),
                "UnitFileState" => s.boot = value.into(),
                "MemoryCurrent" => {
                    s.memory_bytes = value.parse().ok().filter(|b| *b != u64::MAX);
                }
                _ => {}
            }
        }
        // Others only mention services that are not installed.
        let there = load != "not-found" || s.active == "active" || s.failed();
        if there && !s.unit.is_empty() {
            all.insert(s.unit.clone(), s);
        }
    }
    for line in files.lines() {
        let mut words = line.split_whitespace();
        let (Some(unit), Some(boot)) = (words.next(), words.next()) else {
            continue;
        };
        // `name@.service` is a template, not a service.
        if boot == "alias" || unit.contains("@.") || !unit.ends_with(".service") {
            continue;
        }
        all.entry(unit.to_string()).or_insert_with(|| Service {
            unit: unit.into(),
            active: "inactive".into(),
            sub: "dead".into(),
            boot: boot.into(),
            ..Default::default()
        });
    }
    let mut all: Vec<_> = all.into_values().collect();
    all.sort_by_key(|s| !s.failed());
    all
}

/// The full unit name, if it is one. `\` is how systemd escapes characters;
/// what the shell or systemctl would expand is refused.
pub fn unit_name(name: &str) -> Result<String> {
    let ok = !name.is_empty()
        && name.len() <= 240
        && !name.starts_with(['-', '.'])
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || r":_.\@-".contains(c));
    if !ok {
        bail!("'{name}' is not a valid service name");
    }
    Ok(if name.ends_with(".service") {
        name.into()
    } else {
        format!("{name}.service")
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Start,
    Stop,
    Restart,
    /// Start at boot.
    Enable,
    Disable,
}

impl Action {
    pub fn verb(self) -> &'static str {
        match self {
            Action::Start => "start",
            Action::Stop => "stop",
            Action::Restart => "restart",
            Action::Enable => "enable",
            Action::Disable => "disable",
        }
    }
}

/// Why an action may lock the user out of the server, if it may.
pub fn lockout(action: Action, unit: &str) -> Option<&'static str> {
    let name = unit.trim_end_matches(".service");
    let name = name.split('@').next().unwrap_or(name);
    let off = matches!(action, Action::Stop | Action::Disable);
    match name {
        "ssh" | "sshd" | "dropbear" if off => {
            Some("Without this service nobody can log in over SSH any more.")
        }
        "NetworkManager" | "systemd-networkd" | "networking" | "network" | "wpa_supplicant"
        | "tailscaled" | "wg-quick" | "openvpn" | "openvpn-client" | "openvpn-server"
            if off || action == Action::Restart =>
        {
            Some("This service runs the server's network: you may lose the connection to it.")
        }
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Done,
    /// sudo wants the user's password.
    Password,
    /// It was not the right one.
    Wrong,
}

/// Do it as root: directly, or with sudo and, if it wants one, a password.
pub async fn act(
    session: &SshSession,
    action: Action,
    unit: &str,
    password: Option<&str>,
) -> Result<Outcome> {
    let command = format!("systemctl {} '{}'", action.verb(), unit_name(unit)?);
    if session.exec_checked("id -u").await?.trim() == "0" {
        session
            .exec_checked(&format!("env LC_ALL=C {command}"))
            .await?;
        return Ok(Outcome::Done);
    }
    let out = match password {
        None => {
            session
                .exec(&format!("env LC_ALL=C sudo -n {command}"))
                .await?
        }
        Some(p) => {
            if p.contains(['\n', '\r']) {
                return Ok(Outcome::Wrong);
            }
            let line = Zeroizing::new(format!("{p}\n"));
            session
                .exec_with_input(
                    &format!("env LC_ALL=C sudo -S -p '' {command}"),
                    line.as_bytes(),
                )
                .await?
        }
    };
    if out.success() {
        return Ok(Outcome::Done);
    }
    let why = out.stderr_str();
    match sudo_wants(&why) {
        Some(o) => Ok(o),
        None => bail!("could not {} {unit}: {}", action.verb(), why.trim()),
    }
}

fn sudo_wants(stderr: &str) -> Option<Outcome> {
    let says = |t: &str| stderr.contains(t);
    if says("Sorry, try again")
        || says("incorrect password")
        || says("no password was provided")
        // sudo-rs
        || says("Authentication failed, try again")
    {
        Some(Outcome::Wrong)
    } else if says("a password is required") || says("interactive authentication is required") {
        Some(Outcome::Password)
    } else {
        None
    }
}

/// The last lines of a service's log; with `follow`, then new ones as they
/// come, until the command is stopped.
pub fn logs_command(unit: &str, lines: u32, follow: bool) -> Result<String> {
    let follow = if follow { " -f" } else { "" };
    Ok(format!(
        "env LC_ALL=C journalctl -u '{}' -n {lines} --no-pager -o short-iso{follow} 2>&1",
        unit_name(unit)?
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_services() {
        let loaded = "MemoryCurrent=3256320\nId=ssh.service\nDescription=OpenBSD = server\nLoadState=loaded\nActiveState=active\nSubState=running\nUnitFileState=enabled\n\nMemoryCurrent=[not set]\nId=web.service\nDescription=\nLoadState=loaded\nActiveState=failed\nSubState=failed\nUnitFileState=disabled\n\nId=gone.service\nLoadState=not-found\nActiveState=inactive\nMemoryCurrent=18446744073709551615\n";
        let files = "ssh.service enabled enabled\nsshd.service alias -\ngetty@.service enabled enabled\nrsync.service disabled enabled\n";
        let all = parse(loaded, files);
        let names: Vec<_> = all.iter().map(|s| s.unit.as_str()).collect();
        assert_eq!(names, ["web.service", "rsync.service", "ssh.service"]);
        assert_eq!(all[0].memory_bytes, None);
        assert_eq!(all[1].boot, "disabled");
        assert_eq!(all[2].description, "OpenBSD = server");
        assert_eq!(all[2].memory_bytes, Some(3256320));
    }

    #[test]
    fn refuses_injection() {
        assert_eq!(unit_name("nginx").unwrap(), "nginx.service");
        assert!(unit_name(r"fsck@dev-disk\x2dby.service").is_ok());
        for bad in ["", "-H", "a b", "a'b", "a;b", "$(id)", "*", "a\nb", "../x"] {
            assert!(unit_name(bad).is_err(), "{bad}");
            assert!(logs_command(bad, 1, false).is_err(), "{bad}");
        }
    }

    #[test]
    fn warns_about_lockout() {
        assert!(lockout(Action::Stop, "ssh.service").is_some());
        assert!(lockout(Action::Restart, "sshd").is_none());
        assert!(lockout(Action::Restart, "wg-quick@wg0.service").is_some());
        assert!(lockout(Action::Stop, "nginx.service").is_none());
    }

    #[test]
    fn understands_sudo() {
        assert_eq!(
            sudo_wants("sudo: a password is required\n"),
            Some(Outcome::Password)
        );
        assert_eq!(
            sudo_wants(
                "Sorry, try again.\nsudo: no password was provided\nsudo: a password is required"
            ),
            Some(Outcome::Wrong)
        );
        // sudo-rs, the sudo of Ubuntu since 25.10.
        assert_eq!(
            sudo_wants("sudo: interactive authentication is required\n"),
            Some(Outcome::Password)
        );
        for wrong in [
            "sudo: Authentication failed, try again.\nsudo: Authentication required but not attempted",
            "sudo: Authentication failed, try again.\nsudo-rs: Maximum 3 incorrect authentication attempts",
        ] {
            assert_eq!(sudo_wants(wrong), Some(Outcome::Wrong), "{wrong}");
        }
        assert_eq!(
            sudo_wants("Failed to start x.service: Unit not found."),
            None
        );
    }
}
