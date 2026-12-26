//! SFTP helpers on top of `russh-sftp`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result};
use russh_sftp::client::SftpSession;
use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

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

/// Replace the contents of a remote file, or create it. The file is written
/// in place, so its owner, permissions and links stay. A copy of the new
/// contents is put next to it first and removed afterwards: if the connection
/// breaks half way, that copy is complete.
pub async fn write_file(sftp: &SftpSession, remote: &str, data: &[u8]) -> Result<()> {
    let part = format!("{remote}{}", part_suffix());
    // Without write access to the folder there is no copy, as before.
    let copied = matches!(sftp.try_exists(remote).await, Ok(true))
        && put(sftp, &part, data, Some(0o600)).await.is_ok();
    let mut f = match sftp.create(remote).await {
        Ok(f) => f,
        Err(e) => {
            // Nothing was changed yet.
            let _ = sftp.remove_file(part.as_str()).await;
            return Err(e).with_context(|| format!("writing {remote}"));
        }
    };
    let written = async {
        f.write_all(data).await?;
        f.shutdown().await
    }
    .await;
    match written {
        Err(e) if copied => Err(e).with_context(|| {
            format!("writing {remote} broke off; the new contents are complete in {part}")
        }),
        Err(e) => Err(e).with_context(|| format!("writing {remote}")),
        Ok(()) => {
            if copied {
                let _ = sftp.remove_file(part.as_str()).await;
            }
            Ok(())
        }
    }
}

/// Create a new remote file.
async fn put(sftp: &SftpSession, remote: &str, data: &[u8], mode: Option<u32>) -> Result<()> {
    use russh_sftp::protocol::{FileAttributes, OpenFlags};
    let mut attributes = FileAttributes::empty();
    attributes.permissions = mode;
    let mut f = sftp
        .open_with_flags_and_attributes(
            remote,
            OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE,
            attributes,
        )
        .await?;
    f.write_all(data).await?;
    f.shutdown().await?;
    Ok(())
}

/// A random name next to a file, for copies that are never continued.
fn part_suffix() -> String {
    format!(
        ".part-{}",
        crate::crypto::to_hex(&crate::crypto::random::<4>())
    )
}

/// The name a new file or folder has while it is being copied, so that an
/// interrupted copy never looks like a finished one. It depends on what is
/// copied: the same copy started again finds it and goes on from there, a
/// file that changed in between does not.
fn resume_suffix(source: &[&str]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(source.join("\0"));
    format!(".part-{}", crate::crypto::to_hex(&digest[..8]))
}

fn local_part(target: &Path, suffix: &str) -> PathBuf {
    let mut p = target.as_os_str().to_owned();
    p.push(suffix);
    p.into()
}

/// Copies being made by this program, so that the same one is not made twice
/// at once into the same partial file.
static BUSY: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

struct Claim(String);

impl Claim {
    fn new(part: &str) -> Result<Self> {
        if !BUSY.lock().unwrap().insert(part.to_string()) {
            anyhow::bail!("this copy is already running");
        }
        Ok(Self(part.to_string()))
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        BUSY.lock().unwrap().remove(&self.0);
    }
}

/// How much of a partial file is copied again: what was written last may not
/// have arrived when the connection broke.
const REWIND: u64 = 1024 * 1024;

/// Where to go on in a partial file of `have` bytes.
fn resume_at(have: Option<u64>, total: u64) -> u64 {
    match have {
        Some(n) if n <= total => n.saturating_sub(REWIND),
        _ => 0,
    }
}

/// What a file was when a copy of it started: size and time of change.
type Version = (u64, Option<u32>);

fn local_version(path: &Path) -> Result<Version> {
    let meta = std::fs::metadata(path).with_context(|| format!("opening {}", path.display()))?;
    let time = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    Ok((meta.len(), time.map(|d| d.as_secs() as u32)))
}

async fn remote_version(sftp: &SftpSession, path: &str) -> Result<Version> {
    let meta = sftp
        .metadata(path)
        .await
        .with_context(|| format!("opening {path}"))?;
    Ok((meta.size.unwrap_or(0), meta.mtime))
}

fn file_suffix(server: &str, path: &str, (size, time): Version) -> String {
    match time {
        Some(t) => resume_suffix(&[server, path, &size.to_string(), &t.to_string()]),
        // It could change without us noticing: never go on with it.
        None => part_suffix(),
    }
}

/// Copy a remote file to a local path. Returns the size of the file. A new
/// file gets its name only once it is complete; if that is interrupted, by
/// an error or by dropping the future, the same call goes on where it
/// stopped. `server` tells servers apart.
pub async fn download(
    sftp: &SftpSession,
    server: &str,
    remote: &str,
    local: &Path,
    progress: impl FnMut(u64),
) -> Result<u64> {
    if local.exists() {
        return fetch(sftp, remote, local, 0, progress).await;
    }
    let version = remote_version(sftp, remote).await?;
    let part = local_part(local, &file_suffix(server, remote, version));
    let _claim = Claim::new(&part.to_string_lossy())?;
    let have = std::fs::metadata(&part).ok().map(|m| m.len());
    let result = fetch(sftp, remote, &part, resume_at(have, version.0), progress).await;
    if result.is_err() && std::fs::metadata(&part).is_ok_and(|m| m.len() == 0) {
        let _ = std::fs::remove_file(&part);
    }
    let n = result?;
    std::fs::rename(&part, local).with_context(|| format!("creating {}", local.display()))?;
    Ok(n)
}

async fn fetch(
    sftp: &SftpSession,
    remote: &str,
    local: &Path,
    from: u64,
    mut progress: impl FnMut(u64),
) -> Result<u64> {
    let mut src = sftp
        .open(remote)
        .await
        .with_context(|| format!("opening {remote}"))?;
    let mut dst = tokio::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(local)
        .await
        .with_context(|| format!("creating {}", local.display()))?;
    dst.set_len(from).await?;
    if from > 0 {
        src.seek(std::io::SeekFrom::Start(from)).await?;
        dst.seek(std::io::SeekFrom::Start(from)).await?;
    }
    copy(&mut src, &mut dst, from, &mut progress).await
}

/// Copy a local file to a remote path. Returns the size of the file. A new
/// file gets its name only once it is complete, and an interrupted copy is
/// continued, as in [`download`].
pub async fn upload(
    sftp: &SftpSession,
    local: &Path,
    remote: &str,
    progress: impl FnMut(u64),
) -> Result<u64> {
    if !matches!(sftp.try_exists(remote).await, Ok(false)) {
        return send(sftp, local, remote, 0, progress).await;
    }
    let version = local_version(local)?;
    let part = format!(
        "{remote}{}",
        file_suffix("", &local.to_string_lossy(), version)
    );
    // The same path may be copied to several servers at once.
    let _claim = Claim::new(&format!("{:p} {part}", sftp))?;
    let have = remote_version(sftp, &part).await.ok().map(|v| v.0);
    let result = send(sftp, local, &part, resume_at(have, version.0), progress).await;
    if result.is_err() && remote_version(sftp, &part).await.is_ok_and(|v| v.0 == 0) {
        let _ = sftp.remove_file(part.as_str()).await;
    }
    let n = result?;
    sftp.rename(part.as_str(), remote)
        .await
        .with_context(|| format!("creating {remote}"))?;
    Ok(n)
}

async fn send(
    sftp: &SftpSession,
    local: &Path,
    remote: &str,
    from: u64,
    mut progress: impl FnMut(u64),
) -> Result<u64> {
    use russh_sftp::protocol::OpenFlags;
    let mut src = tokio::fs::File::open(local)
        .await
        .with_context(|| format!("opening {}", local.display()))?;
    let mut flags = OpenFlags::CREATE | OpenFlags::WRITE;
    if from == 0 {
        flags |= OpenFlags::TRUNCATE;
    }
    let mut dst = sftp
        .open_with_flags(remote, flags)
        .await
        .with_context(|| format!("creating {remote}"))?;
    if from > 0 {
        src.seek(std::io::SeekFrom::Start(from)).await?;
        dst.seek(std::io::SeekFrom::Start(from)).await?;
    }
    let n = copy(&mut src, &mut dst, from, &mut progress).await?;
    dst.shutdown().await?;
    Ok(n)
}

/// Delete what an interrupted [`download`] or [`download_tree`] left behind.
pub async fn discard_download(
    sftp: &SftpSession,
    server: &str,
    remote: &str,
    local: &Path,
) -> Result<()> {
    let tree = local_part(local, &resume_suffix(&[server, remote]));
    if tree.is_dir() {
        std::fs::remove_dir_all(&tree)?;
    }
    let version = remote_version(sftp, remote).await?;
    let file = local_part(local, &file_suffix(server, remote, version));
    if file.is_file() {
        std::fs::remove_file(&file)?;
    }
    Ok(())
}

/// Delete what an interrupted [`upload`] or [`upload_tree`] left behind.
pub async fn discard_upload(sftp: &SftpSession, local: &Path, remote: &str) -> Result<()> {
    let path = local.to_string_lossy();
    let remote = remote.trim_end_matches('/');
    let suffix = if local.is_dir() {
        resume_suffix(&["", &path])
    } else {
        file_suffix("", &path, local_version(local)?)
    };
    let part = format!("{remote}{suffix}");
    if sftp.try_exists(part.as_str()).await? {
        remove(sftp, &part).await?;
    }
    Ok(())
}

/// Rename or move a remote file or folder. Nothing is overwritten.
pub async fn rename(sftp: &SftpSession, from: &str, to: &str) -> Result<()> {
    if sftp.symlink_metadata(to).await.is_ok() {
        anyhow::bail!("{to} already exists");
    }
    sftp.rename(from, to)
        .await
        .with_context(|| format!("renaming {from}"))
}

/// Set the permission bits of a remote file or folder.
pub async fn chmod(sftp: &SftpSession, path: &str, mode: u32) -> Result<()> {
    let mut attributes = russh_sftp::protocol::FileAttributes::empty();
    attributes.permissions = Some(mode & 0o7777);
    sftp.set_metadata(path, attributes)
        .await
        .with_context(|| format!("changing the permissions of {path}"))
}

/// `755` or `0644` → permission bits.
pub fn parse_mode(text: &str) -> Result<u32> {
    let t = text.trim();
    if !(3..=4).contains(&t.len()) || !t.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
        anyhow::bail!("'{t}' is not a mode like 644 or 0755");
    }
    Ok(u32::from_str_radix(t, 8)?)
}

/// Delete a remote file, link or folder; a folder with everything in it.
/// Links are deleted, never followed.
pub async fn remove(sftp: &SftpSession, path: &str) -> Result<()> {
    let trimmed = path.trim_end_matches('/');
    if matches!(trimmed.rsplit('/').next(), None | Some("" | "." | "..")) {
        anyhow::bail!("'{path}' is not deleted");
    }
    let meta = sftp
        .symlink_metadata(trimmed)
        .await
        .with_context(|| format!("opening {path}"))?;
    if meta.is_dir() {
        remove_tree(sftp, trimmed).await
    } else {
        sftp.remove_file(trimmed)
            .await
            .with_context(|| format!("deleting {path}"))
    }
}

/// The same for this computer.
pub fn remove_local(path: &Path) -> Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        // On Windows a link to a folder is removed like a folder.
        std::fs::remove_file(path).or_else(|e| {
            if cfg!(windows) && meta.is_symlink() {
                std::fs::remove_dir(path)
            } else {
                Err(e)
            }
        })
    }
    .with_context(|| format!("deleting {}", path.display()))
}

/// Totals for copying a folder: files and bytes copied, folders created, and
/// entries left out (symlinks, devices, sockets).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct TreeStats {
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
    pub skipped: u64,
}

/// `dir/name` for a remote (always `/`-separated) path.
pub fn join_remote(dir: &str, name: &str) -> String {
    if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

/// What copying the local folder `root` would copy. Symlinks are not
/// followed, so a link loop cannot make a copy run forever.
pub fn measure_local(root: &Path) -> Result<TreeStats> {
    let mut stats = TreeStats::default();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        stats.dirs += 1;
        for e in std::fs::read_dir(&dir).with_context(|| format!("listing {}", dir.display()))? {
            let e = e?;
            let meta = std::fs::symlink_metadata(e.path())?;
            if meta.is_dir() {
                stack.push(e.path());
            } else if meta.is_file() {
                stats.files += 1;
                stats.bytes += meta.len();
            } else {
                stats.skipped += 1;
            }
        }
    }
    Ok(stats)
}

/// What copying the remote folder `root` would copy. Symlinks are not followed.
pub async fn measure_remote(sftp: &SftpSession, root: &str) -> Result<TreeStats> {
    let mut stats = TreeStats::default();
    let mut stack = vec![root.to_string()];
    while let Some(dir) = stack.pop() {
        stats.dirs += 1;
        for e in list(sftp, &dir).await? {
            match e.kind {
                EntryKind::Dir => stack.push(join_remote(&dir, &e.name)),
                EntryKind::File => {
                    stats.files += 1;
                    stats.bytes += e.size;
                }
                _ => stats.skipped += 1,
            }
        }
    }
    Ok(stats)
}

/// Copy the local folder `local` to the remote path `remote`, which must not
/// exist yet. `progress` gets the bytes copied so far across all files.
/// Symlinks and special files are skipped, never followed. An interrupted copy
/// is continued by the same call; files that are complete are not sent again.
pub async fn upload_tree(
    sftp: &SftpSession,
    local: &Path,
    remote: &str,
    progress: impl FnMut(u64),
) -> Result<TreeStats> {
    if sftp.try_exists(remote).await.unwrap_or(false) {
        anyhow::bail!("{remote} already exists on the server; not overwritten");
    }
    let suffix = resume_suffix(&["", &local.to_string_lossy()]);
    let part = format!("{}{suffix}", remote.trim_end_matches('/'));
    let _claim = Claim::new(&format!("{:p} {part}", sftp))?;
    let stats = send_tree(sftp, local, &part, progress).await?;
    sftp.rename(part.as_str(), remote)
        .await
        .with_context(|| format!("creating {remote}"))?;
    Ok(stats)
}

/// Delete a remote folder and everything in it. Symlinks are deleted, never
/// followed.
async fn remove_tree(sftp: &SftpSession, root: &str) -> Result<()> {
    let mut dirs = vec![root.to_string()];
    let mut next = 0;
    while next < dirs.len() {
        let dir = dirs[next].clone();
        next += 1;
        for e in list(sftp, &dir).await? {
            let path = join_remote(&dir, &e.name);
            if e.kind == EntryKind::Dir {
                dirs.push(path);
            } else {
                sftp.remove_file(path.as_str())
                    .await
                    .with_context(|| format!("deleting {path}"))?;
            }
        }
    }
    for dir in dirs.into_iter().rev() {
        sftp.remove_dir(dir.as_str())
            .await
            .with_context(|| format!("deleting {dir}"))?;
    }
    Ok(())
}

async fn send_tree(
    sftp: &SftpSession,
    local: &Path,
    remote: &str,
    mut progress: impl FnMut(u64),
) -> Result<TreeStats> {
    let mut stats = TreeStats::default();
    let mut stack = vec![(local.to_path_buf(), remote.to_string())];
    while let Some((src, dst)) = stack.pop() {
        // Left from an earlier try: what is already there.
        let mut done = Vec::new();
        if let Err(e) = sftp.create_dir(&dst).await {
            done = list(sftp, &dst)
                .await
                .map_err(|_| anyhow::Error::from(e).context(format!("creating {dst}")))?;
        }
        stats.dirs += 1;
        let mut entries: Vec<_> = std::fs::read_dir(&src)
            .with_context(|| format!("listing {}", src.display()))?
            .collect::<std::io::Result<_>>()?;
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let meta = std::fs::symlink_metadata(e.path())?;
            let name = e.file_name().to_string_lossy().into_owned();
            let target = join_remote(&dst, &name);
            if meta.is_dir() {
                stack.push((e.path(), target));
            } else if meta.is_file() {
                let base = stats.bytes;
                let version = local_version(&e.path())?;
                let there = done.iter().find(|d| d.name == name);
                if !there.is_some_and(|d| same(version, (d.size, d.modified))) {
                    stats.bytes +=
                        send(sftp, &e.path(), &target, 0, |n| progress(base + n)).await?;
                    // Tells a complete file from a partial or older one.
                    if let Some(time) = version.1 {
                        let mut times = russh_sftp::protocol::FileAttributes::empty();
                        (times.atime, times.mtime) = (Some(time), Some(time));
                        let _ = sftp.set_metadata(target, times).await;
                    }
                } else {
                    stats.bytes += version.0;
                    progress(stats.bytes);
                }
                stats.files += 1;
            } else {
                stats.skipped += 1;
            }
        }
    }
    Ok(stats)
}

/// Copy the remote folder `remote` to the local path `local`, which must not
/// exist yet. `progress` gets the bytes copied so far across all files.
/// Symlinks and special files are skipped, never followed. An interrupted copy
/// is continued by the same call; files that are complete are not read again.
pub async fn download_tree(
    sftp: &SftpSession,
    server: &str,
    remote: &str,
    local: &Path,
    progress: impl FnMut(u64),
) -> Result<TreeStats> {
    if local.exists() {
        anyhow::bail!("{} already exists; not overwritten", local.display());
    }
    let part = local_part(local, &resume_suffix(&[server, remote]));
    let _claim = Claim::new(&part.to_string_lossy())?;
    let stats = fetch_tree(sftp, remote, &part, progress).await?;
    std::fs::rename(&part, local).with_context(|| format!("creating {}", local.display()))?;
    Ok(stats)
}

/// Whether two files of the same name are the same version.
fn same(a: Version, b: Version) -> bool {
    a.1.is_some() && a == b
}

async fn fetch_tree(
    sftp: &SftpSession,
    remote: &str,
    local: &Path,
    mut progress: impl FnMut(u64),
) -> Result<TreeStats> {
    let mut stats = TreeStats::default();
    let mut stack = vec![(remote.to_string(), local.to_path_buf())];
    while let Some((src, dst)) = stack.pop() {
        if !dst.is_dir() {
            std::fs::create_dir(&dst).with_context(|| format!("creating {}", dst.display()))?;
        }
        stats.dirs += 1;
        for e in list(sftp, &src).await? {
            let from = join_remote(&src, &e.name);
            if !safe_name(&e.name) {
                stats.skipped += 1;
                continue;
            }
            let to = dst.join(&e.name);
            match e.kind {
                EntryKind::Dir => stack.push((from, to)),
                EntryKind::File => {
                    let base = stats.bytes;
                    let version = (e.size, e.modified);
                    if local_version(&to).is_ok_and(|v| same(v, version)) {
                        stats.bytes += e.size;
                        progress(stats.bytes);
                    } else {
                        stats.bytes += fetch(sftp, &from, &to, 0, |n| progress(base + n)).await?;
                        // Tells a complete file from a partial or older one.
                        if let Some(time) = e.modified {
                            let time =
                                std::time::UNIX_EPOCH + std::time::Duration::from_secs(time as u64);
                            let _ = std::fs::File::options()
                                .write(true)
                                .open(&to)
                                .and_then(|f| f.set_modified(time));
                        }
                    }
                    stats.files += 1;
                }
                _ => stats.skipped += 1,
            }
        }
    }
    Ok(stats)
}

/// A name from the server that is safe to create locally: one path
/// component, no separators, not `.` or `..`.
fn safe_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', '\0'])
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

/// Copy to the end. `total` is what is already there; returns the new total.
async fn copy<R, W>(
    src: &mut R,
    dst: &mut W,
    mut total: u64,
    progress: &mut impl FnMut(u64),
) -> Result<u64>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let mut buf = vec![0u8; 256 * 1024];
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
/// starts empty and is created only if something was written. If the edited
/// text cannot be written back, the local copy is kept and the error says where.
pub async fn edit_remote(
    sftp: &SftpSession,
    remote: &str,
    editor: &[String],
) -> Result<EditOutcome> {
    let (program, args) = editor.split_first().context("no editor configured")?;
    let exists = sftp
        .try_exists(remote)
        .await
        .with_context(|| format!("opening {remote}"))?;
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
        write_file(sftp, remote, &edited).await?;
        Ok(EditOutcome::Saved {
            bytes: edited.len() as u64,
        })
    }
    .await;
    if let Err(e) = result {
        // Never throw away what the user typed.
        if std::fs::read(&local).is_ok_and(|now| now != original) {
            return Err(e.context(format!(
                "{remote} was not saved; your edited copy is kept at {}",
                local.display()
            )));
        }
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e);
    }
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
    use super::*;

    #[test]
    fn measures_a_local_tree_without_following_links() {
        let root = std::env::temp_dir().join(format!("trs-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::write(root.join("top.txt"), b"12345").unwrap();
        std::fs::write(root.join("a/b/deep.bin"), vec![0u8; 1000]).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&root, root.join("a/loop")).unwrap();
        let s = measure_local(&root).unwrap();
        assert_eq!((s.files, s.dirs, s.bytes), (2, 3, 1005));
        #[cfg(unix)]
        assert_eq!(s.skipped, 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_unsafe_remote_names() {
        assert!(safe_name("file.txt"));
        assert!(!safe_name(".."));
        assert!(!safe_name("a/b"));
        assert!(!safe_name("a\\b"));
        assert!(!safe_name(""));
        assert_eq!(join_remote("/home/x", "f"), "/home/x/f");
        assert_eq!(join_remote("/", "f"), "/f");
    }

    #[test]
    fn partial_files() {
        let v = (10, Some(5));
        assert_eq!(file_suffix("a", "/x", v), file_suffix("a", "/x", v));
        for other in [
            file_suffix("b", "/x", v),
            file_suffix("a", "/y", v),
            file_suffix("a", "/x", (11, Some(5))),
            file_suffix("a", "/x", (10, Some(6))),
        ] {
            assert_ne!(file_suffix("a", "/x", v), other);
        }
        let unknown = (10, None);
        assert_ne!(
            file_suffix("a", "/x", unknown),
            file_suffix("a", "/x", unknown)
        );
        assert_eq!(resume_at(None, 100), 0);
        assert_eq!(resume_at(Some(REWIND + 7), REWIND * 2), 7);
        assert_eq!(resume_at(Some(REWIND * 3), REWIND * 2), 0, "not this file");
        let first = Claim::new("test-part").unwrap();
        assert!(Claim::new("test-part").is_err());
        drop(first);
        assert!(Claim::new("test-part").is_ok());
    }

    #[test]
    fn mode() {
        assert_eq!(parse_mode("0755").unwrap(), 0o755);
        assert!(parse_mode("789").is_err() && parse_mode("77777").is_err());
        assert_eq!(super::mode_string(0o755), "rwxr-xr-x");
        assert_eq!(super::mode_string(0o640), "rw-r-----");
    }
}
