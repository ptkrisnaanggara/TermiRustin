//! Session recording in the asciicast v2 format (compatible with
//! `asciinema play`), plus replay and search.
//!
//! Recordings can be encrypted at rest (`.tcast`): the file holds an ephemeral
//! X25519 public key, then each asciicast line sealed separately with
//! XChaCha20-Poly1305 under a key shared with the recording vault (see
//! [`crate::crypto::Vault`]). Writing needs only the vault's public key;
//! reading needs the vault passphrase. Frames are numbered, so they cannot be
//! reordered or dropped from the middle without detection.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::json;
use x25519_dalek::{PublicKey, StaticSecret};

use crate::crypto;

const ENC_MAGIC: &[u8; 8] = b"TRZREC1\n";
pub const PLAIN_EXT: &str = "cast";
pub const ENC_EXT: &str = "tcast";

/// Where recorded lines go: a plain asciicast file, or sealed frames.
struct Sink {
    out: BufWriter<File>,
    key: Option<crypto::Key>,
    frame: u64,
}

impl Sink {
    fn line(&mut self, line: &str) -> Result<()> {
        match &self.key {
            None => writeln!(self.out, "{line}")?,
            Some(key) => {
                let sealed = crypto::seal(key, line.as_bytes(), &self.frame.to_le_bytes());
                self.frame += 1;
                self.out.write_all(&(sealed.len() as u32).to_le_bytes())?;
                self.out.write_all(&sealed)?;
            }
        }
        Ok(())
    }
}

pub struct Recorder {
    out: Sink,
    start: Instant,
    flushed: Instant,
    /// Bytes of an incomplete UTF-8 sequence carried to the next chunk.
    pending: Vec<u8>,
    pub path: PathBuf,
}

impl Recorder {
    /// Start a recording. With `seal_to`, the file is encrypted to that
    /// public key (the recording vault's).
    pub fn create(
        path: &Path,
        cols: u16,
        rows: u16,
        title: &str,
        seal_to: Option<&PublicKey>,
    ) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = create_private(path)?;
        let mut out = Sink {
            out: BufWriter::new(file),
            key: None,
            frame: 0,
        };
        if let Some(public) = seal_to {
            let (eph, key) = crypto::ephemeral_key(public);
            out.out.write_all(ENC_MAGIC)?;
            out.out.write_all(eph.as_bytes())?;
            out.key = Some(key);
        }
        let header = json!({
            "version": 2,
            "width": cols,
            "height": rows,
            "timestamp": chrono::Utc::now().timestamp(),
            "title": title,
            "env": { "TERM": std::env::var("TERM").unwrap_or_else(|_| "xterm-256color".into()) },
        });
        out.line(&header.to_string())?;
        Ok(Self {
            out,
            start: Instant::now(),
            flushed: Instant::now(),
            pending: Vec::new(),
            path: path.to_path_buf(),
        })
    }

    /// Record terminal output.
    pub fn output(&mut self, data: &[u8]) -> Result<()> {
        self.pending.extend_from_slice(data);
        let valid = match std::str::from_utf8(&self.pending) {
            Ok(_) => self.pending.len(),
            Err(e) if e.error_len().is_none() => e.valid_up_to(),
            Err(_) => self.pending.len(), // genuinely invalid: write it lossily
        };
        let chunk: Vec<u8> = self.pending.drain(..valid).collect();
        if !chunk.is_empty() {
            let text = String::from_utf8_lossy(&chunk);
            self.event("o", &text)?;
        }
        Ok(())
    }

    pub fn resize(&mut self, cols: u16, rows: u16) -> Result<()> {
        self.event("r", &format!("{cols}x{rows}"))
    }

    fn event(&mut self, kind: &str, data: &str) -> Result<()> {
        let t = self.start.elapsed().as_secs_f64();
        self.out
            .line(&json!([(t * 1e6).round() / 1e6, kind, data]).to_string())?;
        // Lose little if the program is killed.
        if self.flushed.elapsed() > Duration::from_secs(1) {
            self.out.out.flush()?;
            self.flushed = Instant::now();
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<PathBuf> {
        if !self.pending.is_empty() {
            let rest = std::mem::take(&mut self.pending);
            self.event("o", &String::from_utf8_lossy(&rest))?;
        }
        self.out.out.flush()?;
        Ok(self.path)
    }
}

#[cfg(unix)]
fn create_private(path: &Path) -> Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("creating {}", path.display()))
}

#[cfg(not(unix))]
fn create_private(path: &Path) -> Result<File> {
    File::create(path).with_context(|| format!("creating {}", path.display()))
}

/// A file name like `web-20261219-101500.cast` (`.tcast` when encrypted).
pub fn new_recording_path(dir: &Path, connection: &str, encrypted: bool) -> PathBuf {
    let safe: String = connection
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    dir.join(format!(
        "{safe}-{}.{}",
        chrono::Local::now().format("%Y%m%d-%H%M%S"),
        if encrypted { ENC_EXT } else { PLAIN_EXT }
    ))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub time: f64,
    pub kind: String,
    pub data: String,
}

pub struct Cast {
    pub header: serde_json::Value,
    pub events: Vec<Event>,
}

pub fn is_encrypted(path: &Path) -> bool {
    let mut magic = [0u8; 8];
    File::open(path)
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut magic))
        .is_ok()
        && &magic == ENC_MAGIC
}

pub fn is_recording(path: &Path) -> bool {
    path.extension()
        .is_some_and(|x| x == PLAIN_EXT || x == ENC_EXT)
}

/// The asciicast lines of a recording, decrypting with `secret` if needed.
pub fn read_lines(path: &Path, secret: Option<&StaticSecret>) -> Result<Vec<String>> {
    let data = std::fs::read(path).with_context(|| format!("opening {}", path.display()))?;
    let Some(rest) = data.strip_prefix(ENC_MAGIC.as_slice()) else {
        return Ok(String::from_utf8_lossy(&data)
            .lines()
            .map(str::to_string)
            .collect());
    };
    let secret = secret.with_context(|| {
        format!(
            "{} is encrypted; unlock the recording vault to read it",
            path.display()
        )
    })?;
    if rest.len() < 32 {
        bail!("{} is truncated", path.display());
    }
    let (eph, mut frames) = rest.split_at(32);
    let eph: [u8; 32] = eph.try_into().expect("length checked");
    let key = crypto::recipient_key(secret, &PublicKey::from(eph));
    let mut lines = Vec::new();
    let mut index = 0u64;
    while frames.len() >= 4 {
        let len = u32::from_le_bytes(frames[..4].try_into().expect("4 bytes")) as usize;
        let Some(frame) = frames.get(4..4 + len) else {
            break; // last frame cut short (e.g. the session crashed mid-write)
        };
        let plain = crypto::open(&key, frame, &index.to_le_bytes())
            .with_context(|| format!("{}: frame {index}", path.display()))?;
        lines.push(String::from_utf8_lossy(&plain).into_owned());
        frames = &frames[4 + len..];
        index += 1;
    }
    Ok(lines)
}

pub fn load(path: &Path, secret: Option<&StaticSecret>) -> Result<Cast> {
    let mut lines = read_lines(path, secret)?.into_iter();
    let header: serde_json::Value =
        serde_json::from_str(&lines.next().context("empty recording")?)?;
    if header.get("version").and_then(|v| v.as_u64()) != Some(2) {
        bail!("{} is not an asciicast v2 file", path.display());
    }
    let mut events = Vec::new();
    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        let v: serde_json::Value = serde_json::from_str(&line)?;
        if let (Some(t), Some(k), Some(d)) = (v[0].as_f64(), v[1].as_str(), v[2].as_str()) {
            events.push(Event {
                time: t,
                kind: k.into(),
                data: d.into(),
            });
        }
    }
    Ok(Cast { header, events })
}

/// Encrypt a plain recording to the vault's public key, writing a `.tcast`
/// next to it and removing the original. Returns the new path.
pub fn encrypt_file(path: &Path, public: &PublicKey) -> Result<PathBuf> {
    if is_encrypted(path) {
        bail!("{} is already encrypted", path.display());
    }
    let lines = read_lines(path, None)?;
    let target = path.with_extension(ENC_EXT);
    let file = create_private(&target)?;
    let (eph, key) = crypto::ephemeral_key(public);
    let mut sink = Sink {
        out: BufWriter::new(file),
        key: Some(key),
        frame: 0,
    };
    sink.out.write_all(ENC_MAGIC)?;
    sink.out.write_all(eph.as_bytes())?;
    for line in lines.iter().filter(|l| !l.trim().is_empty()) {
        sink.line(line)?;
    }
    sink.out.flush()?;
    drop(sink);
    std::fs::remove_file(path)?;
    Ok(target)
}

/// Write a decrypted copy as a plain asciicast file (for `asciinema play`).
pub fn export_plain(path: &Path, secret: Option<&StaticSecret>, out: &Path) -> Result<()> {
    let mut text = read_lines(path, secret)?.join("\n");
    text.push('\n');
    let mut f = create_private(out)?;
    f.write_all(text.as_bytes())?;
    Ok(())
}

/// Replay output events to `out`. Pauses longer than `max_idle` are shortened.
pub fn play(cast: &Cast, out: &mut impl Write, speed: f64, max_idle: f64) -> Result<()> {
    let speed = if speed > 0.0 { speed } else { 1.0 };
    let mut last = 0.0;
    for e in cast.events.iter().filter(|e| e.kind == "o") {
        let wait = (e.time - last).clamp(0.0, max_idle) / speed;
        last = e.time;
        if wait > 0.0 {
            std::thread::sleep(Duration::from_secs_f64(wait));
        }
        out.write_all(e.data.as_bytes())?;
        out.flush()?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub file: PathBuf,
    pub time: f64,
    pub line: String,
}

#[derive(Debug, Default)]
pub struct SearchResult {
    pub hits: Vec<Hit>,
    /// Encrypted recordings that were skipped because no key was given.
    pub locked: usize,
}

/// Recording files in `dir`, oldest first.
pub fn list(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| is_recording(p))
        .collect();
    files.sort();
    files
}

/// Find recorded output lines containing `query` (case-insensitive).
pub fn search(dir: &Path, query: &str, secret: Option<&StaticSecret>) -> Result<SearchResult> {
    let needle = query.to_lowercase();
    let mut result = SearchResult::default();
    let hits = &mut result.hits;
    for file in list(dir) {
        if secret.is_none() && is_encrypted(&file) {
            result.locked += 1;
            continue;
        }
        let Ok(cast) = load(&file, secret) else {
            continue;
        };
        // Rebuild lines across event boundaries so a match split over two
        // writes is still found.
        let mut line = String::new();
        let mut line_start = 0.0;
        for e in cast.events.iter().filter(|e| e.kind == "o") {
            for ch in strip_ansi(&e.data).chars() {
                if line.is_empty() {
                    line_start = e.time;
                }
                if ch == '\n' {
                    push_hit(hits, &file, line_start, &line, &needle);
                    line.clear();
                } else if ch != '\r' {
                    line.push(ch);
                }
            }
        }
        push_hit(hits, &file, line_start, &line, &needle);
    }
    Ok(result)
}

fn push_hit(hits: &mut Vec<Hit>, file: &Path, time: f64, line: &str, needle: &str) {
    if !line.is_empty() && line.to_lowercase().contains(needle) {
        hits.push(Hit {
            file: file.to_path_buf(),
            time,
            line: line.trim().to_string(),
        });
    }
}

/// Remove ANSI escape sequences (CSI and OSC) from terminal output.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                // CSI: parameters, then one final byte in @..~
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                // OSC: ends with BEL or ESC \
                while let Some(c) = chars.next() {
                    if c == '\x07' {
                        break;
                    }
                    if c == '\x1b' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            // Others, like ESC ( B: intermediates, then one final byte.
            Some(' '..='/') => while chars.next().is_some_and(|c| (' '..='/').contains(&c)) {},
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_load_search() {
        let dir = std::env::temp_dir().join(format!("trs-rec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("web.cast");
        let mut rec = Recorder::create(&path, 80, 24, "web", None).unwrap();
        rec.output(b"\x1b[32m$ \x1b[0muptime\r\n").unwrap();
        // "é" split across two writes must not be mangled.
        let e = "caf\u{e9} 10:00 up 3 da".as_bytes();
        rec.output(&e[..4]).unwrap();
        rec.output(&e[4..]).unwrap();
        rec.output(b"ys\r\n").unwrap();
        rec.resize(100, 30).unwrap();
        rec.finish().unwrap();

        let cast = load(&path, None).unwrap();
        assert_eq!(cast.header["width"], 80);
        let text: String = cast
            .events
            .iter()
            .filter(|e| e.kind == "o")
            .map(|e| e.data.as_str())
            .collect();
        assert!(text.contains("caf\u{e9}"));

        let hits = search(&dir, "UP 3 DAYS", None).unwrap().hits;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].line, "caf\u{e9} 10:00 up 3 days");
        assert_eq!(
            search(&dir, "$ uptime", None).unwrap().hits.len(),
            1,
            "colors stripped"
        );

        let mut out = Vec::new();
        play(&cast, &mut out, 100.0, 0.01).unwrap();
        assert!(String::from_utf8(out).unwrap().contains("uptime"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn encrypted_recording() {
        let dir = std::env::temp_dir().join(format!("trs-rec-enc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let vault = crypto::Vault::create("pw").unwrap();
        let public = vault.public_key().unwrap();
        let path = dir.join("db.tcast");
        let mut rec = Recorder::create(&path, 80, 24, "db", Some(&public)).unwrap();
        rec.output(b"SELECT secret_value FROM t;\r\n").unwrap();
        rec.finish().unwrap();

        let raw = std::fs::read(&path).unwrap();
        assert!(is_encrypted(&path));
        assert!(!String::from_utf8_lossy(&raw).contains("secret_value"));
        assert!(load(&path, None).is_err());
        let locked = search(&dir, "secret", None).unwrap();
        assert_eq!((locked.hits.len(), locked.locked), (0, 1));

        let secret = vault.unlock("pw").unwrap();
        let cast = load(&path, Some(&secret)).unwrap();
        assert_eq!(cast.header["title"], "db");
        assert_eq!(
            search(&dir, "secret_value", Some(&secret))
                .unwrap()
                .hits
                .len(),
            1
        );

        // Another vault cannot read it.
        let other = crypto::Vault::create("pw").unwrap().unlock("pw").unwrap();
        assert!(load(&path, Some(&other)).is_err());

        // Swapping two frames is detected.
        let mut lines_ok = Recorder::create(&dir.join("x.cast"), 80, 24, "x", None).unwrap();
        lines_ok.output(b"one\r\n").unwrap();
        lines_ok.finish().unwrap();
        let converted = encrypt_file(&dir.join("x.cast"), &public).unwrap();
        assert!(!dir.join("x.cast").exists());
        assert_eq!(
            load(&converted, Some(&secret)).unwrap().events[0].data,
            "one\r\n"
        );
        let mut bytes = std::fs::read(&converted).unwrap();
        let first_len = u32::from_le_bytes(bytes[40..44].try_into().unwrap()) as usize;
        let second_start = 40 + 4 + first_len;
        let mut swapped = bytes[..40].to_vec();
        swapped.extend_from_slice(&bytes[second_start..]);
        swapped.extend_from_slice(&bytes[40..second_start]);
        bytes = swapped;
        std::fs::write(&converted, &bytes).unwrap();
        assert!(load(&converted, Some(&secret)).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ansi() {
        assert_eq!(strip_ansi("\x1b[30m\x1b(B\x1b[mok"), "ok");
        assert_eq!(strip_ansi("\x1b]0;title\x07a\x1b[1;31mb\x1b[0m"), "ab");
    }
}
