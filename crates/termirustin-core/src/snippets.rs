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

/// Fill `{{name}}` placeholders (spaces inside the braces are ignored, as in
/// [`placeholders`]). Unfilled placeholders are an error. Values are inserted
/// as they are, even if they contain braces.
pub fn render(command: &str, vars: &[(String, String)]) -> Result<String> {
    let mut out = String::with_capacity(command.len());
    let mut rest = command;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else { break };
        out.push_str(&rest[..start]);
        let name = after[..end].trim();
        if name.is_empty() {
            out.push_str(&rest[start..start + 2 + end + 2]);
        } else {
            match vars.iter().find(|(k, _)| k.trim() == name) {
                Some((_, v)) => out.push_str(v),
                None => bail!("missing value for placeholder '{name}' (pass it as {name}=VALUE)"),
            }
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Text to type at a prompt without running it. Several lines are safe only
/// as a bracketed paste, which the shell must have turned on; None if not.
pub fn insertable(text: &str, bracketed_paste: bool) -> Option<String> {
    let text = text.trim_end_matches(['\r', '\n']);
    if !text.contains(['\r', '\n']) {
        return Some(text.to_string());
    }
    bracketed_paste.then(|| format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "")))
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

    /// Keep the history of a connection that was renamed.
    pub fn rename(old: &str, new: &str) -> Result<()> {
        let (from, to) = (Self::for_connection(old)?, Self::for_connection(new)?);
        if from.path.exists() && !to.path.exists() {
            std::fs::rename(from.path, to.path)?;
        }
        Ok(())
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
///
/// A line counts only if the server echoed it. Passwords typed at a `sudo`
/// or `mysql -p` prompt are not echoed, so they never reach the history.
/// When in doubt (e.g. the echo is redrawn beyond recognition) the line is
/// dropped.
#[derive(Default)]
pub struct LineCapture {
    line: String,
    dirty: bool,
    in_escape: bool,
    /// Something was typed since the last Enter.
    typing: bool,
    /// The prompt in front of the current line asks for a secret.
    secret: bool,
    /// Server output on the current row, before typing started.
    row: Vec<u8>,
    /// Server output since the current line was started.
    echo: Vec<u8>,
    /// Entered lines whose echo has not been seen yet.
    waiting: Vec<Unconfirmed>,
}

struct Unconfirmed {
    line: String,
    echo: Vec<u8>,
    /// Give up after this many more line breaks from the server.
    newlines: usize,
}

const ROW_LIMIT: usize = 1024;
const ECHO_LIMIT: usize = 16 * 1024;

fn push_tail(buf: &mut Vec<u8>, data: &[u8], limit: usize) {
    buf.extend_from_slice(data);
    if buf.len() > limit {
        buf.drain(..buf.len() - limit);
    }
}

impl LineCapture {
    /// Feed typed bytes; returns completed command lines already echoed.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<String> {
        for ch in String::from_utf8_lossy(bytes).chars() {
            if self.in_escape {
                // Any escape sequence (arrows, Home, …) means the line was
                // edited in ways we cannot follow.
                if ch.is_ascii_alphabetic() || ch == '~' {
                    self.in_escape = false;
                }
                continue;
            }
            if !self.typing && !matches!(ch, '\r' | '\n') {
                self.typing = true;
                self.secret = asks_for_secret(&self.row);
                self.echo.clear();
            }
            match ch {
                '\r' | '\n' => {
                    if !self.dirty && !self.secret && !self.line.trim().is_empty() {
                        self.waiting.push(Unconfirmed {
                            line: self.line.clone(),
                            echo: std::mem::take(&mut self.echo),
                            newlines: self.waiting.len() + 1,
                        });
                    }
                    self.reset();
                }
                '\x1b' => {
                    self.in_escape = true;
                    self.dirty = true;
                }
                '\x7f' | '\x08' => {
                    self.line.pop();
                }
                // Ctrl-C / Ctrl-D / Ctrl-U: line abandoned
                '\x03' | '\x04' | '\x15' => self.reset(),
                '\t' => self.dirty = true,
                c if c.is_control() => self.dirty = true,
                c => self.line.push(c),
            }
        }
        self.confirmed()
    }

    /// Text was put at the prompt without being typed: what follows is only
    /// part of a command, so the line is not recorded.
    pub fn inserted(&mut self) {
        self.typing = true;
        self.dirty = true;
    }

    /// Feed server output; returns entered lines whose echo has now arrived.
    pub fn output(&mut self, data: &[u8]) -> Vec<String> {
        match data.iter().rposition(|b| *b == b'\n') {
            Some(i) => {
                self.row.clear();
                push_tail(&mut self.row, &data[i + 1..], ROW_LIMIT);
            }
            None => push_tail(&mut self.row, data, ROW_LIMIT),
        }
        if self.typing {
            push_tail(&mut self.echo, data, ECHO_LIMIT);
        }
        for w in &mut self.waiting {
            let mut take = 0;
            for b in data {
                if w.newlines == 0 {
                    break;
                }
                take += 1;
                if *b == b'\n' {
                    w.newlines -= 1;
                }
            }
            push_tail(&mut w.echo, &data[..take], ECHO_LIMIT);
        }
        self.confirmed()
    }

    fn reset(&mut self) {
        self.line.clear();
        self.echo.clear();
        self.dirty = false;
        self.typing = false;
        self.secret = false;
    }

    fn confirmed(&mut self) -> Vec<String> {
        let mut done = Vec::new();
        self.waiting.retain(|w| {
            if echoed(&w.echo, &w.line) {
                done.push(w.line.clone());
                return false;
            }
            w.newlines > 0
        });
        done
    }
}

fn asks_for_secret(row: &[u8]) -> bool {
    let row = String::from_utf8_lossy(row).to_lowercase();
    ["password", "passphrase", "passcode", "passwd"]
        .iter()
        .any(|w| row.contains(w))
}

/// Whether `line` shows up in the terminal output `echo`.
fn echoed(echo: &[u8], line: &str) -> bool {
    let squash = |s: &str| -> String {
        s.chars()
            .filter(|c| !c.is_control() && !c.is_whitespace())
            .collect()
    };
    let text = String::from_utf8_lossy(echo);
    let want = line.trim();
    let squashed = squash(want);
    text.split('\n').any(|row| {
        // The second form still matches a long line the shell wrapped.
        render_row(row).contains(want)
            || squash(&crate::recording::strip_ansi(row)).contains(&squashed)
    })
}

/// What one row looks like after backspaces, cursor moves and erasures.
fn render_row(row: &str) -> String {
    let mut cells: Vec<char> = Vec::new();
    let mut cur = 0usize;
    let mut chars = row.chars();
    while let Some(c) = chars.next() {
        match c {
            '\x08' => cur = cur.saturating_sub(1),
            '\r' => cur = 0,
            '\x1b' => {
                if chars.next() != Some('[') {
                    continue;
                }
                let mut arg = String::new();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        let n = arg.parse::<usize>().unwrap_or(1).clamp(1, ECHO_LIMIT);
                        match c {
                            'C' => cur = (cur + n).min(ECHO_LIMIT),
                            'D' => cur = cur.saturating_sub(n),
                            'K' if arg.is_empty() || arg == "0" => cells.truncate(cur),
                            _ => {}
                        }
                        break;
                    }
                    arg.push(c);
                }
            }
            c if c.is_control() => {}
            c => {
                if cells.len() <= cur {
                    cells.resize(cur + 1, ' ');
                }
                cells[cur] = c;
                cur += 1;
            }
        }
    }
    cells.into_iter().collect()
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
    fn render_spaces_and_braces_in_values() {
        let vars = vec![("file".to_string(), "{{x}}".to_string())];
        assert_eq!(
            render("tail {{ file }} {{", &vars).unwrap(),
            "tail {{x}} {{"
        );
    }

    #[test]
    fn inserting_never_runs() {
        assert_eq!(insertable("ls\n", false).unwrap(), "ls");
        assert_eq!(insertable("a\nb", false), None);
        assert_eq!(
            insertable("a\nb\x1b[201~", true).unwrap(),
            "\x1b[200~a\nb[201~\x1b[201~"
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

    /// Type into a shell that echoes with a slight delay.
    fn typed(c: &mut LineCapture, keys: &[u8], echo: &[u8]) -> Vec<String> {
        let mut out = c.feed(keys);
        out.extend(c.output(echo));
        out
    }

    #[test]
    fn line_capture() {
        let mut c = LineCapture::default();
        c.output(b"$ ");
        assert_eq!(typed(&mut c, b"ls -la\r", b"ls -la\r\n"), vec!["ls -la"]);
        assert_eq!(
            typed(
                &mut c,
                b"gti\x7f\x7fit status\r",
                b"gti\x08\x1b[K\x08\x1b[Kit status\r\n"
            ),
            vec!["git status"]
        );
        assert!(
            typed(&mut c, b"ec\tho\r", b"echo\r\n").is_empty(),
            "tab completion is not trusted"
        );
        assert!(
            typed(&mut c, b"\x1b[Ax\r", b"lsx\r\n").is_empty(),
            "history recall is not trusted"
        );
        assert!(typed(&mut c, b"rm -rf /tmp/x\x03", b"rm -rf /tmp/x^C\r\n").is_empty());
        // Echo that arrives before Enter, key by key, with colors.
        assert!(typed(&mut c, b"l", b"\x1b[31ml\x1b[0m").is_empty());
        assert!(typed(&mut c, b"s", b"\x08\x1b[32mls\x1b[0m").is_empty());
        assert_eq!(c.feed(b"\r"), vec!["ls"]);
        c.output(b"\r\n$ ");
        // A long line wrapped by the shell, and two lines typed ahead.
        assert_eq!(
            typed(&mut c, b"echo aaaa bbbb\r", b"echo aaaa \rbbbb\r\n"),
            vec!["echo aaaa bbbb"]
        );
        assert_eq!(
            typed(&mut c, b"uptime\rdf -h\r", b"uptime\r\ndf -h\r\n"),
            vec!["uptime", "df -h"]
        );
    }

    #[test]
    fn passwords_are_never_captured() {
        let mut c = LineCapture::default();
        c.output(b"$ ");
        assert_eq!(typed(&mut c, b"sudo id\r", b"sudo id\r\n").len(), 1);
        c.output(b"[sudo] password for me: ");
        assert!(typed(&mut c, b"Hunter2\r", b"\r\n").is_empty());
        assert!(c.output(b"uid=0(root) Hunter2\r\n$ ").is_empty());
        // An unusual prompt: only the missing echo gives it away.
        c.output(b"Kata sandi: ");
        assert!(typed(&mut c, b"Hunter2\r", b"\r\nok\r\n$ ").is_empty());
        // Masked with stars.
        c.output(b"Token: ");
        assert!(typed(&mut c, b"Hunter2\r", b"*******\r\n$ ").is_empty());
        // Even a prompt that echoes, if it asks for a password.
        c.output(b"Password: ");
        assert!(typed(&mut c, b"Hunter2\r", b"Hunter2\r\n$ ").is_empty());
        assert_eq!(typed(&mut c, b"ls\r", b"ls\r\n"), vec!["ls"]);
    }

    #[test]
    fn unicode_line_capture() {
        let mut c = LineCapture::default();
        assert_eq!(
            typed(&mut c, b"echo \xc3\xa9\r", b"echo \xc3\xa9\r\n"),
            vec!["echo é"]
        );
    }
}
