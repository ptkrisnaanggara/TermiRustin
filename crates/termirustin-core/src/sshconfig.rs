//! Import hosts from an OpenSSH `~/.ssh/config` file.
//!
//! Only concrete `Host` entries become connections; wildcard patterns are
//! used as defaults (`Host *`) or skipped. `Include` and `Match` are not
//! followed.

use std::path::PathBuf;

use crate::paths::expand_tilde;
use crate::profile::{Connection, default_user};

#[derive(Default, Clone, Debug)]
struct Block {
    patterns: Vec<String>,
    host_name: Option<String>,
    user: Option<String>,
    port: Option<u16>,
    identity_file: Option<String>,
    proxy_jump: Option<String>,
}

/// Parse the text of an ssh config file into connections.
pub fn parse(text: &str) -> Vec<Connection> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut global = Block::default();

    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = match split_kv(line) {
            Some(kv) => kv,
            None => continue,
        };
        let key = key.to_ascii_lowercase();
        if key == "host" {
            blocks.push(Block {
                patterns: value.split_whitespace().map(unquote).collect(),
                ..Default::default()
            });
            continue;
        }
        if key == "match" {
            // Conditional blocks are not supported: ignore their options.
            blocks.push(Block {
                patterns: vec!["!match".into()],
                ..Default::default()
            });
            continue;
        }
        let target = blocks.last_mut().unwrap_or(&mut global);
        let value = unquote(value);
        // As in OpenSSH, the first value given for an option wins.
        match key.as_str() {
            "hostname" => {
                target.host_name.get_or_insert(value);
            }
            "user" => {
                target.user.get_or_insert(value);
            }
            "port" => {
                if let Ok(p) = value.parse() {
                    target.port.get_or_insert(p);
                }
            }
            "identityfile" => {
                target.identity_file.get_or_insert(value);
            }
            "proxyjump" if !value.eq_ignore_ascii_case("none") => {
                target.proxy_jump.get_or_insert(value);
            }
            _ => {}
        }
    }

    // Options from `Host *` blocks apply to every host that leaves them unset.
    let mut defaults = global;
    for b in blocks
        .iter()
        .filter(|b| b.patterns.iter().any(|p| p == "*"))
    {
        merge(&mut defaults, b);
    }

    let mut out = Vec::new();
    for b in &blocks {
        for pat in &b.patterns {
            if is_pattern(pat) {
                continue;
            }
            let mut eff = b.clone();
            merge(&mut eff, &defaults);
            let mut conn = Connection::new(
                pat.clone(),
                eff.host_name.clone().unwrap_or_else(|| pat.clone()),
                eff.user.clone().unwrap_or_else(default_user),
            );
            conn.port = eff.port.unwrap_or(22);
            conn.identity_file = eff.identity_file.as_deref().map(expand_tilde);
            conn.proxy_jump = eff.proxy_jump.clone();
            conn.group = Some("ssh-config".into());
            out.push(conn);
        }
    }
    out
}

/// Read and parse `~/.ssh/config`.
pub fn load_default() -> anyhow::Result<Vec<Connection>> {
    let path: PathBuf = crate::paths::ssh_dir()
        .ok_or_else(|| anyhow::anyhow!("no home directory"))?
        .join("config");
    let text = std::fs::read_to_string(&path)
        .map_err(|e| anyhow::anyhow!("reading {}: {e}", path.display()))?;
    Ok(parse(&text))
}

fn merge(into: &mut Block, from: &Block) {
    if into.host_name.is_none() {
        into.host_name = from.host_name.clone();
    }
    if into.user.is_none() {
        into.user = from.user.clone();
    }
    if into.port.is_none() {
        into.port = from.port;
    }
    if into.identity_file.is_none() {
        into.identity_file = from.identity_file.clone();
    }
    if into.proxy_jump.is_none() {
        into.proxy_jump = from.proxy_jump.clone();
    }
}

fn is_pattern(p: &str) -> bool {
    p.contains('*') || p.contains('?') || p.starts_with('!')
}

fn split_kv(line: &str) -> Option<(&str, &str)> {
    let idx = line.find(|c: char| c.is_whitespace() || c == '=')?;
    let key = &line[..idx];
    let rest = line[idx..].trim_start_matches(|c: char| c.is_whitespace() || c == '=');
    Some((key, rest.trim()))
}

fn unquote(s: &str) -> String {
    s.trim().trim_matches('"').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
# global
User fallback

Host web web-alias
    HostName 10.0.0.5
    Port 2222
    IdentityFile ~/.ssh/web_ed25519

Host bastion
    HostName bastion.example.com
    User jump

Host db
    HostName=10.0.1.9
    ProxyJump bastion
    User "postgres"

Host *.internal !secret
    User ignored

Host *
    Port 22
    User everyone
"#;

    #[test]
    fn parses_hosts_and_defaults() {
        let conns = parse(SAMPLE);
        let names: Vec<_> = conns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["web", "web-alias", "bastion", "db"]);

        let web = &conns[0];
        assert_eq!(web.host, "10.0.0.5");
        assert_eq!(web.port, 2222);
        assert_eq!(web.user, "fallback", "global options before any Host win");
        assert!(
            web.identity_file
                .as_ref()
                .unwrap()
                .ends_with(".ssh/web_ed25519")
        );

        let db = &conns[3];
        assert_eq!(db.host, "10.0.1.9");
        assert_eq!(db.user, "postgres");
        assert_eq!(db.proxy_jump.as_deref(), Some("bastion"));
        assert_eq!(db.port, 22);
    }
}
