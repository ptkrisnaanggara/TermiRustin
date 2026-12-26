//! Port forwarding, as `ssh -L`, `-R` and `-D` do it.
//!
//! A [`Tunnel`] runs in the background and survives a dropped connection: it
//! asks its [`Connector`] for a new one until it is dropped.

use std::fmt;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::SshSession;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A port here leads to an address the server can reach.
    Local,
    /// A port on the server leads to an address this computer can reach.
    Remote,
    /// A SOCKS5 proxy here; the server makes the connections.
    Dynamic,
}

/// One forwarding rule. Written as `L 127.0.0.1:8080:localhost:80`,
/// `R localhost:9000:localhost:3000` or `D 127.0.0.1:1080`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Forward {
    pub kind: Kind,
    /// Address and port to listen on.
    pub bind: String,
    pub port: u16,
    /// Where connections go; empty for [`Kind::Dynamic`].
    pub host: String,
    pub host_port: u16,
}

impl Forward {
    /// Parse the argument of `-L`, `-R` or `-D`: `[bind:]port:host:hostport`,
    /// or `[bind:]port`. Without an address only this computer (or, for `-R`,
    /// only the server itself) can connect.
    pub fn parse(kind: Kind, spec: &str) -> Result<Self> {
        let parts = split_spec(spec.trim())?;
        let port = |s: &str| -> Result<u16> {
            s.parse()
                .with_context(|| format!("'{s}' in '{spec}' is not a port number"))
        };
        let home = if kind == Kind::Remote {
            "localhost"
        } else {
            "127.0.0.1"
        };
        let (bind, rest) = match (kind, parts.len()) {
            (Kind::Dynamic, 1) | (Kind::Local | Kind::Remote, 3) => (home, &parts[..]),
            (Kind::Dynamic, 2) | (Kind::Local | Kind::Remote, 4) => {
                (parts[0].as_str(), &parts[1..])
            }
            (Kind::Dynamic, _) => bail!("'{spec}': expected [address:]port"),
            _ => bail!("'{spec}': expected [address:]port:host:hostport"),
        };
        let (host, host_port) = if kind == Kind::Dynamic {
            (String::new(), 0)
        } else {
            if rest[1].is_empty() {
                bail!("'{spec}': the host is missing");
            }
            (rest[1].clone(), port(&rest[2])?)
        };
        if host_port == 0 && kind != Kind::Dynamic {
            bail!("'{spec}': the port to connect to cannot be 0");
        }
        Ok(Self {
            kind,
            bind: if bind.is_empty() { "*" } else { bind }.to_string(),
            port: port(&rest[0])?,
            host,
            host_port,
        })
    }

    /// Whether other computers can use the listening port.
    pub fn is_public(&self) -> bool {
        !(self.bind == "localhost"
            || self
                .bind
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback()))
    }

    /// The listening address as the socket API wants it.
    fn listen_on(&self) -> &str {
        if self.bind == "*" {
            "0.0.0.0"
        } else {
            &self.bind
        }
    }
}

/// Split at colons, except inside `[…]` (IPv6).
fn split_spec(spec: &str) -> Result<Vec<String>> {
    let mut parts = vec![String::new()];
    let mut inside = false;
    for c in spec.chars() {
        match c {
            '[' if !inside => inside = true,
            ']' if inside => inside = false,
            ':' if !inside => parts.push(String::new()),
            c if c.is_whitespace() => bail!("'{spec}' has a space in it"),
            c => parts.last_mut().expect("never empty").push(c),
        }
    }
    if inside {
        bail!("unclosed '[' in '{spec}'");
    }
    Ok(parts)
}

impl fmt::Display for Forward {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let addr = |a: &str| {
            if a.contains(':') {
                format!("[{a}]")
            } else {
                a.to_string()
            }
        };
        let letter = match self.kind {
            Kind::Local => 'L',
            Kind::Remote => 'R',
            Kind::Dynamic => 'D',
        };
        write!(f, "{letter} {}:{}", addr(&self.bind), self.port)?;
        if self.kind != Kind::Dynamic {
            write!(f, ":{}:{}", addr(&self.host), self.host_port)?;
        }
        Ok(())
    }
}

impl FromStr for Forward {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        let (letter, spec) = s
            .trim()
            .split_once(' ')
            .context("expected 'L …', 'R …' or 'D …'")?;
        let kind = match letter {
            "L" | "l" => Kind::Local,
            "R" | "r" => Kind::Remote,
            "D" | "d" => Kind::Dynamic,
            _ => bail!("'{s}' should start with L, R or D"),
        };
        Self::parse(kind, spec)
    }
}

impl TryFrom<String> for Forward {
    type Error = anyhow::Error;

    fn try_from(s: String) -> Result<Self> {
        s.parse()
    }
}

impl From<Forward> for String {
    fn from(f: Forward) -> Self {
        f.to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Status {
    Connecting,
    /// Listening on this port (chosen by the system when the rule says 0).
    Active {
        port: u16,
    },
    /// Not working now; tried again soon.
    Waiting {
        error: String,
    },
    /// Given up: the login was refused. Needs a person.
    Failed {
        error: String,
    },
}

type Connecting = Pin<Box<dyn Future<Output = Result<Arc<SshSession>>> + Send>>;
/// Gives the connection a tunnel runs over, opening a new one when needed.
pub type Connector = Arc<dyn Fn() -> Connecting + Send + Sync>;

/// A connector for `conn` that starts with `first`, an open connection, and
/// later connects without asking anything. The profile is read again then: it
/// may have changed. Tunnels that share a connector share the connection.
pub fn connector(
    conn: crate::Connection,
    opts: crate::ssh::ConnectOptions,
    first: Option<Arc<SshSession>>,
) -> Connector {
    let last = Arc::new(tokio::sync::Mutex::new(first));
    Arc::new(move || {
        let (last, conn, opts) = (last.clone(), conn.clone(), opts.clone());
        Box::pin(async move {
            let mut last = last.lock().await;
            if let Some(s) = last.as_ref().filter(|s| !s.is_closed()) {
                return Ok(s.clone());
            }
            let store = crate::Store::load_default()?;
            let conn = store.get(&conn.name).unwrap_or(&conn);
            let asks = Arc::new(crate::ssh::Unattended::default());
            let session = Arc::new(SshSession::connect(conn, &store, &opts, asks).await?);
            *last = Some(session.clone());
            Ok(session)
        })
    })
}

/// A running rule. Dropping it closes the port and what goes through it.
pub struct Tunnel {
    pub forward: Forward,
    status: Arc<Mutex<Status>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Tunnel {
    /// Start a rule. A local port that is taken, or a remote one the server
    /// refuses, is reported here.
    pub async fn start(forward: Forward, connect: Connector) -> Result<Self> {
        let status = Arc::new(Mutex::new(Status::Connecting));
        let listener = if forward.kind == Kind::Remote {
            None
        } else {
            let l = TcpListener::bind((forward.listen_on(), forward.port))
                .await
                .with_context(|| format!("listening on {}:{}", forward.bind, forward.port))?;
            Some(l)
        };
        let session = connect().await?;
        let port = match &listener {
            Some(l) => l.local_addr()?.port(),
            None => session.listen_remote(&forward).await?,
        };
        *status.lock().unwrap() = Status::Active { port };
        let task = tokio::spawn(run(
            forward.clone(),
            listener,
            session,
            port,
            connect,
            status.clone(),
        ));
        Ok(Self {
            forward,
            status,
            task,
        })
    }

    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }
}

/// Cancels the server's side of a remote rule when the tunnel stops.
struct Remote(Arc<SshSession>, Forward, u16);

impl Drop for Remote {
    fn drop(&mut self) {
        let (session, forward, port) = (self.0.clone(), self.1.clone(), self.2);
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move { session.stop_remote(&forward, port).await });
        }
    }
}

async fn run(
    forward: Forward,
    listener: Option<TcpListener>,
    mut session: Arc<SshSession>,
    mut port: u16,
    connect: Connector,
    status: Arc<Mutex<Status>>,
) {
    let set = |s: Status| *status.lock().unwrap() = s;
    loop {
        let remote = listener
            .is_none()
            .then(|| Remote(session.clone(), forward.clone(), port));
        serve(&forward, listener.as_ref(), &session).await;
        drop(remote);
        let mut wait = 1;
        loop {
            set(Status::Connecting);
            let again = async {
                let s = connect().await?;
                let p = match &listener {
                    Some(_) => port,
                    None => s.listen_remote(&forward).await?,
                };
                anyhow::Ok((s, p))
            };
            match again.await {
                Ok(ok) => {
                    (session, port) = ok;
                    break;
                }
                Err(e) if crate::ssh::refused(&e) => {
                    return set(Status::Failed {
                        error: format!("{e:#}"),
                    });
                }
                Err(e) => set(Status::Waiting {
                    error: format!("{e:#}"),
                }),
            }
            tokio::time::sleep(Duration::from_secs(wait)).await;
            wait = (wait * 2).min(30);
        }
        set(Status::Active { port });
    }
}

/// Pass connections on until the SSH connection is gone.
async fn serve(forward: &Forward, listener: Option<&TcpListener>, session: &Arc<SshSession>) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    // Dropped with this function: stops what is going through the tunnel.
    let mut open = tokio::task::JoinSet::new();
    loop {
        let accept = async {
            match listener {
                Some(l) => l.accept().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = tick.tick() => {
                while open.try_join_next().is_some() {}
                if session.is_closed() {
                    return;
                }
            }
            conn = accept => match conn {
                Ok((stream, from)) => {
                    let (session, forward) = (session.clone(), forward.clone());
                    open.spawn(async move {
                        let _ = stream.set_nodelay(true);
                        let _ = carry(&session, &forward, stream, from).await;
                    });
                }
                // Out of file descriptors, most likely: do not spin.
                Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
            },
        }
    }
}

async fn carry(
    session: &SshSession,
    forward: &Forward,
    mut stream: TcpStream,
    from: std::net::SocketAddr,
) -> Result<()> {
    let socks = forward.kind == Kind::Dynamic;
    let (host, port) = if socks {
        tokio::time::timeout(Duration::from_secs(15), socks_request(&mut stream)).await??
    } else {
        (forward.host.clone(), forward.host_port)
    };
    let mut channel = match session.open_tcp(&host, port, from).await {
        Ok(c) => c,
        Err(e) => {
            if socks {
                // "Connection refused", the closest there is.
                stream.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
            }
            return Err(e);
        }
    };
    if socks {
        stream.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    }
    tokio::io::copy_bidirectional(&mut stream, &mut channel).await?;
    Ok(())
}

/// Read a SOCKS5 greeting and CONNECT request (RFC 1928, no login).
async fn socks_request<S: AsyncRead + AsyncWrite + Unpin>(s: &mut S) -> Result<(String, u16)> {
    let mut head = [0u8; 2];
    s.read_exact(&mut head).await?;
    if head[0] != 5 {
        bail!("not SOCKS5");
    }
    let mut methods = vec![0u8; head[1] as usize];
    s.read_exact(&mut methods).await?;
    if !methods.contains(&0) {
        s.write_all(&[5, 0xff]).await?;
        bail!("the client insists on a login");
    }
    s.write_all(&[5, 0]).await?;
    let mut req = [0u8; 4];
    s.read_exact(&mut req).await?;
    let host = match req[3] {
        1 => {
            let mut ip = [0u8; 4];
            s.read_exact(&mut ip).await?;
            std::net::Ipv4Addr::from(ip).to_string()
        }
        4 => {
            let mut ip = [0u8; 16];
            s.read_exact(&mut ip).await?;
            std::net::Ipv6Addr::from(ip).to_string()
        }
        3 => {
            let mut name = vec![0u8; s.read_u8().await? as usize];
            s.read_exact(&mut name).await?;
            String::from_utf8(name)?
        }
        _ => bail!("unknown address type"),
    };
    let port = s.read_u16().await?;
    if req[1] != 1 {
        s.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        bail!("only CONNECT is supported");
    }
    Ok((host, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules() {
        let l = Forward::parse(Kind::Local, "8080:db:5432").unwrap();
        assert_eq!(l.to_string(), "L 127.0.0.1:8080:db:5432");
        assert!(!l.is_public());
        let l = Forward::parse(Kind::Local, "[::1]:80:[2001:db8::1]:443").unwrap();
        assert_eq!((l.bind.as_str(), l.host.as_str()), ("::1", "2001:db8::1"));
        assert_eq!(l.to_string().parse::<Forward>().unwrap(), l);
        let r = Forward::parse(Kind::Remote, "0.0.0.0:9000:localhost:3000").unwrap();
        assert!(r.is_public());
        let d = Forward::parse(Kind::Dynamic, "1080").unwrap();
        assert_eq!(d.to_string(), "D 127.0.0.1:1080");
        assert!(Forward::parse(Kind::Dynamic, ":1080").unwrap().is_public());
        for bad in [
            "80",
            "80:x",
            "a:b:c",
            "80::1",
            "80:h:0",
            "1:2:3:4:5",
            "[::1:80:h:1",
        ] {
            assert!(Forward::parse(Kind::Local, bad).is_err(), "{bad}");
        }
        assert!("X 80".parse::<Forward>().is_err());
    }

    #[tokio::test]
    async fn socks() {
        let (mut client, mut server) = tokio::io::duplex(256);
        let task = tokio::spawn(async move { socks_request(&mut server).await });
        client.write_all(&[5, 1, 0]).await.unwrap();
        let mut reply = [0u8; 2];
        client.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, [5, 0]);
        client
            .write_all(b"\x05\x01\x00\x03\x07db.test\x15\x38")
            .await
            .unwrap();
        assert_eq!(task.await.unwrap().unwrap(), ("db.test".into(), 5432));
    }
}
