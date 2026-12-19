//! SFTP helpers on top of `russh-sftp`.

use std::path::Path;

use anyhow::{Context, Result};
use russh_sftp::client::SftpSession;
use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Entry {
    pub name: String,
    pub kind: EntryKind,
    pub size: u64,
    /// Unix time of last modification.
    pub modified: Option<u32>,
    /// Permission bits, e.g. `0o644`.
    pub mode: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    Dir,
    File,
    Symlink,
    Other,
}

impl EntryKind {
    pub fn marker(self) -> char {
        match self {
            EntryKind::Dir => 'd',
            EntryKind::File => '-',
            EntryKind::Symlink => 'l',
            EntryKind::Other => '?',
        }
    }
}

/// List a remote directory: directories first, then by name.
pub async fn list(sftp: &SftpSession, path: &str) -> Result<Vec<Entry>> {
    let mut out = Vec::new();
    for e in sftp
        .read_dir(path)
        .await
        .with_context(|| format!("listing {path}"))?
    {
        let name = e.file_name().to_string();
        if name == "." || name == ".." {
            continue;
        }
        let meta = e.metadata();
        let ft = e.file_type();
        let kind = if ft.is_dir() {
            EntryKind::Dir
        } else if ft.is_symlink() {
            EntryKind::Symlink
        } else if ft.is_file() {
            EntryKind::File
        } else {
            EntryKind::Other
        };
        out.push(Entry {
            name,
            kind,
            size: meta.size.unwrap_or(0),
            modified: meta.mtime,
            mode: meta.permissions.map(|p| p & 0o7777),
        });
    }
    out.sort_by(|a, b| {
        (b.kind == EntryKind::Dir)
            .cmp(&(a.kind == EntryKind::Dir))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(out)
}

/// List a local directory the same way as [`list`]. A symlink to a
/// directory counts as a directory.
pub fn list_local(dir: &Path) -> Result<Vec<Entry>> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).with_context(|| format!("listing {}", dir.display()))? {
        let e = e?;
        let meta = std::fs::symlink_metadata(e.path())?;
        let ft = meta.file_type();
        let kind = if ft.is_symlink() {
            if e.path().is_dir() {
                EntryKind::Dir
            } else {
                EntryKind::Symlink
            }
        } else if ft.is_dir() {
            EntryKind::Dir
        } else if ft.is_file() {
            EntryKind::File
        } else {
            EntryKind::Other
        };
        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            Some(meta.permissions().mode() & 0o7777)
        };
        #[cfg(not(unix))]
        let mode = None;
        out.push(Entry {
            name: e.file_name().to_string_lossy().into_owned(),
            kind,
            size: meta.len(),
            modified: meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as u32),
            mode,
        });
    }
    out.sort_by(|a, b| {
        (b.kind == EntryKind::Dir)
            .cmp(&(a.kind == EntryKind::Dir))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(out)
}

/// Read a remote text file of at most `max` bytes. Binary files (with NUL
/// bytes or invalid UTF-8) are refused.
pub async fn read_text(sftp: &SftpSession, remote: &str, max: usize) -> Result<String> {
    let (data, truncated) = read_prefix(sftp, remote, max).await?;
    if truncated {
        anyhow::bail!(
            "{remote} is larger than {} and was not opened",
            crate::monitor::human_bytes(max as f64)
        );
    }
    if data.contains(&0) {
        anyhow::bail!("{remote} looks like a binary file");
    }
    String::from_utf8(data).map_err(|_| anyhow::anyhow!("{remote} is not UTF-8 text"))
}

/// Replace a remote file's contents (an existing file keeps its permissions).
pub async fn write_file(sftp: &SftpSession, remote: &str, data: &[u8]) -> Result<()> {
    let mut f = sftp
        .create(remote)
        .await
        .with_context(|| format!("writing {remote}"))?;
    f.write_all(data).await?;
    f.shutdown().await?;
    Ok(())
}

/// Copy a remote file to a local path. Returns the number of bytes copied.
pub async fn download(
    sftp: &SftpSession,
    remote: &str,
    local: &Path,
    mut progress: impl FnMut(u64),
) -> Result<u64> {
    let mut src = sftp
        .open(remote)
        .await
        .with_context(|| format!("opening {remote}"))?;
    let mut dst = tokio::fs::File::create(local)
        .await
        .with_context(|| format!("creating {}", local.display()))?;
    copy(&mut src, &mut dst, &mut progress).await
}

/// Copy a local file to a remote path. Returns the number of bytes copied.
pub async fn upload(
    sftp: &SftpSession,
    local: &Path,
    remote: &str,
    mut progress: impl FnMut(u64),
) -> Result<u64> {
    let mut src = tokio::fs::File::open(local)
        .await
        .with_context(|| format!("opening {}", local.display()))?;
    let mut dst = sftp
        .create(remote)
        .await
        .with_context(|| format!("creating {remote}"))?;
    let n = copy(&mut src, &mut dst, &mut progress).await?;
    dst.shutdown().await?;
    Ok(n)
}

/// Read at most `max` bytes of a remote file.
pub async fn read_prefix(sftp: &SftpSession, remote: &str, max: usize) -> Result<(Vec<u8>, bool)> {
    let file = sftp
        .open(remote)
        .await
        .with_context(|| format!("opening {remote}"))?;
    let mut buf = Vec::new();
    file.take(max as u64 + 1).read_to_end(&mut buf).await?;
    let truncated = buf.len() > max;
    buf.truncate(max);
    Ok((buf, truncated))
}

async fn copy<R, W>(src: &mut R, dst: &mut W, progress: &mut impl FnMut(u64)) -> Result<u64>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let mut buf = vec![0u8; 256 * 1024];
    let mut total = 0u64;
    loop {
        let n = src.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        dst.write_all(&buf[..n]).await?;
        total += n as u64;
        progress(total);
    }
    dst.flush().await?;
    Ok(total)
}

/// What happened when a remote file was edited locally.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditOutcome {
    Unchanged,
    Saved { bytes: u64 },
}

/// The editor to use: `$VISUAL`, `$EDITOR`, else a platform default.
/// GUI editors must wait for the file to close (e.g. `code --wait`).
pub fn editor_command() -> Vec<String> {
    let from_env = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .ok()
        .filter(|e| !e.trim().is_empty());
    let cmd = from_env.unwrap_or_else(|| {
        if cfg!(windows) {
            "notepad".into()
        } else if which("nano") {
            "nano".into()
        } else {
            "vi".into()
        }
    });
    cmd.split_whitespace().map(str::to_string).collect()
}

fn which(program: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|p| p.join(program).is_file()))
        .unwrap_or(false)
}

/// Download `remote` to a private temporary file, open it in the local
/// editor, and write it back if it changed. A file that does not exist yet
/// starts empty and is created only if something was written.
pub async fn edit_remote(
    sftp: &SftpSession,
    remote: &str,
    editor: &[String],
) -> Result<EditOutcome> {
    let (program, args) = editor.split_first().context("no editor configured")?;
    let exists = sftp.try_exists(remote).await.unwrap_or(false);
    let original = if exists {
        sftp.read(remote)
            .await
            .with_context(|| format!("reading {remote}"))?
    } else {
        Vec::new()
    };

    let dir = std::env::temp_dir().join(format!(
        "termirustin-edit-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis()
    ));
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    }
    let name = remote
        .rsplit('/')
        .next()
        .filter(|n| !n.is_empty())
        .unwrap_or("file");
    let local = dir.join(name);
    std::fs::write(&local, &original)?;

    let result = async {
        let status = tokio::process::Command::new(program)
            .args(args)
            .arg(&local)
            .status()
            .await
            .with_context(|| format!("starting editor '{program}'"))?;
        if !status.success() {
            anyhow::bail!("editor exited with {status}; the remote file was not changed");
        }
        let edited = std::fs::read(&local)?;
        if edited == original || (!exists && edited.is_empty()) {
            return Ok(EditOutcome::Unchanged);
        }
        let mut f = sftp
            .create(remote)
            .await
            .with_context(|| format!("writing {remote}"))?;
        f.write_all(&edited).await?;
        f.shutdown().await?;
        Ok(EditOutcome::Saved {
            bytes: edited.len() as u64,
        })
    }
    .await;
    let _ = std::fs::remove_dir_all(&dir);
    result
}

/// `0o755` → `rwxr-xr-x`.
pub fn mode_string(mode: u32) -> String {
    let mut s = String::with_capacity(9);
    for shift in [6, 3, 0] {
        let bits = (mode >> shift) & 7;
        s.push(if bits & 4 != 0 { 'r' } else { '-' });
        s.push(if bits & 2 != 0 { 'w' } else { '-' });
        s.push(if bits & 1 != 0 { 'x' } else { '-' });
    }
    s
}

#[cfg(test)]
mod tests {
    #[test]
    fn mode() {
        assert_eq!(super::mode_string(0o755), "rwxr-xr-x");
        assert_eq!(super::mode_string(0o640), "rw-r-----");
    }
}
