//! `rz` / `sz` in workspace tabs: when a program on the server starts a
//! ZMODEM transfer, the tab hands the byte stream to the local lrzsz tools
//! (`rz` to receive into the Downloads folder, `sz` to send a file you pick),
//! then goes back to being a terminal.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::mpsc;

/// What the server started.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Direction {
    /// The server runs `sz`: we receive.
    Receive,
    /// The server runs `rz`: we send.
    Send,
}

/// ZRQINIT (sender ready) and ZRINIT (receiver ready) hex headers.
const ZRQINIT: &[u8] = b"**\x18B00";
const ZRINIT: &[u8] = b"**\x18B01";

/// Eight CAN then eight backspaces: aborts a ZMODEM session.
pub const CANCEL: &[u8] = b"\x18\x18\x18\x18\x18\x18\x18\x18\x08\x08\x08\x08\x08\x08\x08\x08";

/// Find the start of a ZMODEM session in terminal output.
pub fn detect(data: &[u8]) -> Option<(Direction, usize)> {
    let find = |pat: &[u8]| data.windows(pat.len()).position(|w| w == pat);
    match (find(ZRQINIT), find(ZRINIT)) {
        (Some(a), Some(b)) if b < a => Some((Direction::Send, b)),
        (Some(a), _) => Some((Direction::Receive, a)),
        (None, Some(b)) => Some((Direction::Send, b)),
        (None, None) => None,
    }
}

pub enum Event {
    Progress(String),
    Done(Result<(), String>),
}

/// A running local `rz` or `sz`.
pub struct Transfer {
    input: mpsc::UnboundedSender<Vec<u8>>,
    kill: Option<tokio::sync::oneshot::Sender<()>>,
    pub direction: Direction,
    pub dir: PathBuf,
}

impl Transfer {
    /// Bytes from the server for the local tool.
    pub fn feed(&self, data: &[u8]) {
        let _ = self.input.send(data.to_vec());
    }

    pub fn cancel(&mut self) {
        if let Some(k) = self.kill.take() {
            let _ = k.send(());
        }
    }
}

fn tool(name: &str) -> Option<PathBuf> {
    let candidates = [name.to_string(), format!("l{name}")];
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for c in &candidates {
            for ext in ["", ".exe"] {
                let p = dir.join(format!("{c}{ext}"));
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// Start the local side. `to_remote` receives the bytes for the server;
/// `events` gets progress lines from lrzsz and, last, `Done`.
pub fn start(
    direction: Direction,
    files: &[PathBuf],
    download_dir: &Path,
    to_remote: impl Fn(Vec<u8>) + Send + 'static,
    events: impl Fn(Event) + Send + Sync + 'static,
) -> Result<Transfer> {
    let (name, args): (&str, Vec<std::ffi::OsString>) = match direction {
        // -E: rename instead of overwriting an existing file.
        Direction::Receive => ("rz", vec!["-b".into(), "-E".into(), "-v".into()]),
        Direction::Send => {
            let mut a: Vec<std::ffi::OsString> = vec!["-b".into(), "-v".into(), "--".into()];
            a.extend(files.iter().map(|f| f.as_os_str().to_owned()));
            ("sz", a)
        }
    };
    let program = tool(name).with_context(|| {
        format!(
            "`{name}` was not found on this computer; install lrzsz to transfer files with rz/sz"
        )
    })?;
    let mut child = Command::new(program)
        .args(args)
        .current_dir(download_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("starting {name}"))?;
    let mut stdin = child.stdin.take().expect("piped");
    let mut stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");

    let (input, mut input_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    tokio::spawn(async move {
        while let Some(data) = input_rx.recv().await {
            if stdin.write_all(&data).await.is_err() {
                break;
            }
            let _ = stdin.flush().await;
        }
    });
    tokio::spawn(async move {
        let mut buf = vec![0u8; 32 * 1024];
        while let Ok(n) = stdout.read(&mut buf).await {
            if n == 0 {
                break;
            }
            to_remote(buf[..n].to_vec());
        }
    });
    let events = std::sync::Arc::new(events);
    let progress = events.clone();
    tokio::spawn(async move {
        // lrzsz redraws its progress with \r; report the latest line.
        let mut buf = vec![0u8; 4096];
        let mut line = Vec::new();
        while let Ok(n) = stderr.read(&mut buf).await {
            if n == 0 {
                break;
            }
            for &b in &buf[..n] {
                if b == b'\r' || b == b'\n' {
                    let text = String::from_utf8_lossy(&line).trim().to_string();
                    if !text.is_empty() {
                        progress(Event::Progress(text));
                    }
                    line.clear();
                } else {
                    line.push(b);
                }
            }
        }
    });
    let (kill, kill_rx) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        let result = tokio::select! {
            status = child.wait() => match status {
                Ok(s) if s.success() => Ok(()),
                Ok(s) => Err(format!("{name} exited with {s}")),
                Err(e) => Err(e.to_string()),
            },
            _ = kill_rx => {
                let _ = child.kill().await;
                Err("cancelled".into())
            }
        };
        events(Event::Done(result));
    });
    Ok(Transfer {
        input,
        kill: Some(kill),
        direction,
        dir: download_dir.to_path_buf(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_headers() {
        assert_eq!(detect(b"hello"), None);
        assert_eq!(
            detect(b"rz\r**\x18B00000000000000\r\n"),
            Some((Direction::Receive, 3))
        );
        assert_eq!(
            detect(b"rz waiting...\r\n**\x18B0100000023be50\r\n"),
            Some((Direction::Send, 15))
        );
    }
}
