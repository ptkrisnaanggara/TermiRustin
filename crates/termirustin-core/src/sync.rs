//! Encrypted sync between devices through any shared folder (Dropbox,
//! iCloud Drive, Syncthing, a USB stick, ...).
//!
//! `export` writes one file sealed with a passphrase (Argon2id +
//! XChaCha20-Poly1305) holding connections, snippets and, optionally, the
//! private keys the connections use. `import` merges it into this device.
//! Nothing readable ever touches the shared folder, and the folder's provider
//! never sees the passphrase.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::crypto;
use crate::profile::{Connection, Store};
use crate::snippets::{Snippet, Snippets};

pub const FILE_NAME: &str = "termirustin.sync";
const AAD: &[u8] = b"termirustin sync v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyFile {
    /// File name inside `~/.ssh` on the receiving device.
    pub file_name: String,
    pub private: String,
    #[serde(default)]
    pub public: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bundle {
    pub version: u32,
    pub created: chrono::DateTime<chrono::Utc>,
    pub device: String,
    pub connections: Vec<Connection>,
    pub snippets: Vec<Snippet>,
    #[serde(default)]
    pub keys: Vec<KeyFile>,
}

/// A directory means `<dir>/termirustin.sync`. A path that does not exist
/// yet and has no extension is taken as a directory too.
pub fn resolve_path(path: &Path) -> PathBuf {
    if path.is_dir() || (!path.exists() && path.extension().is_none()) {
        path.join(FILE_NAME)
    } else {
        path.to_path_buf()
    }
}

pub fn device_name() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "unknown".into())
}

/// Build a bundle. With `include_keys`, the private key of every connection
/// that names one is included, and its path is rewritten to a file name the
/// receiving device places in its own `~/.ssh`.
pub fn build(store: &Store, snippets: &Snippets, include_keys: bool) -> Result<Bundle> {
    let mut keys: Vec<KeyFile> = Vec::new();
    // Where each bundled key came from, and its name in the bundle.
    let mut names: Vec<(PathBuf, String)> = Vec::new();
    let mut connections = Vec::new();
    for conn in &store.connections {
        let mut conn = conn.clone();
        if let Some(path) = conn.identity_file.take() {
            let mut file_name = path
                .file_name()
                .context("identity file has no file name")?
                .to_string_lossy()
                .into_owned();
            if let Some((_, name)) = names.iter().find(|(p, _)| *p == path) {
                file_name = name.clone();
            } else if include_keys {
                let private = std::fs::read_to_string(&path)
                    .with_context(|| format!("reading key {}", path.display()))?;
                let public = std::fs::read_to_string(crate::keys::public_path(&path)).ok();
                // Another key with the same file name, from another folder.
                let base = file_name.clone();
                let mut n = 2;
                while keys
                    .iter()
                    .any(|k| k.file_name == file_name && k.private != private)
                {
                    file_name = format!("{base}-{n}");
                    n += 1;
                }
                names.push((path.clone(), file_name.clone()));
                if keys.iter().any(|k| k.file_name == file_name) {
                    conn.identity_file = Some(PathBuf::from(file_name));
                    connections.push(conn);
                    continue;
                }
                keys.push(KeyFile {
                    file_name: file_name.clone(),
                    private,
                    public,
                });
            }
            conn.identity_file = Some(PathBuf::from(file_name));
        }
        connections.push(conn);
    }
    Ok(Bundle {
        version: 1,
        created: chrono::Utc::now(),
        device: device_name(),
        connections,
        snippets: snippets.items.clone(),
        keys,
    })
}

pub fn seal(bundle: &Bundle, passphrase: &str) -> Result<Vec<u8>> {
    let json = Zeroizing::new(serde_json::to_vec(bundle)?);
    crypto::seal_with_passphrase(passphrase, &json, AAD)
}

pub fn open(data: &[u8], passphrase: &str) -> Result<Bundle> {
    let json = Zeroizing::new(crypto::open_with_passphrase(passphrase, data, AAD)?);
    let bundle: Bundle = serde_json::from_slice(&json).context("sync file is malformed")?;
    if bundle.version != 1 {
        bail!(
            "sync file version {} is newer than this TermiRustin understands",
            bundle.version
        );
    }
    Ok(bundle)
}

/// Write atomically, so a sync client never uploads a half-written file.
pub fn write(path: &Path, sealed: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("sync.tmp");
    std::fs::write(&tmp, sealed).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[derive(Debug, Default, PartialEq)]
pub struct Report {
    pub added: Vec<String>,
    pub updated: Vec<String>,
    pub unchanged: usize,
    pub snippets: usize,
    pub keys_written: Vec<PathBuf>,
    /// Local keys that differ from the synced one: the synced key was
    /// written under another name instead of replacing it.
    pub keys_renamed: Vec<(String, PathBuf)>,
}

/// Merge a bundle into this device. Connections and snippets with the same
/// name are replaced; local ones not in the bundle are kept. Existing key
/// files are never overwritten. Agent access is decided per device: an import
/// never turns it on.
pub fn merge(
    bundle: Bundle,
    store: &mut Store,
    snippets: &mut Snippets,
    ssh_dir: &Path,
) -> Result<Report> {
    let mut report = Report::default();
    let mut key_paths: Vec<(String, PathBuf)> = Vec::new();
    for key in &bundle.keys {
        if key.file_name.contains(['/', '\\']) || key.file_name.starts_with('.') {
            bail!("sync file has an unsafe key name '{}'", key.file_name);
        }
        let mut target = ssh_dir.join(&key.file_name);
        match std::fs::read_to_string(&target) {
            Ok(existing) if existing == key.private => {}
            Ok(_) => {
                target = (1..)
                    .map(|n| ssh_dir.join(format!("{}-synced{}", key.file_name, n)))
                    .find(|p| {
                        !p.exists()
                            || std::fs::read_to_string(p).ok().as_ref() == Some(&key.private)
                    })
                    .expect("an unused name exists");
                if !target.exists() {
                    write_key(&target, key)?;
                }
                report
                    .keys_renamed
                    .push((key.file_name.clone(), target.clone()));
            }
            Err(_) => {
                write_key(&target, key)?;
                report.keys_written.push(target.clone());
            }
        }
        key_paths.push((key.file_name.clone(), target));
    }

    for mut conn in bundle.connections {
        let local = store.get(&conn.name);
        conn.agent_allowed = local.is_some_and(|c| c.agent_allowed);
        if let Some(c) = local {
            conn.agent_access = c.agent_access;
        }
        if let Some(name) = conn.identity_file.take() {
            let name = name.to_string_lossy().into_owned();
            conn.identity_file = Some(
                key_paths
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map(|(_, p)| p.clone())
                    // No key in the bundle: keep pointing at this device's
                    // own copy, wherever it is.
                    .or_else(|| {
                        local
                            .and_then(|c| c.identity_file.clone())
                            .filter(|p| p.file_name().is_some_and(|f| f == name.as_str()))
                    })
                    .unwrap_or_else(|| ssh_dir.join(&name)),
            );
        }
        match store.get(&conn.name) {
            Some(existing) if *existing == conn => report.unchanged += 1,
            Some(_) => {
                report.updated.push(conn.name.clone());
                store.upsert(conn);
            }
            None => {
                report.added.push(conn.name.clone());
                store.upsert(conn);
            }
        }
    }

    for snippet in bundle.snippets {
        snippets.items.retain(|s| s.name != snippet.name);
        snippets.items.push(snippet);
        report.snippets += 1;
    }
    Ok(report)
}

fn write_key(target: &Path, key: &KeyFile) -> Result<()> {
    crate::paths::create_private(target, key.private.as_bytes())?;
    if let Some(public) = &key.public {
        let pub_path = crate::keys::public_path(target);
        if !pub_path.exists() {
            std::fs::write(pub_path, public)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_merge() {
        let root = std::env::temp_dir().join(format!("trs-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let a_ssh = root.join("a/.ssh");
        let b_ssh = root.join("b/.ssh");
        std::fs::create_dir_all(&a_ssh).unwrap();
        std::fs::create_dir_all(&b_ssh).unwrap();
        std::fs::write(a_ssh.join("id_web"), "PRIVATE-A").unwrap();
        std::fs::write(a_ssh.join("id_web.pub"), "ssh-ed25519 AAA web").unwrap();
        std::fs::write(a_ssh.join("id_db"), "PRIVATE-DB").unwrap();
        // Device B already has a different key under the same name.
        std::fs::write(b_ssh.join("id_db"), "OTHER-KEY").unwrap();

        let mut store_a = Store::default();
        let mut web = Connection::new("web", "web.example.com", "deploy");
        web.identity_file = Some(a_ssh.join("id_web"));
        let mut db = Connection::new("db", "db.example.com", "root");
        db.identity_file = Some(a_ssh.join("id_db"));
        store_a.upsert(web);
        store_a.upsert(db);
        let mut snips_a = Snippets::default();
        snips_a.items.push(Snippet {
            name: "disk".into(),
            command: "df -h".into(),
            description: None,
            tags: vec![],
        });

        let sealed = seal(&build(&store_a, &snips_a, true).unwrap(), "pw").unwrap();
        assert!(!String::from_utf8_lossy(&sealed).contains("PRIVATE"));
        assert!(open(&sealed, "wrong").is_err());
        let bundle = open(&sealed, "pw").unwrap();

        let mut store_b = Store::default();
        store_b.upsert(Connection::new("local-only", "10.0.0.1", "me"));
        let mut snips_b = Snippets::default();
        let report = merge(bundle.clone(), &mut store_b, &mut snips_b, &b_ssh).unwrap();
        assert_eq!(report.added, vec!["web", "db"]);
        assert_eq!(report.snippets, 1);
        assert_eq!(store_b.connections.len(), 3);
        assert_eq!(
            std::fs::read_to_string(b_ssh.join("id_web")).unwrap(),
            "PRIVATE-A"
        );
        assert!(b_ssh.join("id_web.pub").exists());
        assert_eq!(
            std::fs::read_to_string(b_ssh.join("id_db")).unwrap(),
            "OTHER-KEY"
        );
        let renamed = b_ssh.join("id_db-synced1");
        assert_eq!(report.keys_renamed, vec![("id_db".into(), renamed.clone())]);
        assert_eq!(store_b.get("db").unwrap().identity_file, Some(renamed));
        assert_eq!(
            store_b.get("web").unwrap().identity_file,
            Some(b_ssh.join("id_web"))
        );

        // Importing again changes nothing and reuses the renamed key.
        let again = merge(bundle, &mut store_b, &mut snips_b, &b_ssh).unwrap();
        assert_eq!(
            (again.added.len(), again.updated.len(), again.unchanged),
            (0, 0, 2)
        );
        assert!(!b_ssh.join("id_db-synced2").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn same_key_name_in_two_folders_and_agent_access() {
        let root = std::env::temp_dir().join(format!("trs-sync2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut store = Store::default();
        for (dir, key) in [("a", "KEY-A"), ("b", "KEY-B"), ("c", "KEY-A")] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join("id"), key).unwrap();
            let mut c = Connection::new(dir, "h", "u");
            c.identity_file = Some(root.join(dir).join("id"));
            c.agent_allowed = true;
            store.upsert(c);
        }
        let bundle = build(&store, &Snippets::default(), true).unwrap();
        assert_eq!(bundle.keys.len(), 2);
        let mut other = Store::default();
        other.upsert(Connection::new("a", "h", "u"));
        let ssh = root.join("ssh");
        std::fs::create_dir_all(&ssh).unwrap();
        merge(bundle, &mut other, &mut Snippets::default(), &ssh).unwrap();
        for (name, key) in [("a", "KEY-A"), ("b", "KEY-B"), ("c", "KEY-A")] {
            let c = other.get(name).unwrap();
            assert!(!c.agent_allowed, "import must not grant agent access");
            let path = c.identity_file.as_ref().unwrap();
            assert_eq!(std::fs::read_to_string(path).unwrap(), key);
        }

        // Without keys, a local key outside ~/.ssh stays in use, and so does
        // the access granted on this device.
        let bundle = build(&store, &Snippets::default(), false).unwrap();
        merge(bundle, &mut store, &mut Snippets::default(), &ssh).unwrap();
        let b = store.get("b").unwrap();
        assert_eq!(b.identity_file, Some(root.join("b/id")));
        assert!(b.agent_allowed);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn without_keys() {
        let mut store = Store::default();
        let mut c = Connection::new("x", "h", "u");
        c.identity_file = Some(PathBuf::from("/nonexistent/id_x"));
        store.upsert(c);
        let b = build(&store, &Snippets::default(), false).unwrap();
        assert!(b.keys.is_empty());
        assert_eq!(b.connections[0].identity_file, Some(PathBuf::from("id_x")));
    }
}
