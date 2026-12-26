//! Saved connection profiles.
//!
//! Profiles never contain passwords or private key material: passwords are
//! asked for when needed or kept in the system's password store (see
//! [`crate::secrets`]), and keys are referenced by path.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::access::AgentAccess;
use crate::alerts::Alerts;
use crate::forward::Forward;

fn default_port() -> u16 {
    22
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Connection {
    /// Unique name used on the command line and in the UI.
    pub name: String,
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub user: String,
    /// Private key to try first. When unset, the ssh-agent and the default
    /// keys in `~/.ssh` are tried.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_file: Option<PathBuf>,
    /// Jump host: the name of another saved connection, or `user@host:port`.
    /// Several hops are separated by commas, as in OpenSSH.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_jump: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub favorite: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Whether AI agents connected through the Agent Bridge may use this
    /// connection. Off unless the user turns it on.
    #[serde(default, skip_serializing_if = "is_false")]
    pub agent_allowed: bool,
    /// What agents may do here once they are allowed.
    #[serde(default, skip_serializing_if = "AgentAccess::is_full")]
    pub agent_access: AgentAccess,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// Monthly traffic allowance, if the provider has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traffic_quota: Option<crate::traffic::QuotaConfig>,
    /// Include this server in scheduled network checks.
    #[serde(default, skip_serializing_if = "is_false")]
    pub netcheck: bool,
    /// Port forwarding rules, started on request.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forwards: Vec<Forward>,
    /// When to warn about CPU, memory and disks; None: never.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alerts: Option<Alerts>,
    /// Keep the login password in the system's password store.
    #[serde(default, skip_serializing_if = "is_false")]
    pub save_password: bool,
}

impl Connection {
    pub fn new(name: impl Into<String>, host: impl Into<String>, user: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            host: host.into(),
            port: 22,
            user: user.into(),
            identity_file: None,
            proxy_jump: None,
            group: None,
            favorite: false,
            tags: Vec::new(),
            agent_allowed: false,
            agent_access: AgentAccess::Full,
            notes: None,
            traffic_quota: None,
            netcheck: false,
            forwards: Vec::new(),
            alerts: None,
            save_password: false,
        }
    }

    /// Parse `user@host[:port]` (user optional) into an unsaved connection.
    pub fn parse_destination(dest: &str, default_user: &str) -> Result<Self> {
        let (user, hostport) = match dest.rsplit_once('@') {
            Some((u, h)) => (u.to_string(), h),
            None => (default_user.to_string(), dest),
        };
        let (host, port) = split_host_port(hostport)?;
        if host.is_empty() {
            bail!("missing host in '{dest}'");
        }
        let mut c = Connection::new(dest, host, user);
        c.port = port;
        Ok(c)
    }

    /// `user@host:port`, for display.
    pub fn destination(&self) -> String {
        if self.port == 22 {
            format!("{}@{}", self.user, self.host)
        } else if self.host.contains(':') {
            format!("{}@[{}]:{}", self.user, self.host, self.port)
        } else {
            format!("{}@{}:{}", self.user, self.host, self.port)
        }
    }

    fn matches(&self, needle: &str) -> bool {
        let hay = [
            Some(self.name.as_str()),
            Some(self.host.as_str()),
            Some(self.user.as_str()),
            self.group.as_deref(),
            self.notes.as_deref(),
        ];
        hay.iter()
            .flatten()
            .any(|s| s.to_lowercase().contains(needle))
            || self.tags.iter().any(|t| t.to_lowercase().contains(needle))
    }
}

fn split_host_port(s: &str) -> Result<(String, u16)> {
    // [ipv6]:port
    if let Some(rest) = s.strip_prefix('[') {
        let (host, after) = rest.split_once(']').context("unclosed '[' in host")?;
        let port = match after.strip_prefix(':') {
            Some(p) => p.parse().context("invalid port")?,
            None => 22,
        };
        return Ok((host.to_string(), port));
    }
    match s.rsplit_once(':') {
        // A bare IPv6 address has several colons and no port.
        Some((h, p)) if !h.contains(':') => Ok((h.to_string(), p.parse().context("invalid port")?)),
        _ => Ok((s.to_string(), 22)),
    }
}

/// All saved connections, persisted as TOML.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Store {
    #[serde(default, rename = "connection")]
    pub connections: Vec<Connection>,
    #[serde(skip)]
    path: Option<PathBuf>,
}

impl Store {
    /// Load from the default location, or start empty if it does not exist.
    pub fn load_default() -> Result<Self> {
        Self::load(&crate::paths::connections_file()?)
    }

    pub fn load(path: &Path) -> Result<Self> {
        let mut store = if path.exists() {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("reading {}", path.display()))?;
            toml::from_str::<Store>(&text).with_context(|| format!("parsing {}", path.display()))?
        } else {
            Store::default()
        };
        store.path = Some(path.to_path_buf());
        Ok(store)
    }

    /// Read the file again, picking up changes made by another TermiRustin
    /// (the desktop app, the CLI). Do this before changing a store that has
    /// been in memory for a while.
    pub fn reload(&mut self) -> Result<()> {
        if let Some(path) = self.path.clone() {
            *self = Self::load(&path)?;
        }
        Ok(())
    }

    pub fn save(&self) -> Result<()> {
        let path = self.path.as_ref().context("store has no file path")?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = toml::to_string_pretty(self)?;
        // Write to a temporary file first so a crash never leaves a half-written file.
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn get(&self, name: &str) -> Option<&Connection> {
        self.connections.iter().find(|c| c.name == name)
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut Connection> {
        self.connections.iter_mut().find(|c| c.name == name)
    }

    /// After a connection was renamed: update those that use it as a jump
    /// host, which would otherwise take the old name for a host name.
    pub fn rename_jumps(&mut self, old: &str, new: &str) {
        for jump in self
            .connections
            .iter_mut()
            .filter_map(|c| c.proxy_jump.as_mut())
        {
            if jump.split(',').any(|p| p.trim() == old) {
                *jump = jump
                    .split(',')
                    .map(|p| if p.trim() == old { new } else { p.trim() })
                    .collect::<Vec<_>>()
                    .join(",");
            }
        }
    }

    /// Look up a saved connection, or treat `target` as `user@host[:port]`.
    pub fn resolve(&self, target: &str) -> Result<Connection> {
        if let Some(c) = self.get(target) {
            return Ok(c.clone());
        }
        if target.contains('@') || target.contains('.') || target.contains(':') {
            return Connection::parse_destination(target, &default_user());
        }
        bail!("no saved connection named '{target}'")
    }

    pub fn add(&mut self, conn: Connection) -> Result<()> {
        if conn.name.trim().is_empty() {
            bail!("connection name must not be empty");
        }
        if self.get(&conn.name).is_some() {
            bail!("a connection named '{}' already exists", conn.name);
        }
        self.connections.push(conn);
        Ok(())
    }

    /// Insert or replace by name. Returns true if it replaced one.
    pub fn upsert(&mut self, conn: Connection) -> bool {
        if let Some(existing) = self.get_mut(&conn.name) {
            *existing = conn;
            true
        } else {
            self.connections.push(conn);
            false
        }
    }

    pub fn remove(&mut self, name: &str) -> Option<Connection> {
        let idx = self.connections.iter().position(|c| c.name == name)?;
        Some(self.connections.remove(idx))
    }

    /// Case-insensitive search across name, host, user, group, tags and notes.
    /// Favorites come first, then by group and name.
    pub fn search(&self, query: &str) -> Vec<&Connection> {
        let needle = query.trim().to_lowercase();
        let mut out: Vec<&Connection> = self
            .connections
            .iter()
            .filter(|c| needle.is_empty() || c.matches(&needle))
            .collect();
        out.sort_by(|a, b| {
            b.favorite
                .cmp(&a.favorite)
                .then_with(|| a.group.cmp(&b.group))
                .then_with(|| a.name.cmp(&b.name))
        });
        out
    }

    pub fn groups(&self) -> Vec<String> {
        let mut g: Vec<String> = self
            .connections
            .iter()
            .filter_map(|c| c.group.clone())
            .collect();
        g.sort();
        g.dedup();
        g
    }
}

/// The local user name, used when a destination has no `user@`.
pub fn default_user() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "root".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_destination_variants() {
        let c = Connection::parse_destination("alice@example.com:2222", "me").unwrap();
        assert_eq!(
            (c.user.as_str(), c.host.as_str(), c.port),
            ("alice", "example.com", 2222)
        );
        let c = Connection::parse_destination("example.com", "me").unwrap();
        assert_eq!((c.user.as_str(), c.port), ("me", 22));
        let c = Connection::parse_destination("bob@[::1]:2200", "me").unwrap();
        assert_eq!((c.host.as_str(), c.port), ("::1", 2200));
        let c = Connection::parse_destination("fe80::1", "me").unwrap();
        assert_eq!((c.host.as_str(), c.port), ("fe80::1", 22));
        assert!(Connection::parse_destination("a@h:notaport", "me").is_err());
        for (host, port) in [("2001:db8::1", 2222), ("2001:db8::1", 22), ("h", 2222)] {
            let mut c = Connection::new("x", host, "u");
            c.port = port;
            let back = Connection::parse_destination(&c.destination(), "me").unwrap();
            assert_eq!((back.host.as_str(), back.port), (host, port));
        }
    }

    #[test]
    fn store_roundtrip_and_search() {
        let dir = std::env::temp_dir().join(format!("trs-test-{}", std::process::id()));
        let path = dir.join("connections.toml");
        let _ = std::fs::remove_dir_all(&dir);

        let mut store = Store::load(&path).unwrap();
        let mut web = Connection::new("web", "10.0.0.5", "deploy");
        web.group = Some("prod".into());
        web.tags = vec!["nginx".into()];
        let mut db = Connection::new("db", "10.0.0.6", "postgres");
        db.favorite = true;
        store.add(web).unwrap();
        store.add(db).unwrap();
        assert!(store.add(Connection::new("web", "x", "y")).is_err());
        store.save().unwrap();

        let loaded = Store::load(&path).unwrap();
        assert_eq!(loaded.connections.len(), 2);
        let names: Vec<_> = loaded.search("").iter().map(|c| c.name.clone()).collect();
        assert_eq!(names, vec!["db", "web"], "favorites first");
        assert_eq!(loaded.search("NGINX").len(), 1);
        assert_eq!(loaded.search("prod")[0].name, "web");
        assert_eq!(loaded.groups(), vec!["prod".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn renaming_a_jump_host() {
        let mut store = Store::default();
        for (name, jump) in [("a", "gw"), ("b", "x@h:22, gw"), ("c", "gw2")] {
            let mut c = Connection::new(name, "h", "u");
            c.proxy_jump = Some(jump.into());
            store.upsert(c);
        }
        store.rename_jumps("gw", "gate");
        let jump = |n: &str| store.get(n).unwrap().proxy_jump.clone().unwrap();
        assert_eq!(
            [jump("a"), jump("b"), jump("c")],
            ["gate", "x@h:22,gate", "gw2"]
        );
    }
}
