//! Lets the Agent Bridge (`termirustin agent serve`) run an agent's commands in a visible workspace tab
//! labelled with the agent's name, like a colleague typing in a terminal
//! next to yours.
//!
//! A running workspace listens on a socket only this user can open
//! (`workspace.sock` in the data directory, mode 0600; a per-user named pipe
//! on Windows). The bridge sends one JSON line per command and gets one back.
//! When no workspace is running, the bridge runs the command itself, out of
//! sight, as before.
//!
//! In the tab, the command is typed into the shell between two printf
//! markers, so its output and exit status can be told apart from everything
//! else on screen. The markers are built at run time, so the echo of the
//! typed line never matches them.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

use crate::crypto;

const MAX_OUTPUT: usize = 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireRequest {
    pub agent: String,
    pub connection: String,
    pub command: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Reply {
    pub output: String,
    pub exit_code: Option<i32>,
    pub error: Option<String>,
    /// The tab's position (1-based) when the command ran in the workspace.
    #[serde(default)]
    pub tab: Option<usize>,
}

pub struct Request {
    pub agent: String,
    pub connection: String,
    pub command: String,
    reply: oneshot::Sender<Reply>,
}

impl Request {
    pub fn fail(self, error: String) {
        let _ = self.reply.send(Reply {
            error: Some(error),
            ..Reply::default()
        });
    }

    /// The bytes to type into the shell, and the state that collects the
    /// result.
    pub fn start(self) -> (Vec<u8>, Pending) {
        let marker = format!("TRZ{}", crypto::to_hex(&crypto::random::<6>()));
        // One line, so the shell echoes nothing between the markers; `eval`
        // keeps multi-line commands and `cd` working as typed. A leading
        // space keeps the line out of most shells' history. The end marker
        // starts on a new line even if the output does not end with one.
        let line = format!(
            " printf '%s_B\\n' {marker}; eval {cmd}; printf '\\n%s_E%d\\n' {marker} $?\n",
            cmd = crate::keys::shell_quote(self.command.trim_end())
        );
        (
            line.replace('\n', "\r").into_bytes(),
            Pending {
                begin: format!("{marker}_B"),
                end: format!("{marker}_E"),
                reply: Some(self.reply),
                buf: Vec::new(),
                started: false,
                scanned: 0,
                truncated: false,
            },
        )
    }
}

pub struct Pending {
    begin: String,
    end: String,
    reply: Option<oneshot::Sender<Reply>>,
    /// Output so far: before `started`, everything since the command was
    /// typed; after it, only what the command printed.
    buf: Vec<u8>,
    started: bool,
    /// `buf` holds no end marker before this offset.
    scanned: usize,
    /// The start of a very long output was dropped.
    truncated: bool,
}

impl Pending {
    /// Returns the bytes after this command's end marker line once it has
    /// finished (they belong to the next command), or None while running.
    fn feed(&mut self, data: &[u8]) -> Option<Vec<u8>> {
        self.buf.extend_from_slice(data);
        if !self.started {
            let Some(at) = find_line(&self.buf, 0, self.begin.as_bytes()) else {
                drop_front(&mut self.buf, MAX_OUTPUT);
                return None;
            };
            let newline = self.buf[at..].iter().position(|b| *b == b'\n')?;
            self.buf.drain(..at + newline + 1);
            self.started = true;
        }
        let Some(end_at) = find_line(&self.buf, self.scanned, self.end.as_bytes()) else {
            // Keep memory bounded; the end of the output is what matters.
            self.truncated |= drop_front(&mut self.buf, MAX_OUTPUT);
            self.scanned = self.buf.len().saturating_sub(self.end.len());
            return None;
        };
        self.scanned = end_at;
        let after = end_at + self.end.len();
        let newline = self.buf[after..].iter().position(|b| *b == b'\n')?;
        let code: Option<i32> = String::from_utf8_lossy(&self.buf[after..after + newline])
            .trim()
            .parse()
            .ok();
        let output = crate::recording::strip_ansi(&String::from_utf8_lossy(&self.buf[..end_at]))
            .replace('\r', "")
            .trim_end_matches('\n')
            .to_string();
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(Reply {
                output: truncate(output, self.truncated),
                exit_code: code,
                error: None,
                tab: None,
            });
        }
        Some(self.buf[after + newline + 1..].to_vec())
    }
}

/// Once `buf` holds more than twice `keep` bytes, keep only the last `keep`.
fn drop_front(buf: &mut Vec<u8>, keep: usize) -> bool {
    let long = buf.len() > 2 * keep;
    if long {
        buf.drain(..buf.len() - keep);
    }
    long
}

/// Position, at or after `from`, of `marker` at the start of a line (after
/// optional escape sequences or carriage returns), as printed by the command,
/// not as echoed.
fn find_line(buf: &[u8], mut from: usize, marker: &[u8]) -> Option<usize> {
    while let Some(i) = buf
        .get(from..)?
        .windows(marker.len())
        .position(|w| w == marker)
    {
        let at = from + i;
        let line_start = buf[..at]
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(0, |n| n + 1);
        let prefix = crate::recording::strip_ansi(&String::from_utf8_lossy(&buf[line_start..at]));
        if prefix.trim_matches('\r').is_empty() {
            return Some(at);
        }
        from = at + marker.len();
    }
    None
}

fn truncate(s: String, already: bool) -> String {
    let mut cut = s.len().saturating_sub(MAX_OUTPUT);
    if cut == 0 && !already {
        return s;
    }
    while !s.is_char_boundary(cut) {
        cut += 1;
    }
    format!("[… output truncated …]\n{}", &s[cut..])
}

/// Pass shell output to the agent commands waiting in a tab.
pub fn on_output(pending: &mut Vec<Pending>, data: &[u8]) {
    let mut data = data.to_vec();
    while let Some(first) = pending.first_mut() {
        match first.feed(&data) {
            Some(rest) => {
                pending.remove(0);
                data = rest;
            }
            None => break,
        }
    }
}

/// The tab closed: fail every waiting command.
pub fn on_closed(pending: &mut Vec<Pending>) {
    for mut p in pending.drain(..) {
        if let Some(reply) = p.reply.take() {
            let _ = reply.send(Reply {
                error: Some("the workspace tab was closed before the command finished".into()),
                ..Reply::default()
            });
        }
    }
}

async fn serve_one<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    tx: mpsc::UnboundedSender<Request>,
) -> Result<()> {
    let (read, mut write) = tokio::io::split(stream);
    let mut line = String::new();
    BufReader::new(read.take(64 * 1024))
        .read_line(&mut line)
        .await?;
    let wire: WireRequest = serde_json::from_str(&line).context("bad request")?;
    let (reply_tx, reply_rx) = oneshot::channel();
    tx.send(Request {
        agent: wire.agent,
        connection: wire.connection,
        command: wire.command,
        reply: reply_tx,
    })
    .map_err(|_| anyhow::anyhow!("workspace closed"))?;
    let reply = reply_rx.await.unwrap_or_else(|_| Reply {
        error: Some("the workspace closed".into()),
        ..Reply::default()
    });
    let mut out = serde_json::to_vec(&reply)?;
    out.push(b'\n');
    write.write_all(&out).await?;
    write.shutdown().await?;
    Ok(())
}

/// Ask a running workspace to run a command. `Ok(None)` when no workspace
/// is listening.
pub async fn run_in_workspace(req: &WireRequest, timeout: Duration) -> Result<Option<Reply>> {
    let Some(stream) = imp::connect().await else {
        return Ok(None);
    };
    let (read, mut write) = tokio::io::split(stream);
    let mut line = serde_json::to_vec(req)?;
    line.push(b'\n');
    write.write_all(&line).await?;
    let mut answer = String::new();
    match tokio::time::timeout(timeout, BufReader::new(read).read_line(&mut answer)).await {
        Err(_) => bail!(
            "the command is still running in the workspace after {}s; its output is visible there",
            timeout.as_secs()
        ),
        Ok(r) => {
            r?;
        }
    }
    Ok(Some(
        serde_json::from_str(&answer).context("bad reply from the workspace")?,
    ))
}

/// Start listening for the bridge. The listener stops when the returned
/// guard is dropped. None if another workspace is already listening or the
/// socket could not be created.
pub async fn listen(tx: mpsc::UnboundedSender<Request>) -> Option<imp::Guard> {
    imp::listen(tx).await.ok().flatten()
}

#[cfg(unix)]
pub mod imp {
    use super::*;
    use std::path::PathBuf;
    use tokio::net::{UnixListener, UnixStream};

    fn path() -> Result<PathBuf> {
        Ok(crate::paths::data_dir()?.join("workspace.sock"))
    }

    pub async fn connect() -> Option<UnixStream> {
        UnixStream::connect(path().ok()?).await.ok()
    }

    pub struct Guard {
        path: PathBuf,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            self.task.abort();
            let _ = std::fs::remove_file(&self.path);
        }
    }

    pub async fn listen(tx: mpsc::UnboundedSender<Request>) -> Result<Option<Guard>> {
        let path = path()?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        if UnixStream::connect(&path).await.is_ok() {
            return Ok(None); // another workspace owns it
        }
        let _ = std::fs::remove_file(&path);
        // Create the socket with no permissions for others from the start.
        let old = unsafe { libc::umask(0o077) };
        let listener = UnixListener::bind(&path);
        unsafe { libc::umask(old) };
        let listener = listener?;
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let tx = tx.clone();
                tokio::spawn(async move {
                    let _ = serve_one(stream, tx).await;
                });
            }
        });
        Ok(Some(Guard { path, task }))
    }
}

#[cfg(windows)]
pub mod imp {
    use super::*;
    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient, ServerOptions};

    fn name() -> String {
        let user = std::env::var("USERNAME").unwrap_or_else(|_| "user".into());
        format!(r"\\.\pipe\termirustin-workspace-{user}")
    }

    pub async fn connect() -> Option<NamedPipeClient> {
        ClientOptions::new().open(name()).ok()
    }

    pub struct Guard {
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    pub async fn listen(tx: mpsc::UnboundedSender<Request>) -> Result<Option<Guard>> {
        let name = name();
        // Fails if another workspace already owns the pipe. Remote clients
        // are rejected; the default security descriptor limits access to
        // this user and administrators.
        let mut server = match ServerOptions::new()
            .first_pipe_instance(true)
            .reject_remote_clients(true)
            .create(&name)
        {
            Ok(s) => s,
            Err(_) => return Ok(None),
        };
        let task = tokio::spawn(async move {
            loop {
                if server.connect().await.is_err() {
                    break;
                }
                let next = match ServerOptions::new()
                    .reject_remote_clients(true)
                    .create(&name)
                {
                    Ok(s) => s,
                    Err(_) => break,
                };
                let stream = std::mem::replace(&mut server, next);
                let tx = tx.clone();
                tokio::spawn(async move {
                    let _ = serve_one(stream, tx).await;
                });
            }
        });
        Ok(Some(Guard { task }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending() -> (Vec<u8>, Pending, oneshot::Receiver<Reply>) {
        let (tx, rx) = oneshot::channel();
        let (bytes, p) = Request {
            agent: "a".into(),
            connection: "c".into(),
            command: "ls /".into(),
            reply: tx,
        }
        .start();
        (bytes, p, rx)
    }

    #[test]
    fn collects_output_between_markers() {
        let (typed, p, mut rx) = pending();
        let mut list = vec![p];
        let marker = list[0].begin.trim_end_matches("_B").to_string();
        // The shell echoes what was typed: it must not count as a marker.
        let echo = String::from_utf8(typed).unwrap().replace('\r', "\r\n");
        on_output(&mut list, format!("$ {echo}").as_bytes());
        assert_eq!(list.len(), 1);
        on_output(
            &mut list,
            format!("{marker}_B\r\nbin\r\n\x1b[01;34metc\x1b[0m\r\n").as_bytes(),
        );
        assert_eq!(list.len(), 1);
        on_output(&mut list, format!("{marker}_E2\r\n$ ").as_bytes());
        assert!(list.is_empty());
        let reply = rx.try_recv().unwrap();
        assert_eq!(reply.output, "bin\netc");
        assert_eq!(reply.exit_code, Some(2));
    }

    #[test]
    fn queued_commands_split_correctly() {
        let (_, p1, mut rx1) = pending();
        let (_, p2, mut rx2) = pending();
        let m1 = p1.begin.trim_end_matches("_B").to_string();
        let m2 = p2.begin.trim_end_matches("_B").to_string();
        let mut list = vec![p1, p2];
        on_output(
            &mut list,
            format!("{m1}_B\r\none\r\n{m1}_E0\r\n{m2}_B\r\ntwo\r\n{m2}_E1\r\n").as_bytes(),
        );
        assert!(list.is_empty());
        assert_eq!(rx1.try_recv().unwrap().output, "one");
        let r2 = rx2.try_recv().unwrap();
        assert_eq!((r2.output.as_str(), r2.exit_code), ("two", Some(1)));
    }

    #[test]
    fn output_without_final_newline_finishes() {
        let (typed, p, mut rx) = pending();
        assert!(String::from_utf8(typed).unwrap().contains(r"'\n%s_E%d\n'"));
        let m = p.begin.trim_end_matches("_B").to_string();
        let mut list = vec![p];
        // Byte by byte: markers may be split anywhere.
        for b in format!("{m}_B\r\nhello\r\n{m}_E0\r\n$ ").bytes() {
            on_output(&mut list, &[b]);
        }
        assert!(list.is_empty());
        assert_eq!(rx.try_recv().unwrap().output, "hello");
    }

    #[test]
    fn huge_output_finishes_truncated() {
        let (_, p, mut rx) = pending();
        let m = p.begin.trim_end_matches("_B").to_string();
        let mut list = vec![p];
        on_output(&mut list, format!("{m}_B\r\n").as_bytes());
        let chunk = "0123456789abcde\n".repeat(2048);
        for _ in 0..8 * 1024 * 1024 / chunk.len() {
            on_output(&mut list, chunk.as_bytes());
        }
        on_output(&mut list, format!("last\r\n{m}_E3\r\n").as_bytes());
        let r = rx.try_recv().unwrap();
        assert_eq!(r.exit_code, Some(3));
        assert!(r.output.starts_with("[… output truncated"));
        assert!(r.output.ends_with("last"));
        assert!(r.output.len() < MAX_OUTPUT + 100);
    }

    #[test]
    fn closed_tab_fails_waiters() {
        let (_, p, mut rx) = pending();
        let mut list = vec![p];
        on_closed(&mut list);
        assert!(rx.try_recv().unwrap().error.is_some());
    }
}
