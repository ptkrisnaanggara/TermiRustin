//! Encryption at rest.
//!
//! * Passphrase sealing (sync bundles, the recording vault's secret key):
//!   Argon2id derives a key from the passphrase and a random salt, and
//!   XChaCha20-Poly1305 encrypts the data.
//! * Public-key sealing (session recordings): the recording vault keeps an
//!   X25519 public key in the clear, so recording needs no passphrase. Each
//!   recording uses a fresh ephemeral key; only the vault's secret key, which
//!   is itself sealed with the passphrase, can read it back.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use chacha20poly1305::XChaCha20Poly1305;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use serde::{Deserialize, Serialize};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

pub const NONCE_LEN: usize = 24;
pub const TAG_LEN: usize = 16;
const PASS_MAGIC: &[u8; 6] = b"TRZP1\n";
const SALT_LEN: usize = 16;

pub type Key = Zeroizing<[u8; 32]>;

pub fn random<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    getrandom::fill(&mut out).expect("operating system random number generator failed");
    out
}

/// Argon2id with the crate's default (OWASP-recommended) cost.
pub fn derive_key(passphrase: &str, salt: &[u8]) -> Result<Key> {
    let mut key = Zeroizing::new([0u8; 32]);
    argon2::Argon2::default()
        .hash_password_into(passphrase.as_bytes(), salt, key.as_mut())
        .map_err(|e| anyhow!("key derivation failed: {e}"))?;
    Ok(key)
}

/// Encrypt with a random nonce. Output: nonce || ciphertext+tag.
pub fn seal(key: &[u8; 32], plaintext: &[u8], aad: &[u8]) -> Vec<u8> {
    let cipher = XChaCha20Poly1305::new(&(*key).into());
    let nonce: [u8; NONCE_LEN] = random();
    let ct = cipher
        .encrypt(
            &nonce.into(),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .expect("encryption cannot fail for in-memory buffers");
    let mut out = Vec::with_capacity(NONCE_LEN + ct.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    out
}

pub fn open(key: &[u8; 32], sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
    if sealed.len() < NONCE_LEN + TAG_LEN {
        bail!("encrypted data is truncated");
    }
    let (nonce, ct) = sealed.split_at(NONCE_LEN);
    let nonce: [u8; NONCE_LEN] = nonce.try_into().expect("length checked");
    XChaCha20Poly1305::new(&(*key).into())
        .decrypt(&nonce.into(), Payload { msg: ct, aad })
        .map_err(|_| anyhow!("decryption failed: wrong passphrase or damaged data"))
}

/// Seal with a passphrase. `aad` is authenticated but not encrypted.
/// Output: magic || salt || nonce || ciphertext.
pub fn seal_with_passphrase(passphrase: &str, plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
    let salt: [u8; SALT_LEN] = random();
    let key = derive_key(passphrase, &salt)?;
    let mut out = Vec::new();
    out.extend_from_slice(PASS_MAGIC);
    out.extend_from_slice(&salt);
    out.extend_from_slice(&seal(&key, plaintext, aad));
    Ok(out)
}

pub fn open_with_passphrase(passphrase: &str, data: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
    let rest = data
        .strip_prefix(PASS_MAGIC.as_slice())
        .context("not a TermiRustin encrypted file")?;
    if rest.len() < SALT_LEN {
        bail!("encrypted data is truncated");
    }
    let (salt, sealed) = rest.split_at(SALT_LEN);
    let key = derive_key(passphrase, salt)?;
    open(&key, sealed, aad)
}

/// Key for data sealed to `recipient`: X25519 with a fresh ephemeral key,
/// then HKDF-SHA256 bound to both public keys.
pub fn ephemeral_key(recipient: &PublicKey) -> (PublicKey, Key) {
    let eph = StaticSecret::from(random::<32>());
    let eph_pub = PublicKey::from(&eph);
    let shared = eph.diffie_hellman(recipient);
    (eph_pub, kdf(shared.as_bytes(), &eph_pub, recipient))
}

/// The recipient's side of [`ephemeral_key`].
pub fn recipient_key(secret: &StaticSecret, eph_pub: &PublicKey) -> Key {
    let shared = secret.diffie_hellman(eph_pub);
    kdf(shared.as_bytes(), eph_pub, &PublicKey::from(secret))
}

fn kdf(shared: &[u8; 32], eph: &PublicKey, recipient: &PublicKey) -> Key {
    let mut info = Vec::with_capacity(64 + 24);
    info.extend_from_slice(b"termirustin recording v1");
    info.extend_from_slice(eph.as_bytes());
    info.extend_from_slice(recipient.as_bytes());
    let mut key = Zeroizing::new([0u8; 32]);
    hkdf::Hkdf::<sha2::Sha256>::new(None, shared)
        .expand(&info, key.as_mut())
        .expect("32 bytes is a valid HKDF-SHA256 output length");
    key
}

pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn from_hex(s: &str) -> Result<Vec<u8>> {
    let s = s.trim().as_bytes();
    if !s.len().is_multiple_of(2) {
        bail!("invalid hex");
    }
    s.chunks(2)
        .map(|pair| {
            std::str::from_utf8(pair)
                .ok()
                .and_then(|p| u8::from_str_radix(p, 16).ok())
                .ok_or_else(|| anyhow!("invalid hex"))
        })
        .collect()
}

/// The recording vault: a public key for writing recordings and the
/// matching secret key, sealed with the user's passphrase.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Vault {
    pub public: String,
    pub secret: String,
    pub created: chrono::DateTime<chrono::Utc>,
}

impl Vault {
    pub fn default_path() -> Result<PathBuf> {
        Ok(crate::paths::recordings_dir()?.join("vault.toml"))
    }

    pub fn create(passphrase: &str) -> Result<Self> {
        let secret = StaticSecret::from(random::<32>());
        let public = PublicKey::from(&secret);
        let sealed = seal_with_passphrase(passphrase, secret.as_bytes(), b"recording vault")?;
        Ok(Self {
            public: to_hex(public.as_bytes()),
            secret: to_hex(&sealed),
            created: chrono::Utc::now(),
        })
    }

    pub fn load(path: &Path) -> Result<Option<Self>> {
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(Some(
                toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?,
            )),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if path.exists() {
            bail!(
                "{} already exists; refusing to replace it (recordings sealed to it would become unreadable)",
                path.display()
            );
        }
        crate::paths::create_private(path, toml::to_string_pretty(self)?.as_bytes())
    }

    pub fn public_key(&self) -> Result<PublicKey> {
        let bytes: [u8; 32] = from_hex(&self.public)?
            .try_into()
            .map_err(|_| anyhow!("vault public key has the wrong length"))?;
        Ok(PublicKey::from(bytes))
    }

    pub fn unlock(&self, passphrase: &str) -> Result<StaticSecret> {
        let plain = Zeroizing::new(open_with_passphrase(
            passphrase,
            &from_hex(&self.secret)?,
            b"recording vault",
        )?);
        let bytes: [u8; 32] = plain
            .as_slice()
            .try_into()
            .map_err(|_| anyhow!("vault secret key has the wrong length"))?;
        let secret = StaticSecret::from(bytes);
        if PublicKey::from(&secret) != self.public_key()? {
            bail!("vault keys do not match");
        }
        Ok(secret)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passphrase_roundtrip() {
        let sealed = seal_with_passphrase("pw", b"hello", b"meta").unwrap();
        assert_eq!(
            open_with_passphrase("pw", &sealed, b"meta").unwrap(),
            b"hello"
        );
        assert!(open_with_passphrase("nope", &sealed, b"meta").is_err());
        assert!(open_with_passphrase("pw", &sealed, b"other").is_err());
        let mut bad = sealed.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(open_with_passphrase("pw", &bad, b"meta").is_err());
    }

    #[test]
    fn vault_and_ephemeral() {
        let vault = Vault::create("pw").unwrap();
        let (eph, k1) = ephemeral_key(&vault.public_key().unwrap());
        let secret = vault.unlock("pw").unwrap();
        assert_eq!(*recipient_key(&secret, &eph), *k1);
        assert!(vault.unlock("wrong").is_err());
    }

    #[test]
    fn hex() {
        assert_eq!(
            from_hex(&to_hex(&[0, 1, 0xab, 0xff])).unwrap(),
            vec![0, 1, 0xab, 0xff]
        );
        assert!(from_hex("abc").is_err());
        assert!(from_hex("é1").is_err());
    }
}
