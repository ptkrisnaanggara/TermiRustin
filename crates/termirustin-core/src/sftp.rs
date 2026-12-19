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
