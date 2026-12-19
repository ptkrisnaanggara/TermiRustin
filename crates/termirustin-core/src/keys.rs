//! SSH key management: generate Ed25519 keys and install public keys on a
//! server (moving a password login to key login in one step).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use russh::keys::ssh_key::{LineEnding, PrivateKey, private::Ed25519Keypair};

use crate::SshSession;

/// Generate an unencrypted Ed25519 key pair at `path` and `path.pub`.
/// Unencrypted keys should be loaded into an ssh-agent or kept on an
/// encrypted disk; the file is created readable by the owner only.
pub fn generate_ed25519(path: &Path, comment: &str) -> Result<String> {
    if path.exists() {
        bail!(
            "{} already exists; refusing to overwrite it",
            path.display()
        );
    }
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|e| anyhow::anyhow!("no random source: {e}"))?;
    let mut key = PrivateKey::from(Ed25519Keypair::from_seed(&seed));
    seed.fill(0);
    key.set_comment(comment);

    let private = key.to_openssh(LineEnding::LF)?;
    let public = key.public_key().to_openssh()?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    write_private(path, private.as_bytes())?;
    std::fs::write(public_path(path), format!("{public}\n"))?;
    Ok(public)
}

#[cfg(unix)]
fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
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

#[cfg(not(unix))]
fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    std::fs::write(path, data).with_context(|| format!("creating {}", path.display()))
}

pub fn public_path(private: &Path) -> PathBuf {
    let mut s = private.as_os_str().to_owned();
    s.push(".pub");
    PathBuf::from(s)
}

/// Read a public key line, checking that it parses.
pub fn read_public(path: &Path) -> Result<String> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let line = text.lines().next().unwrap_or("").trim().to_string();
    russh::keys::ssh_key::PublicKey::from_openssh(&line)
        .with_context(|| format!("{} is not an OpenSSH public key", path.display()))?;
    Ok(line)
}

/// Quote a string for a POSIX shell.
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// The remote command that appends `pubkey` to `~/.ssh/authorized_keys`
/// unless it is already there, with the permissions sshd requires.
pub fn install_command(pubkey: &str) -> String {
    let q = shell_quote(pubkey.trim());
    format!(
        "umask 077 && mkdir -p ~/.ssh && touch ~/.ssh/authorized_keys && \
         chmod 700 ~/.ssh && chmod 600 ~/.ssh/authorized_keys && \
         (grep -qxF {q} ~/.ssh/authorized_keys || printf '%s\\n' {q} >> ~/.ssh/authorized_keys)"
    )
}

/// Install a public key for the logged-in user.
pub async fn install(session: &SshSession, pubkey: &str) -> Result<()> {
    let out = session.exec(&install_command(pubkey)).await?;
    if !out.success() {
        bail!("installing the key failed: {}", out.stderr_str().trim());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generate_and_read_back() {
        let dir = std::env::temp_dir().join(format!("trs-keys-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("id_test");
        let public = generate_ed25519(&path, "test@termirustin").unwrap();
        assert!(public.starts_with("ssh-ed25519 "));
        assert_eq!(read_public(&public_path(&path)).unwrap(), public);
        russh::keys::load_secret_key(&path, None).expect("private key loads");
        assert!(generate_ed25519(&path, "x").is_err(), "never overwrites");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quoting() {
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        let cmd = install_command("ssh-ed25519 AAAA me's key");
        assert!(cmd.contains(r"'ssh-ed25519 AAAA me'\''s key'"));
    }
}
