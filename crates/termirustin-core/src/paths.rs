//! Where TermiRustin keeps its files.
//!
//! Set `TERMIRUSTIN_HOME` to keep everything in one directory (handy for tests
//! and portable installs); otherwise the platform's standard config and data
//! directories are used.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

fn project_dirs() -> Result<directories::ProjectDirs> {
    directories::ProjectDirs::from("dev", "termirustin", "termirustin")
        .context("could not determine a home directory")
}

/// Directory for `connections.toml` and other settings.
pub fn config_dir() -> Result<PathBuf> {
    if let Ok(home) = std::env::var("TERMIRUSTIN_HOME") {
        return Ok(PathBuf::from(home));
    }
    Ok(project_dirs()?.config_dir().to_path_buf())
}

/// Directory for recordings and the agent audit log.
pub fn data_dir() -> Result<PathBuf> {
    if let Ok(home) = std::env::var("TERMIRUSTIN_HOME") {
        return Ok(PathBuf::from(home).join("data"));
    }
    Ok(project_dirs()?.data_dir().to_path_buf())
}

pub fn connections_file() -> Result<PathBuf> {
    Ok(config_dir()?.join("connections.toml"))
}

pub fn recordings_dir() -> Result<PathBuf> {
    Ok(data_dir()?.join("recordings"))
}

pub fn agent_audit_log() -> Result<PathBuf> {
    Ok(data_dir()?.join("agent-audit.jsonl"))
}

/// The user's home directory.
pub fn home_dir() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf())
}

/// Expand a leading `~` to the home directory.
pub fn expand_tilde(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        if let Some(home) = home_dir() {
            return home.join(rest);
        }
    } else if path == "~"
        && let Some(home) = home_dir()
    {
        return home;
    }
    PathBuf::from(path)
}

/// Where downloads go: the user's Downloads folder, else the home directory.
pub fn download_dir() -> Option<PathBuf> {
    directories::UserDirs::new()
        .and_then(|d| d.download_dir().map(Path::to_path_buf))
        .filter(|p| p.is_dir())
        .or_else(home_dir)
}

/// `~/.ssh`.
pub fn ssh_dir() -> Option<PathBuf> {
    home_dir().map(|h| h.join(".ssh"))
}

fn make_parent(path: &Path) -> Result<()> {
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    Ok(())
}

/// Create a new file readable only by its owner (mode 0600 on unix).
/// Fails if the file already exists.
#[cfg(unix)]
pub fn create_private(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    make_parent(path)?;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("creating {}", path.display()))?;
    f.write_all(data)?;
    Ok(())
}

/// Create a new file; fails if it already exists.
#[cfg(not(unix))]
pub fn create_private(path: &Path, data: &[u8]) -> Result<()> {
    make_parent(path)?;
    if path.exists() {
        anyhow::bail!("{} already exists", path.display());
    }
    std::fs::write(path, data).with_context(|| format!("creating {}", path.display()))
}
