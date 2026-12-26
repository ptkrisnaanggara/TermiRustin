//! Import hosts from an OpenSSH `~/.ssh/config` file.
//!
//! Only concrete `Host` entries become connections; wildcard blocks supply
//! options to the hosts they match. `Include` is followed as OpenSSH does it;
//! `Match` blocks are ignored.

use std::path::{Path, PathBuf};

use crate::paths::expand_tilde;
use crate::profile::{Connection, default_user};

#[derive(Default, Clone, Debug)]
struct Block {
    patterns: Vec<String>,
    /// Patterns of the blocks whose `Include` led here; all must match too.
    outer: Vec<Vec<String>>,
    host_name: Option<String>,
    user: Option<String>,
    port: Option<u16>,
    identity_file: Option<String>,
    proxy_jump: Option<String>,
}

/// Parse the text of an ssh config file into connections. Relative `Include`
/// paths start at `~/.ssh`.
pub fn parse(text: &str) -> Vec<Connection> {
    let dir = crate::paths::ssh_dir().unwrap_or_default();
    let mut blocks = Vec::new();
    read(text, &dir, 0, &[], &mut blocks);
    connections(&blocks)
}

/// As in OpenSSH: files that include each other stop here.
const MAX_DEPTH: usize = 16;

fn read(text: &str, dir: &Path, depth: usize, outer: &[Vec<String>], blocks: &mut Vec<Block>) {
    // Options before the first Host apply to every host.
    blocks.push(Block {
        patterns: vec!["*".into()],
        outer: outer.to_vec(),
        ..Default::default()
    });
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
                outer: outer.to_vec(),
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
        if key == "include" {
            let patterns = blocks.last().expect("never empty").patterns.clone();
            let mut inside = outer.to_vec();
            inside.push(patterns.clone());
            if depth < MAX_DEPTH {
                for file in words(value)
                    .iter()
                    .flat_map(|p| glob(&dir.join(expand_tilde(p))))
                {
                    if let Ok(text) = std::fs::read_to_string(file) {
                        read(&text, dir, depth + 1, &inside, blocks);
                    }
                }
            }
            // What follows belongs to the block the Include is in.
            blocks.push(Block {
                patterns,
                outer: outer.to_vec(),
                ..Default::default()
            });
            continue;
        }
        let target = blocks.last_mut().expect("never empty");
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
}

/// Split at spaces, except inside double quotes.
fn words(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    for c in value.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => out.push(std::mem::take(&mut word)),
            c => word.push(c),
        }
    }
    out.push(word);
    out.retain(|w| !w.is_empty());
    out
}

/// The files a path with `*` and `?` stands for, sorted.
fn glob(pattern: &Path) -> Vec<PathBuf> {
    let mut found = vec![PathBuf::new()];
    for part in pattern.components() {
        let name = part.as_os_str().to_string_lossy();
        if !name.contains(['*', '?']) {
            found.iter_mut().for_each(|p| p.push(part));
            continue;
        }
        let want: Vec<char> = name.chars().collect();
        found = found
            .iter()
            .filter_map(|dir| std::fs::read_dir(dir).ok())
            .flat_map(|entries| entries.flatten())
            .filter(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                (name.starts_with('.') || !n.starts_with('.'))
                    && wildcard(&want, &n.chars().collect::<Vec<_>>())
            })
            .map(|e| e.path())
            .collect();
    }
    found.retain(|p| p.is_file());
    found.sort();
    found
}

fn connections(blocks: &[Block]) -> Vec<Connection> {
    let mut out: Vec<Connection> = Vec::new();
    for (block, alias) in blocks
        .iter()
        .flat_map(|b| b.patterns.iter().map(move |p| (b, p)))
    {
        if is_pattern(alias)
            || out.iter().any(|c| c.name == *alias)
            || !block.outer.iter().all(|p| applies(p, alias))
        {
            continue;
        }
        // As in OpenSSH: every matching block applies, in file order, and
        // the first value given for an option wins.
        let mut eff = Block::default();
        for b in blocks
            .iter()
            .filter(|b| applies(&b.patterns, alias) && b.outer.iter().all(|p| applies(p, alias)))
        {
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
    fn follows_includes() {
        let dir = std::env::temp_dir().join(format!("trs-include-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("conf.d")).unwrap();
        let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
        write(
            "conf.d/b",
            "Host two\n HostName 2.test\nHost *\n User late\n",
        );
        write("conf.d/a", "Port 7\nHost one\n HostName 1.test\n");
        write("conf.d/.hidden", "Host no\n");
        // Inside a block: only for hosts that block matches.
        write(
            "inner",
            "User inner\nHost web\n Port 9\nHost other\n Port 10\n",
        );
        write("loop", "Include loop\nHost end\n");
        let mut blocks = Vec::new();
        read(
            "Include conf.d/* missing\nHost web\n Include \"inner\"\n HostName w.test\n\
             Host last\nInclude loop\n",
            &dir,
            0,
            &[],
            &mut blocks,
        );
        let got: Vec<_> = connections(&blocks)
            .into_iter()
            .map(|c| (c.name, c.host, c.user, c.port))
            .collect();
        let want = [
            ("one", "1.test", "late", 7),
            ("two", "2.test", "late", 7),
            ("web", "w.test", "late", 7),
            ("last", "last", "late", 7),
        ];
        assert_eq!(
            got,
            want.map(|(n, h, u, p)| (n.to_string(), h.to_string(), u.to_string(), p))
        );
        let _ = std::fs::remove_dir_all(&dir);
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
