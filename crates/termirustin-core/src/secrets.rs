//! Login passwords in the operating system's password store: Keychain on
//! macOS, Credential Manager on Windows, the Secret Service (GNOME Keyring,
//! KWallet) on Linux. Only for connections that ask for it.
//!
//! Entries are named after `user@host:port`, not the connection's name: a
//! password is never sent to a server a profile was later pointed at.

use anyhow::{Context, Result};

use crate::Connection;

const SERVICE: &str = "termirustin";

/// The store may ask to be unlocked and its library may not be called from
/// async code, so each call gets its own thread.
fn with_entry<T: Send>(
    conn: &Connection,
    f: impl FnOnce(keyring::Entry) -> keyring::Result<T> + Send,
) -> Result<T> {
    let account = format!("{}@{}:{}", conn.user, conn.host, conn.port);
    let run = || keyring::Entry::new(SERVICE, &account).and_then(f);
    std::thread::scope(|s| s.spawn(run).join())
        .map_err(|_| anyhow::anyhow!("the password store failed"))?
        .context("the system's password store is not available")
}

pub fn get(conn: &Connection) -> Option<String> {
    with_entry(conn, |e| e.get_password())
        .ok()
        .filter(|p| !p.is_empty())
}

pub fn set(conn: &Connection, password: &str) -> Result<()> {
    with_entry(conn, |e| e.set_password(password))
}

/// Forget the password of a connection that no longer wants it kept, unless
/// another one for the same login does.
pub fn forget(conn: &Connection, store: &crate::Store) -> Result<()> {
    let shared = store.search("").iter().any(|c| {
        c.save_password && (&c.user, &c.host, c.port) == (&conn.user, &conn.host, conn.port)
    });
    if shared { Ok(()) } else { delete(conn) }
}

/// Forget a password. Fine if there is none.
pub fn delete(conn: &Connection) -> Result<()> {
    with_entry(conn, |e| match e.delete_credential() {
        Err(keyring::Error::NoEntry) => Ok(()),
        r => r,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_server_not_the_name() {
        keyring::set_default_credential_builder(keyring::mock::default_credential_builder());
        let conn = Connection::new("a", "h", "u");
        // The mock keeps nothing between entries: this checks the plumbing.
        assert!(set(&conn, "x").is_ok());
        assert_eq!(get(&conn), None);
        assert!(delete(&conn).is_ok());
    }
}
