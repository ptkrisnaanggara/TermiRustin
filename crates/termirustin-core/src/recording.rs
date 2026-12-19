//! Session recording in the asciicast v2 format (compatible with
//! `asciinema play`), plus replay and search.

use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::json;

pub struct Recorder {
    out: BufWriter<File>,
    start: Instant,
    /// Bytes of an incomplete UTF-8 sequence carried to the next chunk.
    pending: Vec<u8>,
    pub path: PathBuf,
}

impl Recorder {
    pub fn create(path: &Path, cols: u16, rows: u16, title: &str) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = create_private(path)?;
        let mut out = BufWriter::new(file);
        let header = json!({
            "version": 2,
            "width": cols,
            "height": rows,
            "timestamp": chrono::Utc::now().timestamp(),
            "title": title,
            "env": { "TERM": std::env::var("TERM").unwrap_or_else(|_| "xterm-256color".into()) },
        });
        writeln!(out, "{header}")?;
        Ok(Self {
            out,
            start: Instant::now(),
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
        writeln!(self.out, "{}", json!([(t * 1e6).round() / 1e6, kind, data]))?;
        Ok(())
    }

    pub fn finish(mut self) -> Result<PathBuf> {
        if !self.pending.is_empty() {
            let rest = std::mem::take(&mut self.pending);
            self.event("o", &String::from_utf8_lossy(&rest))?;
        }
        self.out.flush()?;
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

/// A file name like `web-20261219-101500.cast`.
pub fn new_recording_path(dir: &Path, connection: &str) -> PathBuf {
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
        "{safe}-{}.cast",
        chrono::Local::now().format("%Y%m%d-%H%M%S")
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

pub fn load(path: &Path) -> Result<Cast> {
    let reader =
        BufReader::new(File::open(path).with_context(|| format!("opening {}", path.display()))?);
    let mut lines = reader.lines();
    let header: serde_json::Value =
        serde_json::from_str(&lines.next().context("empty recording")??)?;
    if header.get("version").and_then(|v| v.as_u64()) != Some(2) {
        bail!("{} is not an asciicast v2 file", path.display());
    }
    let mut events = Vec::new();
    for line in lines {
        let line = line?;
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

/// Find recorded output lines containing `query` (case-insensitive).
pub fn search(dir: &Path, query: &str) -> Result<Vec<Hit>> {
    let needle = query.to_lowercase();
    let mut hits = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(hits);
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "cast"))
        .collect();
    files.sort();
    for file in files {
        let Ok(cast) = load(&file) else { continue };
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
                    push_hit(&mut hits, &file, line_start, &line, &needle);
                    line.clear();
                } else if ch != '\r' {
                    line.push(ch);
                }
            }
        }
        push_hit(&mut hits, &file, line_start, &line, &needle);
    }
    Ok(hits)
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
        let mut rec = Recorder::create(&path, 80, 24, "web").unwrap();
        rec.output(b"\x1b[32m$ \x1b[0muptime\r\n").unwrap();
        // "é" split across two writes must not be mangled.
        let e = "caf\u{e9} 10:00 up 3 da".as_bytes();
        rec.output(&e[..4]).unwrap();
        rec.output(&e[4..]).unwrap();
        rec.output(b"ys\r\n").unwrap();
        rec.resize(100, 30).unwrap();
        rec.finish().unwrap();

        let cast = load(&path).unwrap();
        assert_eq!(cast.header["width"], 80);
        let text: String = cast
            .events
            .iter()
            .filter(|e| e.kind == "o")
            .map(|e| e.data.as_str())
            .collect();
        assert!(text.contains("caf\u{e9}"));

        let hits = search(&dir, "UP 3 DAYS").unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].line, "caf\u{e9} 10:00 up 3 days");
        assert_eq!(
            search(&dir, "$ uptime").unwrap().len(),
            1,
            "colors stripped"
        );

        let mut out = Vec::new();
        play(&cast, &mut out, 100.0, 0.01).unwrap();
        assert!(String::from_utf8(out).unwrap().contains("uptime"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ansi() {
        assert_eq!(strip_ansi("\x1b]0;title\x07a\x1b[1;31mb\x1b[0m"), "ab");
    }
}
