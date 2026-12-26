//! SSH connections built on `russh`.
//!
//! * Host keys are checked against `~/.ssh/known_hosts`. An unknown key is
//!   accepted only if the [`Prompter`] confirms it (or the policy says so),
//!   and a changed key is always refused.
//! * Authentication tries, in order: the profile's key (from the ssh-agent or
//!   its file), the other keys in the agent (or, without a profile key, the
//!   agent and then the default keys in `~/.ssh`), then a password.
//! * Jump hosts (`ProxyJump`) are tunnelled through `direct-tcpip` channels.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use russh::client::AuthResult;
use russh::client::KeyboardInteractiveAuthResponse;
use russh::client::{self, Handle};
use russh::keys::{HashAlg, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use russh::{ChannelMsg, Disconnect, MethodKind};

use crate::paths;
use crate::profile::{Connection, Store};

/// Questions the SSH layer may need to ask the person at the keyboard.
pub trait Prompter: Send + Sync {
    /// Ask for a secret (password or key passphrase). `None` cancels.
    fn secret(&self, prompt: &str) -> Option<String>;
    /// Ask whether to trust a host key seen for the first time.
    fn confirm_host_key(&self, host: &str, port: u16, algorithm: &str, fingerprint: &str) -> bool;
    /// Ask for a visible answer (keyboard-interactive prompts with echo).
    fn text(&self, prompt: &str) -> Option<String> {
        self.secret(prompt)
    }
    /// Show a message from the server (e.g. 2FA instructions).
    fn message(&self, _text: &str) {}
    /// Whether a password kept in the system's password store may be used.
    fn saved_passwords(&self) -> bool {
        true
    }
}

/// The server, or the check of its host key, turned us away. Trying again
/// without a person's help would only repeat that, and may get this computer
/// blocked.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Refused(String);

/// Whether an error from [`SshSession::connect`] is one a retry cannot fix.
pub fn refused(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Refused>().is_some()
}

/// For connecting without a person: answers nothing, and remembers whether
/// it was asked. Saved passwords are used.
#[derive(Default)]
pub struct Unattended(AtomicBool);

impl Unattended {
    pub fn was_asked(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

impl Prompter for Unattended {
    fn secret(&self, _: &str) -> Option<String> {
        self.0.store(true, Ordering::SeqCst);
        None
    }
    fn confirm_host_key(&self, _: &str, _: u16, _: &str, _: &str) -> bool {
        self.0.store(true, Ordering::SeqCst);
        false
    }
}

/// A prompter for non-interactive use (the Agent Bridge, scripts): it never
/// supplies a password and never trusts an unknown host.
pub struct NoPrompt;

impl Prompter for NoPrompt {
    fn secret(&self, _prompt: &str) -> Option<String> {
        None
    }
    fn confirm_host_key(&self, _: &str, _: u16, _: &str, _: &str) -> bool {
        false
    }
    fn saved_passwords(&self) -> bool {
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKeyPolicy {
    /// Ask the prompter about unknown keys (default).
    Ask,
    /// Trust and record unknown keys without asking (like
    /// `StrictHostKeyChecking=accept-new`). Changed keys are still refused.
    AcceptNew,
    /// Refuse any key not already in known_hosts.
    Strict,
}

#[derive(Clone)]
pub struct ConnectOptions {
    pub known_hosts: PathBuf,
    pub host_key_policy: HostKeyPolicy,
    pub use_agent: bool,
    pub connect_timeout: Duration,
    pub keepalive: Duration,
}

impl Default for ConnectOptions {
    fn default() -> Self {
        Self {
            known_hosts: paths::ssh_dir()
                .map(|d| d.join("known_hosts"))
                .unwrap_or_else(|| PathBuf::from("known_hosts")),
            host_key_policy: HostKeyPolicy::Ask,
            use_agent: true,
            connect_timeout: Duration::from_secs(15),
            keepalive: Duration::from_secs(30),
        }
    }
}

/// Output of a remote command.
#[derive(Debug, Clone, Default)]
pub struct ExecOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_status: Option<u32>,
}

impl ExecOutput {
    pub fn stdout_str(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
    pub fn stderr_str(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
    pub fn success(&self) -> bool {
        self.exit_status == Some(0)
    }
}

/// Passes questions on and remembers when one was asked, so the time a
/// person takes to answer does not count as connection time.
struct TimedPrompter {
    inner: Arc<dyn Prompter>,
    asking: AtomicBool,
    asked: AtomicBool,
}

impl TimedPrompter {
    fn new(inner: Arc<dyn Prompter>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            asking: AtomicBool::new(false),
            asked: AtomicBool::new(false),
        })
    }

    /// Run `fut` for at most `limit`, starting over after each question.
    /// None when the time is up.
    async fn limit<T>(&self, limit: Duration, fut: impl Future<Output = T>) -> Option<T> {
        let mut fut = std::pin::pin!(fut);
        loop {
            if let Ok(done) = tokio::time::timeout(limit, &mut fut).await {
                return Some(done);
            }
            if !self.asked.swap(false, Ordering::SeqCst) && !self.asking.load(Ordering::SeqCst) {
                return None;
            }
        }
    }
}

impl Prompter for TimedPrompter {
    fn secret(&self, prompt: &str) -> Option<String> {
        self.inner.secret(prompt)
    }
    fn confirm_host_key(&self, host: &str, port: u16, algorithm: &str, fingerprint: &str) -> bool {
        self.asking.store(true, Ordering::SeqCst);
        let ok = self
            .inner
            .confirm_host_key(host, port, algorithm, fingerprint);
        self.asked.store(true, Ordering::SeqCst);
        self.asking.store(false, Ordering::SeqCst);
        ok
    }
}

struct Handler {
    host: String,
    port: u16,
    known_hosts: PathBuf,
    policy: HostKeyPolicy,
    prompter: Arc<dyn Prompter>,
    /// Why the host key was refused, reported after the handshake fails.
    rejection: Arc<Mutex<Option<String>>>,
    remotes: Remotes,
}

/// A port the server listens on for us, and where its connections go.
struct RemoteRule {
    bind: String,
    port: u32,
    host: String,
    host_port: u16,
    /// Dropped with the rule, which ends them.
    open: tokio::task::JoinSet<()>,
}

type Remotes = Arc<Mutex<Vec<RemoteRule>>>;

impl client::Handler for Handler {
    type Error = anyhow::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let key = key.public_key();
        let verdict = verify_host_key(
            &self.host,
            self.port,
            &key,
            &self.known_hosts,
            self.policy,
            self.prompter.as_ref(),
        );
        match verdict {
            Ok(()) => Ok(true),
            Err(reason) => {
                *self.rejection.lock().unwrap() = Some(reason);
                Ok(false)
            }
        }
    }

    /// Only for ports we asked for; others are refused by dropping `reply`.
    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: russh::Channel<client::Msg>,
        address: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: client::ChannelOpenHandle,
        _: &mut client::Session,
    ) -> Result<(), Self::Error> {
        let mut rules = self.remotes.lock().unwrap();
        let exact = rules
            .iter()
            .position(|r| r.port == port && r.bind == address);
        let Some(i) = exact.or_else(|| rules.iter().position(|r| r.port == port)) else {
            return Ok(());
        };
        let rule = &mut rules[i];
        while rule.open.try_join_next().is_some() {}
        let target = (rule.host.clone(), rule.host_port);
        rule.open.spawn(async move {
            if let Ok(mut local) = tokio::net::TcpStream::connect(target).await {
                let _ = local.set_nodelay(true);
                reply.accept().await;
                let _ = tokio::io::copy_bidirectional(&mut local, &mut channel.into_stream()).await;
            }
        });
        Ok(())
    }
}

/// SHA-256 fingerprint as printed by `ssh-keygen -lf`.
pub fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

fn verify_host_key(
    host: &str,
    port: u16,
    key: &PublicKey,
    known_hosts: &Path,
    policy: HostKeyPolicy,
    prompter: &dyn Prompter,
) -> std::result::Result<(), String> {
    let fp = fingerprint(key);
    match russh::keys::check_known_hosts_path(host, port, key, known_hosts) {
        Ok(true) => return Ok(()),
        Ok(false) => {}
        Err(russh::keys::Error::KeyChanged { line }) => {
            return Err(format!(
                "HOST KEY CHANGED for {host}:{port} (known_hosts line {line}); new key {fp}. \
                 This could be a man-in-the-middle attack. Remove the old entry only if you \
                 know the server was reinstalled."
            ));
        }
        // A missing known_hosts file just means the host is unknown.
        Err(_) if !known_hosts.exists() => {}
        Err(e) => return Err(format!("could not read {}: {e}", known_hosts.display())),
    }
    let trusted = match policy {
        HostKeyPolicy::Strict => false,
        HostKeyPolicy::AcceptNew => true,
        HostKeyPolicy::Ask => prompter.confirm_host_key(host, port, key.algorithm().as_str(), &fp),
    };
    if !trusted {
        return Err(format!("host key for {host}:{port} ({fp}) is not trusted"));
    }
    russh::keys::known_hosts::learn_known_hosts_path(host, port, key, known_hosts)
        .map_err(|e| format!("could not record host key: {e}"))
}

/// A command running on the server. When nobody waits for it any more (a
/// time limit passed, the caller gave up), it is stopped there too.
struct Running(Option<russh::Channel<client::Msg>>);

impl Running {
    fn channel(&mut self) -> &mut russh::Channel<client::Msg> {
        self.0.as_mut().expect("taken only at the end")
    }

    async fn collect(mut self) -> ExecOutput {
        let mut out = ExecOutput::default();
        while let Some(msg) = self.channel().wait().await {
            match msg {
                ChannelMsg::Data { data } => out.stdout.extend_from_slice(&data),
                ChannelMsg::ExtendedData { data, ext: 1 } => out.stderr.extend_from_slice(&data),
                ChannelMsg::ExitStatus { exit_status } => out.exit_status = Some(exit_status),
                _ => {}
            }
        }
        self.0 = None;
        out
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(mut channel) = self.0.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(async move {
                let _ = channel.signal(russh::Sig::TERM).await;
                let ended = async { while channel.wait().await.is_some() {} };
                if tokio::time::timeout(Duration::from_secs(2), ended)
                    .await
                    .is_err()
                {
                    let _ = channel.signal(russh::Sig::KILL).await;
                }
                let _ = channel.close().await;
            });
        }
    }
}

/// An authenticated SSH connection.
pub struct SshSession {
    handle: Handle<Handler>,
    remotes: Remotes,
    /// Jump-host sessions that carry this one; kept alive as long as it is.
    _jumps: Vec<SshSession>,
    pub label: String,
    /// The servers this connection goes through, the target last.
    route: Vec<Hop>,
}

/// Host, port and user.
type Hop = (String, u16, String);

fn route(conn: &Connection, store: &Store) -> Result<Vec<Hop>> {
    Ok(resolve_jumps(conn, store)?
        .iter()
        .chain(std::iter::once(conn))
        .map(|c| (c.host.clone(), c.port, c.user.clone()))
        .collect())
}

impl SshSession {
    /// Connect to a saved (or ad-hoc) connection, following its jump hosts.
    pub async fn connect(
        conn: &Connection,
        store: &Store,
        opts: &ConnectOptions,
        prompter: Arc<dyn Prompter>,
    ) -> Result<Self> {
        let hops = resolve_jumps(conn, store)?;
        let mut chain: Vec<SshSession> = Vec::new();
        for hop in hops.iter().chain(std::iter::once(conn)) {
            let session = match chain.last() {
                None => Self::connect_direct(hop, opts, prompter.clone()).await?,
                Some(prev) => Self::connect_via(prev, hop, opts, prompter.clone()).await?,
            };
            chain.push(session);
        }
        let mut last = chain.pop().expect("at least one hop");
        last._jumps = chain;
        last.route = route(conn, store)?;
        Ok(last)
    }

    fn config(opts: &ConnectOptions) -> Arc<client::Config> {
        Arc::new(client::Config {
            keepalive_interval: Some(opts.keepalive),
            keepalive_max: 3,
            ..Default::default()
        })
    }

    fn handler(
        conn: &Connection,
        opts: &ConnectOptions,
        prompter: Arc<dyn Prompter>,
    ) -> (Handler, Arc<Mutex<Option<String>>>, Remotes) {
        let rejection = Arc::new(Mutex::new(None));
        let remotes = Remotes::default();
        (
            Handler {
                host: conn.host.clone(),
                port: conn.port,
                known_hosts: opts.known_hosts.clone(),
                policy: opts.host_key_policy,
                prompter,
                rejection: rejection.clone(),
                remotes: remotes.clone(),
            },
            rejection,
            remotes,
        )
    }

    async fn connect_direct(
        conn: &Connection,
        opts: &ConnectOptions,
        prompter: Arc<dyn Prompter>,
    ) -> Result<Self> {
        let timed = TimedPrompter::new(prompter.clone());
        let (handler, rejection, remotes) = Self::handler(conn, opts, timed.clone());
        let fut = client::connect(Self::config(opts), (conn.host.as_str(), conn.port), handler);
        let handle = match timed.limit(opts.connect_timeout, fut).await {
            None => bail!("timed out connecting to {}", conn.destination()),
            Some(Err(e)) => return Err(explain(e, &rejection, conn)),
            Some(Ok(h)) => h,
        };
        Self::finish(handle, remotes, conn, opts, prompter).await
    }

    async fn connect_via(
        jump: &SshSession,
        conn: &Connection,
        opts: &ConnectOptions,
        prompter: Arc<dyn Prompter>,
    ) -> Result<Self> {
        let late = || {
            anyhow!(
                "timed out connecting to {} through {}",
                conn.destination(),
                jump.label
            )
        };
        let open = jump.handle.channel_open_direct_tcpip(
            conn.host.clone(),
            conn.port as u32,
            "127.0.0.1",
            0,
        );
        let channel = tokio::time::timeout(opts.connect_timeout, open)
            .await
            .map_err(|_| late())?
            .with_context(|| {
                format!(
                    "{} could not open a tunnel to {}",
                    jump.label,
                    conn.destination()
                )
            })?;
        let timed = TimedPrompter::new(prompter.clone());
        let (handler, rejection, remotes) = Self::handler(conn, opts, timed.clone());
        let fut = client::connect_stream(Self::config(opts), channel.into_stream(), handler);
        let handle = timed
            .limit(opts.connect_timeout, fut)
            .await
            .ok_or_else(late)?
            .map_err(|e| explain(e, &rejection, conn))?;
        Self::finish(handle, remotes, conn, opts, prompter).await
    }

    async fn finish(
        mut handle: Handle<Handler>,
        remotes: Remotes,
        conn: &Connection,
        opts: &ConnectOptions,
        prompter: Arc<dyn Prompter>,
    ) -> Result<Self> {
        authenticate(&mut handle, conn, opts, prompter.as_ref()).await?;
        Ok(Self {
            handle,
            remotes,
            _jumps: Vec::new(),
            label: conn.destination(),
            route: Vec::new(),
        })
    }

    /// Run a command and collect its output. Dropping the future stops the
    /// command on the server.
    pub async fn exec(&self, command: &str) -> Result<ExecOutput> {
        let mut running = Running(Some(self.handle.channel_open_session().await?));
        let channel = running.channel();
        channel.exec(true, command).await?;
        Ok(running.collect().await)
    }

    /// Run a command and pass its output on as it arrives; the second
    /// argument is true for stderr. Returns the exit status. Dropping the
    /// future stops the command on the server.
    pub async fn exec_stream(
        &self,
        command: &str,
        mut output: impl FnMut(&[u8], bool) -> std::io::Result<()>,
    ) -> Result<Option<u32>> {
        let mut running = Running(Some(self.handle.channel_open_session().await?));
        let channel = running.channel();
        channel.exec(true, command).await?;
        let mut status = None;
        while let Some(msg) = channel.wait().await {
            match msg {
                ChannelMsg::Data { data } => output(&data, false)?,
                ChannelMsg::ExtendedData { data, ext: 1 } => output(&data, true)?,
                ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
                _ => {}
            }
        }
        running.0 = None;
        Ok(status)
    }

    /// Open a TCP connection from the server to `host:port`.
    pub(crate) async fn open_tcp(
        &self,
        host: &str,
        port: u16,
        from: std::net::SocketAddr,
    ) -> Result<russh::ChannelStream<client::Msg>> {
        Ok(self
            .handle
            .channel_open_direct_tcpip(host, port as u32, from.ip().to_string(), from.port() as u32)
            .await?
            .into_stream())
    }

    /// Have the server listen for `forward`. Returns the port it uses.
    pub(crate) async fn listen_remote(&self, forward: &crate::forward::Forward) -> Result<u16> {
        // An empty address means every one (RFC 4254).
        let bind = if forward.bind == "*" {
            ""
        } else {
            &forward.bind
        };
        let port = self
            .handle
            .tcpip_forward(bind, forward.port as u32)
            .await
            .with_context(|| {
                format!(
                    "{} refused to listen on {}:{} (port in use, or AllowTcpForwarding is off)",
                    self.label, forward.bind, forward.port
                )
            })?;
        // The server only names a port that it chose itself.
        let port = if forward.port != 0 {
            forward.port
        } else {
            port as u16
        };
        self.remotes.lock().unwrap().push(RemoteRule {
            bind: bind.to_string(),
            port: port as u32,
            host: forward.host.clone(),
            host_port: forward.host_port,
            open: Default::default(),
        });
        Ok(port)
    }

    pub(crate) async fn stop_remote(&self, forward: &crate::forward::Forward, port: u16) {
        let bind = if forward.bind == "*" {
            ""
        } else {
            &forward.bind
        };
        self.remotes
            .lock()
            .unwrap()
            .retain(|r| r.port != port as u32 || r.bind != bind);
        let _ = self.handle.cancel_tcpip_forward(bind, port as u32).await;
    }

    /// Run a command with a time limit; it is stopped when that passes.
    pub async fn exec_timeout(&self, command: &str, limit: Duration) -> Result<ExecOutput> {
        tokio::time::timeout(limit, self.exec(command))
            .await
            .map_err(|_| anyhow!("command timed out after {}s", limit.as_secs()))?
    }

    /// Run a command and return its stdout; a non-zero exit is an error
    /// carrying stderr.
    pub async fn exec_checked(&self, command: &str) -> Result<String> {
        let out = self.exec(command).await?;
        if !out.success() {
            anyhow::bail!("`{command}` failed: {}", out.stderr_str().trim());
        }
        Ok(out.stdout_str())
    }

    /// Run a command, feeding `input` to its stdin, and collect its output.
    pub async fn exec_with_input(&self, command: &str, input: &[u8]) -> Result<ExecOutput> {
        let mut running = Running(Some(self.handle.channel_open_session().await?));
        let channel = running.channel();
        channel.exec(true, command).await?;
        for chunk in input.chunks(32 * 1024) {
            channel.data(chunk).await?;
        }
        channel.eof().await?;
        Ok(running.collect().await)
    }

    /// Open an interactive shell with a PTY of the given size.
    pub async fn open_shell(
        &self,
        term: &str,
        cols: u32,
        rows: u32,
    ) -> Result<russh::Channel<client::Msg>> {
        let channel = self.handle.channel_open_session().await?;
        channel
            .request_pty(true, term, cols, rows, 0, 0, &[])
            .await?;
        channel.request_shell(true).await?;
        Ok(channel)
    }

    /// Open the SFTP subsystem.
    pub async fn sftp(&self) -> Result<russh_sftp::client::SftpSession> {
        let channel = self.handle.channel_open_session().await?;
        channel.request_subsystem(true, "sftp").await?;
        russh_sftp::client::SftpSession::new(channel.into_stream())
            .await
            .context("starting SFTP")
    }

    /// Whether the connection has gone away.
    pub fn is_closed(&self) -> bool {
        self.handle.is_closed()
    }

    /// Whether this open connection still leads to what `conn` says now. A
    /// profile may have been edited since, and commands must never reach the
    /// server it used to name.
    pub fn serves(&self, conn: &Connection, store: &Store) -> bool {
        !self.is_closed() && route(conn, store).is_ok_and(|r| r == self.route)
    }

    pub async fn close(&self) -> Result<()> {
        self.handle
            .disconnect(Disconnect::ByApplication, "", "en")
            .await?;
        Ok(())
    }
}

fn explain(
    e: anyhow::Error,
    rejection: &Mutex<Option<String>>,
    conn: &Connection,
) -> anyhow::Error {
    match rejection.lock().unwrap().take() {
        Some(reason) => Refused(reason).into(),
        None => e.context(format!("connecting to {}", conn.destination())),
    }
}

/// Expand `proxy_jump` into the ordered list of hops before `conn`.
pub fn resolve_jumps(conn: &Connection, store: &Store) -> Result<Vec<Connection>> {
    let mut hops = Vec::new();
    let mut seen = vec![conn.name.clone()];
    collect_jumps(conn, store, &mut hops, &mut seen)?;
    Ok(hops)
}

fn collect_jumps(
    conn: &Connection,
    store: &Store,
    hops: &mut Vec<Connection>,
    seen: &mut Vec<String>,
) -> Result<()> {
    let Some(spec) = conn.proxy_jump.as_deref() else {
        return Ok(());
    };
    for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        if seen.iter().any(|s| s == part) {
            bail!("jump host loop involving '{part}'");
        }
        seen.push(part.to_string());
        let hop = match store.get(part) {
            Some(saved) => {
                // A saved jump host may itself go through other jump hosts.
                collect_jumps(saved, store, hops, seen)?;
                saved.clone()
            }
            None => Connection::parse_destination(part, &conn.user)?,
        };
        hops.push(hop);
    }
    Ok(())
}

fn default_key_paths() -> Vec<PathBuf> {
    let Some(dir) = paths::ssh_dir() else {
        return Vec::new();
    };
    ["id_ed25519", "id_ecdsa", "id_rsa"]
        .iter()
        .map(|n| dir.join(n))
        .filter(|p| p.exists())
        .collect()
}

/// Methods the server still accepts; `None` until it has told us.
type Allowed = Option<Vec<MethodKind>>;

fn allows(allowed: &Allowed, kind: MethodKind) -> bool {
    allowed.as_ref().is_none_or(|a| a.contains(&kind))
}

/// Record a failed attempt's remaining methods. Returns true on success.
fn record(res: AuthResult, allowed: &mut Allowed) -> bool {
    match res {
        AuthResult::Success => true,
        AuthResult::Failure {
            remaining_methods, ..
        } => {
            *allowed = Some(remaining_methods.iter().cloned().collect());
            false
        }
    }
}

async fn authenticate(
    handle: &mut Handle<Handler>,
    conn: &Connection,
    opts: &ConnectOptions,
    prompter: &dyn Prompter,
) -> Result<()> {
    let user = conn.user.as_str();
    let mut allowed: Allowed = None;

    // "none" tells us which methods the server offers (and succeeds on
    // servers that need no authentication at all).
    if record(handle.authenticate_none(user).await?, &mut allowed) {
        return Ok(());
    }

    // With a key set in the profile, that key goes first (from the agent if it
    // is there, so no passphrase is needed). Servers cut off a client after a
    // few keys, so the agent's other keys must not use up the attempts.
    let own = conn.identity_file.as_deref().and_then(public_half);
    let has_own = conn.identity_file.is_some();
    if opts.use_agent
        && allows(&allowed, MethodKind::PublicKey)
        && (own.is_some() || !has_own)
        && try_agent(handle, user, &mut allowed, |k| {
            own.as_ref().is_none_or(|o| o.key_data() == k.key_data())
        })
        .await
    {
        return Ok(());
    }

    let mut key_error = None;
    if allows(&allowed, MethodKind::PublicKey) {
        let keys = match &conn.identity_file {
            Some(p) => vec![p.clone()],
            None => default_key_paths(),
        };
        let rsa_hash = handle
            .best_supported_rsa_hash()
            .await
            .ok()
            .flatten()
            .flatten();
        for path in keys {
            let key = match load_key(&path, prompter) {
                Ok(Some(k)) => k,
                Ok(None) => continue,
                Err(e) if has_own => {
                    key_error = Some(e);
                    continue;
                }
                Err(_) => continue,
            };
            let res = handle
                .authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), rsa_hash))
                .await?;
            if record(res, &mut allowed) {
                return Ok(());
            }
            // A partial success (e.g. key + one-time code) narrows `allowed`;
            // the remaining factor is handled below.
            if !allows(&allowed, MethodKind::PublicKey) {
                break;
            }
        }
    }

    if has_own
        && opts.use_agent
        && allows(&allowed, MethodKind::PublicKey)
        && try_agent(handle, user, &mut allowed, |k| {
            own.as_ref().is_none_or(|o| o.key_data() != k.key_data())
        })
        .await
    {
        return Ok(());
    }
    if let Some(e) = key_error {
        return Err(e);
    }

    let remember = conn.save_password && prompter.saved_passwords();
    let lookup = conn.clone();
    let mut saved = if remember
        && (allows(&allowed, MethodKind::Password)
            || allows(&allowed, MethodKind::KeyboardInteractive))
    {
        tokio::task::spawn_blocking(move || crate::secrets::get(&lookup)).await?
    } else {
        None
    };
    // A password that worked is stored; one that was already there is not.
    let keep = |password: String| {
        if remember && let Err(e) = crate::secrets::set(conn, &password) {
            prompter.message(&format!("The password was not saved: {e:#}"));
        }
    };

    if allows(&allowed, MethodKind::Password)
        && let Some(password) = saved.take()
        && record(
            handle.authenticate_password(user, password).await?,
            &mut allowed,
        )
    {
        return Ok(());
    }

    let mut typed = None;
    if allows(&allowed, MethodKind::Password) {
        for attempt in 0..3 {
            let prompt = if attempt == 0 {
                format!("Password for {}: ", conn.destination())
            } else {
                format!("Wrong password for {}, try again: ", conn.destination())
            };
            let Some(password) = prompter.secret(&prompt) else {
                bail!(Refused("authentication cancelled".into()));
            };
            if record(
                handle
                    .authenticate_password(user, password.as_str())
                    .await?,
                &mut allowed,
            ) {
                keep(password);
                return Ok(());
            }
            if !allows(&allowed, MethodKind::Password) {
                typed = Some(password);
                break; // partial success: another factor is required
            }
        }
    }

    if allows(&allowed, MethodKind::KeyboardInteractive)
        && keyboard_interactive(handle, user, prompter, saved, &mut typed).await?
    {
        if let Some(password) = typed {
            keep(password);
        }
        return Ok(());
    }
    bail!(Refused(format!(
        "authentication failed for {}",
        conn.destination()
    )))
}

/// Whether a keyboard-interactive question is for the login password, and
/// not for a one-time code.
fn asks_password(prompt: &str) -> bool {
    // PAM may put "(user@host) " in front.
    let p = prompt.trim().to_lowercase();
    let p = p.rsplit(')').next().unwrap_or(&p).trim();
    p == "password:" || p.ends_with("'s password:")
}

/// Keyboard-interactive login: one-time codes, PAM prompts, 2FA.
async fn keyboard_interactive(
    handle: &mut Handle<Handler>,
    user: &str,
    prompter: &dyn Prompter,
    mut saved: Option<String>,
    typed: &mut Option<String>,
) -> Result<bool> {
    let mut reply = handle
        .authenticate_keyboard_interactive_start(user, None)
        .await?;
    for _ in 0..10 {
        match reply {
            KeyboardInteractiveAuthResponse::Success => return Ok(true),
            KeyboardInteractiveAuthResponse::Failure { .. } => return Ok(false),
            KeyboardInteractiveAuthResponse::InfoRequest {
                name,
                instructions,
                prompts,
            } => {
                for text in [name, instructions] {
                    if !text.trim().is_empty() {
                        prompter.message(text.trim());
                    }
                }
                let mut answers = Vec::with_capacity(prompts.len());
                for p in prompts {
                    let password = !p.echo && asks_password(&p.prompt);
                    if password && let Some(s) = saved.take() {
                        answers.push(s);
                        continue;
                    }
                    let answer = if p.echo {
                        prompter.text(&p.prompt)
                    } else {
                        prompter.secret(&p.prompt)
                    };
                    match answer {
                        Some(a) => {
                            if password {
                                *typed = Some(a.clone());
                            }
                            answers.push(a);
                        }
                        None => bail!(Refused("authentication cancelled".into())),
                    }
                }
                reply = handle
                    .authenticate_keyboard_interactive_respond(answers)
                    .await?;
            }
        }
    }
    Ok(false)
}

/// The public key belonging to a private key file, without its passphrase.
fn public_half(path: &Path) -> Option<PublicKey> {
    std::fs::read_to_string(crate::keys::public_path(path))
        .ok()
        .and_then(|t| PublicKey::from_openssh(t.trim()).ok())
        .or_else(|| {
            let text = std::fs::read_to_string(path).ok()?;
            let key = russh::keys::ssh_key::PrivateKey::from_openssh(text).ok()?;
            Some(key.public_key().clone())
        })
}

fn load_key(path: &Path, prompter: &dyn Prompter) -> Result<Option<russh::keys::PrivateKey>> {
    match russh::keys::load_secret_key(path, None) {
        Ok(k) => Ok(Some(k)),
        Err(russh::keys::Error::KeyIsEncrypted) => {
            let Some(pass) = prompter.secret(&format!("Passphrase for {}: ", path.display()))
            else {
                return Ok(None);
            };
            russh::keys::load_secret_key(path, Some(&pass))
                .map(Some)
                .with_context(|| format!("decrypting {}", path.display()))
        }
        Err(e) => Err(anyhow!("loading key {}: {e}", path.display())),
    }
}

type DynAgent = russh::keys::agent::client::AgentClient<
    Box<dyn russh::keys::agent::client::AgentStream + Send + Unpin>,
>;

/// Connect to the user's ssh-agent: `SSH_AUTH_SOCK` on Unix; on Windows the
/// OpenSSH agent pipe (or `SSH_AUTH_SOCK` naming a pipe), then Pageant.
async fn connect_agent() -> Option<DynAgent> {
    use russh::keys::agent::client::AgentClient;
    #[cfg(unix)]
    {
        AgentClient::connect_env().await.ok().map(|a| a.dynamic())
    }
    #[cfg(windows)]
    {
        let pipe = std::env::var("SSH_AUTH_SOCK")
            .ok()
            .filter(|p| p.starts_with(r"\\.\pipe\"))
            .unwrap_or_else(|| r"\\.\pipe\openssh-ssh-agent".to_string());
        if let Ok(a) = AgentClient::connect_named_pipe(&pipe).await {
            return Some(a.dynamic());
        }
        AgentClient::connect_pageant()
            .await
            .ok()
            .map(|a| a.dynamic())
    }
    #[cfg(not(any(unix, windows)))]
    {
        None
    }
}

/// Try the agent's keys that `wanted` accepts.
async fn try_agent(
    handle: &mut Handle<Handler>,
    user: &str,
    allowed: &mut Allowed,
    wanted: impl Fn(&PublicKey) -> bool,
) -> bool {
    let Some(mut agent) = connect_agent().await else {
        return false;
    };
    let Ok(identities) = agent.request_identities().await else {
        return false;
    };
    let rsa_hash = handle
        .best_supported_rsa_hash()
        .await
        .ok()
        .flatten()
        .flatten();
    for id in identities {
        let key = id.public_key().into_owned();
        if !wanted(&key) {
            continue;
        }
        if let Ok(res) = handle
            .authenticate_publickey_with(user, key, rsa_hash, &mut agent)
            .await
            && record(res, allowed)
        {
            return true;
        }
        if !allows(allowed, MethodKind::PublicKey) {
            break;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn answering_does_not_count_as_connecting() {
        struct Yes;
        impl Prompter for Yes {
            fn secret(&self, _: &str) -> Option<String> {
                None
            }
            fn confirm_host_key(&self, _: &str, _: u16, _: &str, _: &str) -> bool {
                true
            }
        }
        let limit = Duration::from_millis(100);
        let p = TimedPrompter::new(Arc::new(Yes));
        assert!(
            p.limit(limit, std::future::pending::<()>()).await.is_none(),
            "a silent server times out"
        );
        p.asking.store(true, Ordering::SeqCst);
        let slow = async {
            tokio::time::sleep(limit * 4).await;
            p.asking.store(false, Ordering::SeqCst);
            assert!(p.confirm_host_key("h", 22, "a", "f"));
            tokio::time::sleep(limit / 2).await;
            7
        };
        assert_eq!(p.limit(limit, slow).await, Some(7));
    }

    #[test]
    fn route_follows_profile_edits() {
        let mut store = Store::default();
        store.add(Connection::new("jump", "j", "u")).unwrap();
        let mut c = Connection::new("web", "a", "u");
        c.proxy_jump = Some("jump".into());
        let before = route(&c, &store).unwrap();
        c.notes = Some("x".into());
        assert_eq!(route(&c, &store).unwrap(), before);
        store.get_mut("jump").unwrap().host = "j2".into();
        assert_ne!(route(&c, &store).unwrap(), before);
    }

    #[test]
    fn jump_resolution() {
        let mut store = Store::default();
        let mut bastion = Connection::new("bastion", "b.example.com", "jump");
        bastion.proxy_jump = Some("edge".into());
        store
            .add(Connection::new("edge", "edge.example.com", "e"))
            .unwrap();
        store.add(bastion).unwrap();
        let mut db = Connection::new("db", "10.0.0.9", "pg");
        db.proxy_jump = Some("bastion, ops@10.0.0.1:2200".into());

        let hops = resolve_jumps(&db, &store).unwrap();
        let names: Vec<_> = hops.iter().map(|h| h.host.as_str()).collect();
        assert_eq!(names, vec!["edge.example.com", "b.example.com", "10.0.0.1"]);
        assert_eq!(hops[2].port, 2200);

        let mut looped = Connection::new("a", "a", "u");
        looped.proxy_jump = Some("a".into());
        assert!(resolve_jumps(&looped, &store).is_err());
    }
}
