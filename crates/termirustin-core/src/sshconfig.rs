//! Import hosts from an OpenSSH `~/.ssh/config` file.
//!
//! Only concrete `Host` entries become connections; wildcard blocks supply
//! options to the hosts they match. `Include` and `Match` are not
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
            "proxyjump" => {
                target.proxy_jump.get_or_insert(value);
            }
            _ => {}
        }
    }

    let mut out: Vec<Connection> = Vec::new();
    for alias in blocks.iter().flat_map(|b| &b.patterns) {
        if is_pattern(alias) || out.iter().any(|c| c.name == *alias) {
            continue;
        }
        // As in OpenSSH: every matching block applies, in file order, and
        // the first value given for an option wins.
        let mut eff = global.clone();
        for b in blocks.iter().filter(|b| applies(&b.patterns, alias)) {
            merge(&mut eff, b);
        }
        let host = match &eff.host_name {
            Some(h) => expand(h, &[('h', alias)]),
            None => alias.clone(),
        };
        let user = eff.user.clone().unwrap_or_else(default_user);
        let home = crate::paths::home_dir().unwrap_or_default();
        let mut conn = Connection::new(alias.clone(), host.clone(), user.clone());
        conn.port = eff.port.unwrap_or(22);
        conn.identity_file = eff
            .identity_file
            .as_deref()
            .filter(|f| !f.eq_ignore_ascii_case("none"))
            .map(|f| {
                expand_tilde(&expand(
                    f,
                    &[
                        ('h', &host),
                        ('n', alias),
                        ('r', &user),
                        ('u', &default_user()),
                        ('d', &home.to_string_lossy()),
                    ],
                ))
            });
        conn.proxy_jump = eff
            .proxy_jump
            .clone()
            .filter(|j| !j.eq_ignore_ascii_case("none"));
        conn.group = Some("ssh-config".into());
        out.push(conn);
    }
    out
}

/// Replace `%x` tokens; `%%` is a percent sign, unknown tokens stay.
fn expand(value: &str, tokens: &[(char, &str)]) -> String {
    let mut out = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('%') => out.push('%'),
            Some(t) => match tokens.iter().find(|(k, _)| *k == t) {
                Some((_, v)) => out.push_str(v),
                None => out.extend(['%', t]),
            },
            None => out.push('%'),
        }
    }
    out
}

/// Whether a `Host` line applies: some pattern matches and no `!` one does.
fn applies(patterns: &[String], host: &str) -> bool {
    let hit = |p: &str| {
        wildcard(
            &p.chars().collect::<Vec<_>>(),
            &host.chars().collect::<Vec<_>>(),
        )
    };
    !patterns.iter().filter_map(|p| p.strip_prefix('!')).any(hit)
        && patterns.iter().any(|p| !p.starts_with('!') && hit(p))
}

fn wildcard(p: &[char], s: &[char]) -> bool {
    match (p.first(), s.first()) {
        (None, None) => true,
        (Some('*'), _) => wildcard(&p[1..], s) || (!s.is_empty() && wildcard(p, &s[1..])),
        (Some('?'), Some(_)) => wildcard(&p[1..], &s[1..]),
        (Some(a), Some(b)) if a == b => wildcard(&p[1..], &s[1..]),
        _ => false,
    }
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
        // Same answer as `ssh -G db` with this file.
        assert_eq!(db.user, "fallback");
        assert_eq!(db.proxy_jump.as_deref(), Some("bastion"));
        assert_eq!(db.port, 22);
    }

    #[test]
    fn openssh_precedence_and_tokens() {
        let conns = parse(
            "Host *\n User first\nHost web\n HostName %h.example.com\n User second\n \
             IdentityFile /keys/%r-%n\n ProxyJump none\nHost w* !web\n Port 1\nHost we?\n Port 2\n \
             ProxyJump bastion\n",
        );
        assert_eq!(conns.len(), 1);
        let c = &conns[0];
        assert_eq!(
            (c.host.as_str(), c.user.as_str()),
            ("web.example.com", "first")
        );
        assert_eq!(c.port, 2);
        assert_eq!(c.identity_file, Some(PathBuf::from("/keys/first-web")));
        assert_eq!(c.proxy_jump, None);
    }
}
