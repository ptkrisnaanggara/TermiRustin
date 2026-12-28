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
    crate::paths::create_private(path, private.as_bytes())?;
    std::fs::write(public_path(path), format!("{public}\n"))?;
    Ok(public)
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

/// `script`, which is for a POSIX shell, as a command for any login shell:
/// fish does not understand `VAR=x`, `if …; then` or `{ …; }`. Within its
/// single quotes a backslash also means something, so those stay outside.
pub fn posix(script: &str) -> String {
    let mut out = String::from("sh -c '");
    for c in script.chars() {
        match c {
            '\'' => out.push_str(r"'\''"),
            '\\' => out.push_str(r"'\\'"),
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// The remote command that appends `pubkey` to `~/.ssh/authorized_keys`
/// unless it is already there, with the permissions sshd requires. A file
/// that does not end with a newline gets one first, so the new key is never
/// glued to the last one.
pub fn install_command(pubkey: &str) -> String {
    let q = shell_quote(pubkey.trim());
    format!(
        "umask 077 && mkdir -p ~/.ssh && touch ~/.ssh/authorized_keys && \
         chmod 700 ~/.ssh && chmod 600 ~/.ssh/authorized_keys && \
         (grep -qxF {q} ~/.ssh/authorized_keys || {{ \
         {{ [ -z \"$(tail -c 1 ~/.ssh/authorized_keys)\" ] || echo >> ~/.ssh/authorized_keys; }} && \
         printf '%s\\n' {q} >> ~/.ssh/authorized_keys; }})"
    )
}

/// Install a public key for the logged-in user.
pub async fn install(session: &SshSession, pubkey: &str) -> Result<()> {
    let out = session.exec(&posix(&install_command(pubkey))).await?;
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

    #[cfg(unix)]
    #[test]
    fn install_keeps_existing_keys_intact() {
        let home = std::env::temp_dir().join(format!("trs-install-{}", std::process::id()));
        let file = home.join(".ssh/authorized_keys");
        let run = |key: &str| {
            let ok = std::process::Command::new("sh")
                .args(["-c", &install_command(key)])
                .env("HOME", &home)
                .status()
                .unwrap();
            assert!(ok.success());
            std::fs::read_to_string(&file).unwrap()
        };
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        assert_eq!(run("ssh-ed25519 A a"), "ssh-ed25519 A a\n");
        std::fs::write(&file, "ssh-ed25519 OLD old").unwrap();
        let both = "ssh-ed25519 OLD old\nssh-ed25519 A a\n";
        assert_eq!(run("ssh-ed25519 A a"), both);
        assert_eq!(run("ssh-ed25519 A a"), both, "not added twice");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn posix_scripts_name_their_shell() {
        assert_eq!(posix("A=1; echo"), "sh -c 'A=1; echo'");
        assert_eq!(posix(r"a'\b"), r"sh -c 'a'\'''\\'b'");
    }

    #[cfg(unix)]
    #[test]
    fn installs_with_any_login_shell() {
        let key = r"ssh-ed25519 A me's \n key\";
        for shell in ["sh", "bash", "zsh", "fish"] {
            let home =
                std::env::temp_dir().join(format!("trs-install-{shell}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            std::fs::create_dir_all(&home).unwrap();
            let done = std::process::Command::new(shell)
                .args(["-c", &posix(&install_command(key))])
                .env("HOME", &home)
                .status();
            // Not every shell is installed everywhere.
            if let Ok(status) = done {
                assert!(status.success(), "{shell}");
                let file = std::fs::read_to_string(home.join(".ssh/authorized_keys")).unwrap();
                assert_eq!(file, format!("{key}\n"), "{shell}");
            }
            let _ = std::fs::remove_dir_all(&home);
        }
    }

    #[test]
    fn quoting() {
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        let cmd = install_command("ssh-ed25519 AAAA me's key");
        assert!(cmd.contains(r"'ssh-ed25519 AAAA me'\''s key'"));
    }
}

/// A public key found on this computer.
#[derive(Debug, Clone, serde::Serialize)]
pub struct KeyInfo {
    /// The private key's path (the `.pub` file without its extension).
    pub path: PathBuf,
    pub name: String,
    /// "ED25519", "RSA 4096", "ECDSA P-256", …
    pub algorithm: String,
    /// SHA-256 fingerprint as printed by `ssh-keygen -lf`.
    pub fingerprint: String,
    pub comment: String,
    /// Whether the private key file is next to the public key.
    pub has_private: bool,
}

/// Describe one OpenSSH public key line.
pub fn describe_public(line: &str) -> Result<(String, String, String)> {
    use russh::keys::ssh_key::{Algorithm, HashAlg, PublicKey, public::KeyData};
    let key = PublicKey::from_openssh(line.trim()).context("not an OpenSSH public key")?;
    let algorithm = match key.key_data() {
        KeyData::Rsa(rsa) => format!("RSA {}", rsa.key_size()),
        KeyData::Ecdsa(e) => format!("ECDSA {}", e.curve()),
        _ => match key.algorithm() {
            Algorithm::Ed25519 => "ED25519".to_string(),
            other => other.as_str().to_uppercase(),
        },
    };
    Ok((
        algorithm,
        key.fingerprint(HashAlg::Sha256).to_string(),
        key.comment().to_string(),
    ))
}

/// Every readable `*.pub` key in `dir`, sorted by name.
pub fn list(dir: &Path) -> Vec<KeyInfo> {
    let mut out = Vec::new();
    let Ok(read) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in read.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("pub") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok((algorithm, fingerprint, comment)) = describe_public(&text) else {
            continue;
        };
        let private = path.with_extension("");
        out.push(KeyInfo {
            name: private
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            has_private: private.exists(),
            path: private,
            algorithm,
            fingerprint,
            comment,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

#[cfg(test)]
mod list_tests {
    use super::*;

    #[test]
    fn lists_generated_keys() {
        let dir = std::env::temp_dir().join(format!("trs-keylist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        generate_ed25519(&dir.join("id_test"), "me@test").unwrap();
        std::fs::write(dir.join("junk.pub"), "not a key").unwrap();
        let keys = list(&dir);
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].name, "id_test");
        assert_eq!(keys[0].algorithm, "ED25519");
        assert_eq!(keys[0].comment, "me@test");
        assert!(keys[0].fingerprint.starts_with("SHA256:"));
        assert!(keys[0].has_private);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
