//! Interactive remote shell in the local terminal.

use std::io::Write;
use std::time::Duration;

use anyhow::Result;
use russh::ChannelMsg;
use termirustin_core::SshSession;
use termirustin_core::recording::Recorder;
use termirustin_core::snippets::{History, LineCapture};

/// Puts the terminal in raw mode and restores it when dropped, even on error.
struct RawMode;

impl RawMode {
    fn enable() -> Result<Self> {
        crossterm::terminal::enable_raw_mode()?;
        Ok(RawMode)
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = crossterm::terminal::disable_raw_mode();
    }
}

/// Run an interactive shell until the remote side closes it.
/// Returns the remote shell's exit status when it reports one.
/// The local terminal size, or 80x24 when it is unknown or reported as 0x0.
pub fn term_size() -> (u16, u16) {
    match crossterm::terminal::size() {
        Ok((c, r)) if c > 0 && r > 0 => (c, r),
        _ => (80, 24),
    }
}

pub async fn interactive(
    session: &SshSession,
    mut recorder: Option<Recorder>,
    history: Option<History>,
) -> Result<Option<u32>> {
    let mut capture = LineCapture::default();
    let (mut cols, mut rows) = term_size();
    let term = std::env::var("TERM").unwrap_or_else(|_| "xterm-256color".into());
    let mut channel = session.open_shell(&term, cols as u32, rows as u32).await?;

    let mut input = input::Input::open()?;
    let raw = RawMode::enable()?;
    let mut stdout = std::io::stdout();
    let mut buf = vec![0u8; 8192];
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    let mut exit = None;
    let mut input_open = true;

    loop {
        tokio::select! {
            n = input.read(&mut buf), if input_open => {
                match n? {
                    0 => {
                        input_open = false;
                        channel.eof().await?;
                    }
                    n => {
                        channel.data(&buf[..n]).await?;
                        if let Some(h) = &history {
                            for line in capture.feed(&buf[..n]) {
                                let _ = h.push(&line);
                            }
                        }
                    }
                }
            }
            msg = channel.wait() => {
                match msg {
                    Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                        if let Some(h) = &history {
                            for line in capture.output(&data) {
                                let _ = h.push(&line);
                            }
                        }
                        stdout.write_all(&data)?;
                        stdout.flush()?;
                        if let Some(r) = recorder.as_mut() {
                            r.output(&data)?;
                        }
                    }
                    Some(ChannelMsg::ExitStatus { exit_status }) => exit = Some(exit_status),
                    Some(ChannelMsg::Close) | None => break,
                    _ => {}
                }
            }
            _ = tick.tick() => {
                // Follow local terminal resizes.
                if let Ok((c, r)) = crossterm::terminal::size()
                    && c > 0 && r > 0 && (c, r) != (cols, rows) {
                        (cols, rows) = (c, r);
                        channel.window_change(c as u32, r as u32, 0, 0).await?;
                        if let Some(rec) = recorder.as_mut() {
                            rec.resize(c, r)?;
                        }
                    }
            }
        }
    }
    drop(raw);
    drop(input);
    if let Some(rec) = recorder {
        let path = rec.finish()?;
        eprintln!("\r\nRecording saved to {}", path.display());
    }
    Ok(exit)
}

#[cfg(unix)]
mod input {
    //! Reads keyboard input from a separate `/dev/tty` handle in non-blocking
    //! mode, so no blocked read is left behind after the shell ends (which
    //! would otherwise swallow the next keypress in the TUI).

    use std::fs::File;
    use std::io::Read;
    use std::os::fd::AsRawFd;

    use anyhow::{Context, Result};
    use tokio::io::unix::AsyncFd;

    pub struct Input {
        fd: AsyncFd<File>,
    }

    impl Input {
        pub fn open() -> Result<Self> {
            let file = File::open("/dev/tty").context("opening /dev/tty")?;
            // SAFETY: plain fcntl calls on a descriptor we own.
            unsafe {
                let fd = file.as_raw_fd();
                let flags = libc::fcntl(fd, libc::F_GETFL);
                libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
            // SAFETY: `file` is an open descriptor owned by the AsyncFd for its
            // whole lifetime, and File::as_raw_fd always returns that descriptor.
            let fd = unsafe { AsyncFd::register(file) }
                .map_err(|e| anyhow::anyhow!("registering /dev/tty: {e}"))?;
            Ok(Self { fd })
        }

        pub async fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
            loop {
                let mut guard = self.fd.readable_mut().await?;
                match guard.try_io(|inner| inner.get_mut().read(buf)) {
                    Ok(result) => return Ok(result?),
                    Err(_would_block) => continue,
                }
            }
        }
    }
}

#[cfg(not(unix))]
mod input {
    //! Windows: a reader thread feeding a channel. The console must support
    //! virtual-terminal input for arrow keys to reach the remote side.

    use std::io::Read;

    use anyhow::Result;
    use tokio::sync::mpsc;

    pub struct Input {
        rx: mpsc::Receiver<Vec<u8>>,
    }

    impl Input {
        pub fn open() -> Result<Self> {
            let (tx, rx) = mpsc::channel(64);
            std::thread::spawn(move || {
                let mut stdin = std::io::stdin();
                let mut buf = [0u8; 4096];
                loop {
                    match stdin.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if tx.blocking_send(buf[..n].to_vec()).is_err() {
                                break;
                            }
                        }
                    }
                }
            });
            Ok(Self { rx })
        }

        pub async fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
            match self.rx.recv().await {
                Some(data) => {
                    let n = data.len().min(buf.len());
                    buf[..n].copy_from_slice(&data[..n]);
                    Ok(n)
                }
                None => Ok(0),
            }
        }
    }
}
