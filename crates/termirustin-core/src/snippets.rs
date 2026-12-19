//! Saved commands ("snippets") and per-connection command history.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snippet {
    pub name: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Snippets {
    #[serde(default, rename = "snippet")]
    pub items: Vec<Snippet>,
    #[serde(skip)]
    path: Option<PathBuf>,
}

impl Snippets {
    pub fn load_default() -> Result<Self> {
        Self::load(&crate::paths::config_dir()?.join("snippets.toml"))
    }

    pub fn load(path: &Path) -> Result<Self> {
        let mut s: Snippets = if path.exists() {
            toml::from_str(&std::fs::read_to_string(path)?)
                .with_context(|| format!("parsing {}", path.display()))?
        } else {
            Snippets::default()
        };
        s.path = Some(path.to_path_buf());
        Ok(s)
    }

    pub fn save(&self) -> Result<()> {
        let path = self.path.as_ref().context("no file path")?;
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(path, toml::to_string_pretty(self)?)?;
        Ok(())
    }

    pub fn get(&self, name: &str) -> Option<&Snippet> {
        self.items.iter().find(|s| s.name == name)
    }

    pub fn add(&mut self, snippet: Snippet) -> Result<()> {
        if self.get(&snippet.name).is_some() {
            bail!("a snippet named '{}' already exists", snippet.name);
        }
        self.items.push(snippet);
        self.items.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(())
    }

    pub fn remove(&mut self, name: &str) -> Option<Snippet> {
        let i = self.items.iter().position(|s| s.name == name)?;
        Some(self.items.remove(i))
    }

    pub fn search(&self, query: &str) -> Vec<&Snippet> {
        let q = query.to_lowercase();
        self.items
            .iter()
            .filter(|s| {
                q.is_empty()
                    || s.name.to_lowercase().contains(&q)
                    || s.command.to_lowercase().contains(&q)
                    || s.description
                        .as_deref()
                        .unwrap_or("")
                        .to_lowercase()
                        .contains(&q)
                    || s.tags.iter().any(|t| t.to_lowercase().contains(&q))
            })
            .collect()
    }
}

/// The distinct `{{name}}` placeholders in a command, in order of appearance.
pub fn placeholders(command: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = command;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else { break };
        let name = after[..end].trim().to_string();
        if !name.is_empty() && !out.contains(&name) {
            out.push(name);
        }
        rest = &after[end + 2..];
    }
    out
}

/// Fill `{{name}}` placeholders. Unfilled placeholders are an error.
pub fn render(command: &str, vars: &[(String, String)]) -> Result<String> {
    let mut out = command.to_string();
    for (k, v) in vars {
        out = out.replace(&format!("{{{{{k}}}}}"), v);
    }
    if let Some(start) = out.find("{{") {
        let rest = &out[start + 2..];
        let name = rest.split("}}").next().unwrap_or(rest);
        bail!("missing value for placeholder '{name}' (pass it as {name}=VALUE)");
    }
    Ok(out)
}

/// Command history, one file per connection under the data directory.
pub struct History {
    path: PathBuf,
}

const HISTORY_LIMIT: usize = 2000;

impl History {
    pub fn for_connection(name: &str) -> Result<Self> {
        let safe: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        Ok(Self {
            path: crate::paths::data_dir()?
                .join("history")
                .join(format!("{safe}.txt")),
        })
    }

    pub fn at(path: PathBuf) -> Self {
        Self { path }
    }

    /// Append a command, skipping blanks, immediate repeats, and commands
    /// typed with a leading space (the usual shell convention for "don't
    /// remember this").
    pub fn push(&self, command: &str) -> Result<()> {
        if command.trim().is_empty() || command.starts_with(' ') || command.contains('\n') {
            return Ok(());
        }
        let command = command.trim();
        let entries = self.entries();
        if entries.last().map(String::as_str) == Some(command) {
            return Ok(());
        }
        if let Some(d) = self.path.parent() {
            std::fs::create_dir_all(d)?;
        }
        if entries.len() >= HISTORY_LIMIT {
            let keep = &entries[entries.len() + 1 - HISTORY_LIMIT..];
            let mut text = keep.join("\n");
            text.push('\n');
            text.push_str(command);
            text.push('\n');
            std::fs::write(&self.path, text)?;
            return Ok(());
        }
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        writeln!(opts.open(&self.path)?, "{command}")?;
        Ok(())
    }

    /// Oldest first.
    pub fn entries(&self) -> Vec<String> {
        std::fs::read_to_string(&self.path)
            .map(|t| t.lines().map(str::to_string).collect())
            .unwrap_or_default()
    }

    /// Most recent first, without duplicates, filtered by `query`.
    pub fn search(&self, query: &str) -> Vec<String> {
        let q = query.to_lowercase();
        let mut seen = std::collections::HashSet::new();
        self.entries()
            .into_iter()
            .rev()
            .filter(|c| q.is_empty() || c.to_lowercase().contains(&q))
            .filter(|c| seen.insert(c.clone()))
            .collect()
    }
}

/// Reconstructs command lines from keystrokes sent to an interactive shell.
/// Lines edited with cursor keys or completed with Tab are dropped rather
/// than recorded wrong.
#[derive(Default)]
pub struct LineCapture {
    line: String,
    dirty: bool,
    in_escape: bool,
}

impl LineCapture {
    /// Feed typed bytes; returns completed command lines.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<String> {
        let mut done = Vec::new();
        for ch in String::from_utf8_lossy(bytes).chars() {
            if self.in_escape {
                // Any escape sequence (arrows, Home, …) means the line was
                // edited in ways we cannot follow.
                if ch.is_ascii_alphabetic() || ch == '~' {
                    self.in_escape = false;
                }
                continue;
            }
            match ch {
                '\r' | '\n' => {
                    if !self.dirty && !self.line.trim().is_empty() {
                        done.push(self.line.clone());
                    }
                    self.line.clear();
                    self.dirty = false;
                }
                '\x1b' => {
                    self.in_escape = true;
                    self.dirty = true;
                }
                '\x7f' | '\x08' => {
                    self.line.pop();
                }
                '\x03' | '\x04' | '\x15' => {
                    // Ctrl-C / Ctrl-D / Ctrl-U: line abandoned
                    self.line.clear();
                    self.dirty = false;
                }
                '\t' => self.dirty = true,
                c if c.is_control() => self.dirty = true,
                c => self.line.push(c),
            }
        }
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_placeholders() {
        assert_eq!(
            placeholders("scp {{file}} {{host}}:{{file}} {{ x"),
            vec!["file", "host"]
        );
        assert!(placeholders("ls -la").is_empty());
    }

    #[test]
    fn render_placeholders() {
        let vars = vec![("svc".to_string(), "nginx".to_string())];
        assert_eq!(
            render("systemctl restart {{svc}}", &vars).unwrap(),
            "systemctl restart nginx"
        );
        assert!(
            render("tail -f {{file}}", &vars)
                .unwrap_err()
                .to_string()
                .contains("file")
        );
    }

    #[test]
    fn snippets_roundtrip() {
        let path = std::env::temp_dir().join(format!("trs-snip-{}.toml", std::process::id()));
        let mut s = Snippets::load(&path).unwrap();
        s.add(Snippet {
            name: "disk".into(),
            command: "df -h".into(),
            description: Some("free space".into()),
            tags: vec![],
        })
        .unwrap();
        assert!(
            s.add(Snippet {
                name: "disk".into(),
                command: "x".into(),
                description: None,
                tags: vec![]
            })
            .is_err()
        );
        s.save().unwrap();
        let s = Snippets::load(&path).unwrap();
        assert_eq!(s.search("SPACE")[0].command, "df -h");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn history_dedup_and_search() {
        let path = std::env::temp_dir().join(format!("trs-hist-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let h = History::at(path.clone());
        for c in ["ls", "ls", "df -h", " secret", "ls", "", "uptime"] {
            h.push(c).unwrap();
        }
        assert_eq!(h.entries(), vec!["ls", "df -h", "ls", "uptime"]);
        assert_eq!(h.search(""), vec!["uptime", "ls", "df -h"]);
        assert_eq!(h.search("DF"), vec!["df -h"]);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn line_capture() {
        let mut c = LineCapture::default();
        assert_eq!(c.feed(b"ls -la\r"), vec!["ls -la"]);
        assert_eq!(c.feed(b"gti\x7f\x7fit status\r"), vec!["git status"]);
        assert!(
            c.feed(b"ec\tho\r").is_empty(),
            "tab completion is not trusted"
        );
        assert!(
            c.feed(b"\x1b[Ax\r").is_empty(),
            "history recall is not trusted"
        );
        assert!(c.feed(b"rm -rf /tmp/x\x03").is_empty());
        assert_eq!(c.feed(b"echo \xc3\xa9\r"), vec!["echo é"]);
    }
}
