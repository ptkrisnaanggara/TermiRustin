//! TermiRustin — a cross-platform SSH workspace for the terminal.

use termirustin_core::agent_link;
mod alert;
mod bridge;
mod many;
mod metrics;
mod monitor_ui;
mod prompt;
mod service;
mod sftp_ui;
mod shell;
mod tui;
mod tunnel;
mod workspace;
use termirustin_core::zmodem;

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use termirustin_core::access::AgentAccess;
use termirustin_core::snippets::{self, History, Snippet, Snippets};
use termirustin_core::ssh::ConnectOptions;
use termirustin_core::{
    Connection, HostKeyPolicy, SshSession, Store, agents, ai, audit, authlog, crypto, docker, keys,
    monitor, netcheck, paths, recording, secrets, sftp, sshconfig, sync, traffic, update,
};

use crate::prompt::{TerminalPrompter, confirm};

#[derive(Parser)]
#[command(
    name = "termirustin",
    version,
    about = "SSH workspace: terminal, SFTP, monitoring, Docker, security audit, AI and an agent bridge"
)]
struct Cli {
    /// Trust and record unknown host keys without asking (changed keys are still refused).
    #[arg(long, global = true)]
    accept_new_host_keys: bool,
    #[command(subcommand)]
    command: Option<Cmd>,
}

fn about_text() -> String {
    let repo = env!("CARGO_PKG_REPOSITORY");
    format!(
        "TermiRustin {version} ({os} {arch})
Open-source SSH workspace: terminal, files, monitoring, Docker, security audit,
an AI assistant and an agent bridge.

Author     Krisna Anggara (@ptkrisnaanggara) - https://github.com/ptkrisnaanggara
Source     {repo}
Issues     {repo}/issues
License    MIT OR Apache-2.0 - Copyright (c) 2026 Krisna Anggara

Terms of use (summary)
  * Provided as is, without warranty. You are responsible for what you run,
    change or delete on your servers.
  * Use it only with servers, accounts and keys you own or may access.
  * AI features are optional and use your own Claude API access; requests go
    to Anthropic under its terms. Suggested commands never run unconfirmed.
  * The Agent Bridge is off until you approve an agent; its commands are logged.

Privacy (summary)
  * No account, no telemetry. Data is stored locally. A password is stored only
    if you ask for it, in your system's password store; 2FA codes never.

\"Claude\" is a trademark of Anthropic, PBC. TermiRustin is independent and not
affiliated with or endorsed by Anthropic or any other SSH-client vendor.

Full texts: termirustin about terms|privacy|mit|apache|third-party
",
        version = env!("CARGO_PKG_VERSION"),
        os = std::env::consts::OS,
        arch = std::env::consts::ARCH,
    )
}

#[derive(Subcommand)]
enum Cmd {
    /// Open the connection manager (the default when no command is given).
    Ui,
    /// Workspace: several shells in tabs, with history, snippets, AI, files and monitor.
    /// Without names, the tabs that were open last time come back.
    Ws {
        /// Connections to open as tabs.
        targets: Vec<String>,
        /// Do not reopen the tabs of last time.
        #[arg(long)]
        new: bool,
    },
    /// List saved connections, optionally filtered.
    #[command(alias = "ls")]
    List { query: Option<String> },
    /// Save a connection: `termirustin add web deploy@10.0.0.5:2222`.
    Add {
        name: String,
        /// user@host[:port]
        destination: String,
        #[arg(short = 'i', long)]
        identity: Option<PathBuf>,
        /// Jump host(s): saved name or user@host:port, comma-separated.
        #[arg(short = 'J', long)]
        jump: Option<String>,
        #[arg(short, long)]
        group: Option<String>,
        #[arg(short, long = "tag")]
        tags: Vec<String>,
        #[arg(long)]
        notes: Option<String>,
        #[arg(long)]
        favorite: bool,
        /// Keep the login password in the system's password store.
        #[arg(long)]
        save_password: bool,
    },
    /// Keep a connection's login password in the system's password store
    /// (Keychain, Credential Manager, Secret Service).
    Password {
        name: String,
        /// `on` stores it at the next login; `off` deletes it.
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },
    /// Look for a newer version on GitHub.
    Update,
    /// Delete a saved connection.
    #[command(alias = "rm")]
    Remove { name: String },
    /// Toggle a connection's favorite mark.
    Fav { name: String },
    /// Version, author, license, terms of use and privacy.
    About {
        /// Print a full document: terms, privacy, mit, apache or third-party.
        #[arg(value_parser = ["terms", "privacy", "mit", "apache", "third-party"])]
        doc: Option<String>,
    },
    /// Import hosts from ~/.ssh/config (or another file).
    Import {
        #[arg(long)]
        file: Option<PathBuf>,
        /// Replace saved connections that have the same name.
        #[arg(long)]
        overwrite: bool,
    },
    /// Open an interactive shell.
    #[command(alias = "ssh")]
    Connect {
        target: String,
        /// Record the session (asciicast v2).
        #[arg(long)]
        record: bool,
    },
    /// Run one command and print its output as it arrives.
    Exec {
        target: String,
        #[arg(trailing_var_arg = true, required = true)]
        command: Vec<String>,
    },
    /// Run one command on many servers: `run --group prod -- uptime`.
    Run(many::RunArgs),
    /// Port forwarding: `tunnel open web -L 8080:localhost:80`.
    Tunnel {
        #[command(subcommand)]
        action: tunnel::TunnelCmd,
    },
    /// Warnings when CPU, memory or a disk gets too full.
    Alert {
        #[command(subcommand)]
        action: alert::AlertCmd,
    },
    /// Live CPU / memory / disk / network dashboard.
    Monitor {
        target: String,
        #[arg(long, default_value_t = 2)]
        interval: u64,
        /// Print one sample as JSON instead of the dashboard.
        #[arg(long)]
        json: bool,
    },
    /// CPU, memory and disk use of the last hour, day or week, as seen by
    /// `alert watch` and the desktop app. Does not connect to the server.
    Metrics(metrics::MetricsArgs),
    /// Read-only SSH security audit of the server's auth log.
    Audit {
        target: String,
        /// Failed logins that make an address suspicious.
        #[arg(long, default_value_t = 5)]
        threshold: u32,
        #[arg(long)]
        json: bool,
    },
    /// systemd services: list, start, stop, and their logs.
    #[command(alias = "svc")]
    Service {
        target: String,
        #[command(subcommand)]
        action: service::ServiceCmd,
    },
    /// Docker and Compose.
    Docker {
        target: String,
        #[command(subcommand)]
        action: DockerCmd,
    },
    /// File transfer over SFTP.
    Sftp {
        target: String,
        #[command(subcommand)]
        action: SftpCmd,
    },
    /// SSH keys.
    Key {
        #[command(subcommand)]
        action: KeyCmd,
    },
    /// AI assistant (bring your own Claude API key).
    Ai {
        #[command(subcommand)]
        action: AiCmd,
    },
    /// Session recordings (encrypted once a vault exists: `rec vault init`).
    Rec {
        #[command(subcommand)]
        action: RecCmd,
    },
    /// Encrypted sync of connections, snippets and keys through a shared folder.
    Sync {
        #[command(subcommand)]
        action: SyncCmd,
    },
    /// Saved commands, with {{placeholders}}.
    Snip {
        #[command(subcommand)]
        action: SnipCmd,
    },
    /// Commands you ran on a connection, most recent first.
    History {
        target: String,
        query: Option<String>,
    },
    /// Edit a remote file in your local editor ($VISUAL / $EDITOR) and save it back.
    Edit { target: String, path: String },
    /// Monthly traffic allowance (read from vnstat on the server).
    Quota {
        #[command(subcommand)]
        action: QuotaCmd,
    },
    /// Network path checks: latency, throughput, packet loss, 7-day history.
    Net {
        #[command(subcommand)]
        action: NetCmd,
    },
    /// Agent Bridge for AI agents (MCP).
    Agent {
        #[command(subcommand)]
        action: AgentCmd,
    },
}

#[derive(Subcommand)]
enum DockerCmd {
    /// List containers.
    Ps,
    /// Resource usage per running container.
    Stats,
    /// Show a container's logs.
    Logs {
        container: String,
        #[arg(short = 'n', long, default_value_t = 200)]
        tail: u32,
    },
    Start {
        container: String,
    },
    Stop {
        container: String,
    },
    Restart {
        container: String,
    },
    /// Compose projects.
    Compose {
        #[command(subcommand)]
        action: ComposeCmd,
    },
}

#[derive(Subcommand)]
enum ComposeCmd {
    Ls,
    Start { project: String },
    Stop { project: String },
    Restart { project: String },
}

#[derive(Subcommand)]
enum SftpCmd {
    /// List a remote directory.
    Ls {
        path: Option<String>,
    },
    /// Download a remote file. If it is interrupted, the same command goes on
    /// where it stopped (`put` too).
    Get {
        remote: String,
        local: Option<PathBuf>,
    },
    /// Upload a local file.
    Put {
        local: PathBuf,
        remote: Option<String>,
    },
    /// Rename or move; never overwrites.
    Mv {
        from: String,
        to: String,
    },
    /// Change permissions: `chmod 644 FILE`.
    Chmod {
        mode: String,
        path: String,
    },
    /// Delete a file, or with -r a folder and everything in it.
    Rm {
        path: String,
        #[arg(short, long)]
        recursive: bool,
        /// Do not ask before deleting a folder.
        #[arg(short, long)]
        yes: bool,
    },
    Mkdir {
        path: String,
    },
}

#[derive(Subcommand)]
enum KeyCmd {
    /// Generate an Ed25519 key pair.
    Gen {
        /// File name in ~/.ssh (default: id_ed25519_termirustin).
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        comment: Option<String>,
    },
    /// Install a public key on a server and switch the profile to it
    /// (moves a password login to key login in one step).
    Install {
        target: String,
        /// Private key whose .pub to install; generated if missing.
        #[arg(long)]
        key: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum AiCmd {
    /// AI providers and whether you are signed in.
    Providers,
    /// Sign in to a provider with its own tool (claude-code, codex, claude-api).
    Login {
        provider: String,
        /// Sign in with a code shown here, for a machine without a browser.
        #[arg(long)]
        device: bool,
    },
    /// Sign out of a provider.
    Logout { provider: String },
    /// Choose the provider the assistant uses (`auto`: the first signed in).
    Use { provider: String },
    /// Turn plain language into a shell command (asks before running it).
    Suggest {
        request: Vec<String>,
        /// Run the command on this connection after you confirm.
        #[arg(long)]
        on: Option<String>,
    },
    /// Explain an error or command. Reads stdin when no text is given.
    Explain { text: Vec<String> },
}

#[derive(Subcommand)]
enum RecCmd {
    List,
    Play {
        file: PathBuf,
        #[arg(long, default_value_t = 1.0)]
        speed: f64,
        /// Longest pause, in seconds, kept during replay.
        #[arg(long, default_value_t = 2.0)]
        max_idle: f64,
    },
    /// Search the text of all recordings.
    Search {
        query: String,
    },
    /// Encryption of recordings.
    Vault {
        #[command(subcommand)]
        action: VaultCmd,
    },
    /// Encrypt every existing plain recording (originals are removed).
    Encrypt,
    /// Write a decrypted copy as a plain asciicast file.
    Export {
        file: PathBuf,
        out: PathBuf,
    },
}

#[derive(Subcommand)]
enum VaultCmd {
    /// Create the vault; new recordings are encrypted from then on.
    Init,
    Status,
}

#[derive(Subcommand)]
enum SyncCmd {
    /// Write the encrypted sync file (PATH may be a folder).
    Export {
        path: PathBuf,
        /// Leave private keys out of the sync file.
        #[arg(long)]
        no_keys: bool,
    },
    /// Merge a sync file into this device. Same-named entries are replaced.
    Import {
        path: PathBuf,
        /// Show what would change without changing anything.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum SnipCmd {
    /// Save a command: `snip add restart-web 'sudo systemctl restart {{svc}}'`.
    Add {
        name: String,
        command: String,
        #[arg(short, long)]
        description: Option<String>,
        #[arg(short, long = "tag")]
        tags: Vec<String>,
    },
    #[command(alias = "ls")]
    List { query: Option<String> },
    #[command(alias = "rm")]
    Remove { name: String },
    /// Run a snippet: `snip run restart-web web svc=nginx`.
    Run {
        name: String,
        target: String,
        /// Placeholder values as KEY=VALUE.
        vars: Vec<String>,
    },
}

#[derive(clap::Args, Clone)]
struct NetOpts {
    /// Internet host the server pings (0 to skip).
    #[arg(long, default_value = "1.1.1.1")]
    target: String,
    /// MB moved in each direction for the throughput test (0 to skip).
    #[arg(long, default_value_t = 4)]
    size_mb: usize,
    /// Do not ping the server from this machine.
    #[arg(long)]
    no_local_ping: bool,
}

impl NetOpts {
    fn options(&self) -> netcheck::Options {
        netcheck::Options {
            transfer_bytes: self.size_mb * 1024 * 1024,
            rtt_samples: 5,
            remote_target: (self.target != "0").then(|| self.target.clone()),
            local_ping: !self.no_local_ping,
        }
    }
}

#[derive(Subcommand)]
enum NetCmd {
    /// Check now. Without names: every connection with checks enabled.
    Run {
        names: Vec<String>,
        #[command(flatten)]
        opts: NetOpts,
        #[arg(long)]
        json: bool,
    },
    /// Include a connection in scheduled checks.
    Enable {
        name: String,
    },
    Disable {
        name: String,
    },
    /// Show stored results (kept for 7 days).
    History {
        name: String,
        #[arg(long, default_value_t = 24)]
        hours: i64,
    },
    /// Keep checking on a schedule (run it as a service, or call `net run` from cron).
    Watch {
        #[arg(long, default_value = "30m")]
        every: String,
        names: Vec<String>,
        #[command(flatten)]
        opts: NetOpts,
    },
}

#[derive(Subcommand)]
enum QuotaCmd {
    /// `quota set web 1000 --reset-day 15` (GB per month).
    Set {
        name: String,
        limit_gb: f64,
        #[arg(long, default_value_t = 1)]
        reset_day: u8,
        /// Count outbound traffic only.
        #[arg(long)]
        outbound_only: bool,
    },
    Clear {
        name: String,
    },
    Show {
        target: String,
    },
}

#[derive(Subcommand)]
enum AgentCmd {
    /// Run the MCP server on stdio (configure this in your agent).
    Serve {
        /// Do not offer the run_command tool.
        #[arg(long)]
        read_only: bool,
    },
    /// Allow agents to use a connection.
    Allow { name: String },
    /// What agents may do on a connection: `full`; `ask` (you approve commands
    /// that look destructive, in the app or the workspace); `read-only` (no
    /// commands at all).
    Access {
        name: String,
        #[arg(value_parser = ["full", "ask", "read-only"])]
        level: String,
    },
    /// Stop agents from using a connection.
    Revoke { name: String },
    /// Approve an AI agent by the name it reports (see `agent status`).
    Approve { agent: String },
    /// Withdraw an agent's approval.
    Deny { agent: String },
    /// Show which agents and connections are allowed, and how to configure an agent.
    Status,
    /// Show what agents did.
    Log {
        #[arg(short = 'n', default_value_t = 50)]
        lines: usize,
        /// Keep printing new entries.
        #[arg(short, long)]
        follow: bool,
    },
    /// Skills for coding agents bundled with TermiRustin (e.g. Cloudflare's security-audit).
    Skill {
        #[command(subcommand)]
        action: SkillCmd,
    },
}

#[derive(Subcommand)]
enum SkillCmd {
    /// List the bundled skills and where each one is installed.
    #[command(alias = "ls")]
    List,
    /// Install a skill into the skills directory of one or more agents.
    Install {
        /// The skill, e.g. security-audit.
        skill: String,
        /// Agents: claude-code, codex, opencode, copilot, antigravity, omp
        /// (default: every agent set up on this computer).
        #[arg(long = "for", value_name = "AGENT")]
        agents: Vec<String>,
        /// Replace a different copy (another version, or edited) of the skill.
        #[arg(long)]
        replace: bool,
    },
    /// Remove a skill that TermiRustin installed (only an unchanged copy).
    Remove {
        skill: String,
        #[arg(long = "for", value_name = "AGENT", required = true)]
        agents: Vec<String>,
    },
    /// Print a skill's license.
    License { skill: String },
}

static ACCEPT_NEW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn options() -> ConnectOptions {
    let mut opts = ConnectOptions::default();
    if ACCEPT_NEW.load(std::sync::atomic::Ordering::Relaxed) {
        opts.host_key_policy = HostKeyPolicy::AcceptNew;
    }
    opts
}

/// Connect interactively (prompts for host keys and passwords).
pub async fn connect(store: &Store, conn: &Connection) -> Result<SshSession> {
    SshSession::connect(conn, store, &options(), Arc::new(TerminalPrompter)).await
}

#[tokio::main]
async fn main() {
    // Exit quietly when output is piped into something like `head`.
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    if let Err(e) = run(Cli::parse()).await {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

async fn run(cli: Cli) -> Result<()> {
    ACCEPT_NEW.store(
        cli.accept_new_host_keys,
        std::sync::atomic::Ordering::Relaxed,
    );
    let mut store = Store::load_default()?;

    match cli.command.unwrap_or(Cmd::Ui) {
        Cmd::Ui => tui::run(store).await,
        Cmd::Ws { targets, new } => workspace::open(store, targets, !new).await,

        Cmd::List { query } => {
            let list = store.search(query.as_deref().unwrap_or(""));
            if list.is_empty() {
                println!(
                    "No connections. Add one with `termirustin add NAME user@host` or `termirustin import`."
                );
            }
            for c in list {
                println!(
                    "{}{:<20} {:<32} {:<12} {}{}",
                    if c.favorite { "★ " } else { "  " },
                    c.name,
                    c.destination(),
                    c.group.as_deref().unwrap_or(""),
                    c.proxy_jump
                        .as_deref()
                        .map(|j| format!("via {j} "))
                        .unwrap_or_default(),
                    if c.agent_allowed {
                        "[agents allowed]"
                    } else {
                        ""
                    }
                );
            }
            Ok(())
        }

        Cmd::Add {
            name,
            destination,
            identity,
            jump,
            group,
            tags,
            notes,
            favorite,
            save_password,
        } => {
            let mut c = Connection::parse_destination(
                &destination,
                &termirustin_core::profile::default_user(),
            )?;
            c.name = name;
            c.identity_file = identity.map(|p| paths::expand_tilde(&p.to_string_lossy()));
            c.proxy_jump = jump;
            c.group = group;
            c.tags = tags;
            c.notes = notes;
            c.favorite = favorite;
            c.save_password = save_password;
            let summary = format!("Saved {} → {}", c.name, c.destination());
            store.add(c)?;
            store.save()?;
            println!("{summary}");
            Ok(())
        }

        Cmd::Remove { name } => {
            let old = store
                .remove(&name)
                .with_context(|| format!("no connection named '{name}'"))?;
            store.save()?;
            if old.save_password
                && let Err(e) = secrets::forget(&old, &store)
            {
                eprintln!("The saved password could not be deleted: {e:#}");
            }
            metrics::forget(&name);
            println!("Removed {name}.");
            Ok(())
        }

        Cmd::Password { name, state } => {
            let c = store
                .get_mut(&name)
                .with_context(|| format!("no connection named '{name}'"))?;
            c.save_password = state == "on";
            let conn = c.clone();
            store.save()?;
            if conn.save_password {
                println!("{name}: the password you type at the next login is kept.");
            } else {
                secrets::forget(&conn, &store)?;
                println!("{name}: no password is kept.");
            }
            Ok(())
        }

        Cmd::Update => {
            let u = update::check().await?;
            if u.newer {
                println!(
                    "Version {} is out (this is {}): {}",
                    u.latest, u.current, u.url
                );
            } else {
                println!("Version {} is the newest.", u.current);
            }
            Ok(())
        }

        Cmd::Fav { name } => {
            let c = store
                .get_mut(&name)
                .with_context(|| format!("no connection named '{name}'"))?;
            c.favorite = !c.favorite;
            let msg = format!("{name}: favorite {}", if c.favorite { "on" } else { "off" });
            store.save()?;
            println!("{msg}");
            Ok(())
        }

        Cmd::About { doc } => {
            match doc.as_deref() {
                Some("terms") => print!("{}", include_str!("../../../TERMS.md")),
                Some("privacy") => print!("{}", include_str!("../../../PRIVACY.md")),
                Some("mit") => print!("{}", include_str!("../../../LICENSE-MIT")),
                Some("apache") => print!("{}", include_str!("../../../LICENSE-APACHE")),
                Some(_) => print!("{}", include_str!("../../../THIRD_PARTY_LICENSES.md")),
                None => print!("{}", about_text()),
            }
            Ok(())
        }

        Cmd::Import { file, overwrite } => {
            let found = match file {
                Some(f) => sshconfig::parse(
                    &std::fs::read_to_string(&f)
                        .with_context(|| format!("reading {}", f.display()))?,
                ),
                None => sshconfig::load_default()?,
            };
            let (mut added, mut replaced, mut skipped) = (0, 0, 0);
            for c in found {
                if store.get(&c.name).is_some() && !overwrite {
                    skipped += 1;
                } else if store.upsert(c) {
                    replaced += 1;
                } else {
                    added += 1;
                }
            }
            store.save()?;
            println!(
                "Imported: {added} added, {replaced} replaced, {skipped} skipped (already saved; use --overwrite)."
            );
            Ok(())
        }

        Cmd::Connect { target, record } => {
            let conn = store.resolve(&target)?;
            let session = connect(&store, &conn).await?;
            let recorder = if record {
                let (cols, rows) = shell::term_size();
                let (rec, encrypted) = start_recording(&conn.name, cols, rows)?;
                if !encrypted {
                    eprintln!(
                        "Recording to {} (not encrypted; run `termirustin rec vault init` to encrypt recordings).",
                        rec.path.display()
                    );
                }
                Some(rec)
            } else {
                None
            };
            let code =
                shell::interactive(&session, recorder, History::for_connection(&conn.name).ok())
                    .await?;
            let _ = session.close().await;
            if let Some(code) = code.filter(|c| *c != 0) {
                std::process::exit(code as i32);
            }
            Ok(())
        }

        Cmd::Exec { target, command } => {
            let conn = store.resolve(&target)?;
            let session = connect(&store, &conn).await?;
            let command = command.join(" ");
            if let Ok(h) = History::for_connection(&conn.name) {
                let _ = h.push(&command);
            }
            let output = |data: &[u8], stderr: bool| {
                if stderr {
                    std::io::stderr().write_all(data)
                } else {
                    let mut out = std::io::stdout().lock();
                    out.write_all(data)?;
                    out.flush()
                }
            };
            let code = tokio::select! {
                r = session.exec_stream(&command, output) => r?.unwrap_or(255),
                _ = tokio::signal::ctrl_c() => {
                    // Giving up on it stops it on the server; let that get out.
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    130
                }
            };
            let _ = session.close().await;
            if code != 0 {
                std::process::exit(code as i32);
            }
            Ok(())
        }

        Cmd::Run(args) => {
            if !many::run(&store, args).await? {
                std::process::exit(1);
            }
            Ok(())
        }
        Cmd::Tunnel { action } => tunnel::command(&mut store, action).await,
        Cmd::Alert { action } => alert::command(&mut store, action).await,

        Cmd::Monitor {
            target,
            interval,
            json,
        } => {
            let conn = store.resolve(&target)?;
            let session = connect(&store, &conn).await?;
            if json {
                let a = monitor::sample(&session).await?;
                let t = std::time::Instant::now();
                tokio::time::sleep(Duration::from_secs(1)).await;
                let b = monitor::sample(&session).await?;
                let m = monitor::Metrics::between(Some(&a), &b, t.elapsed().as_secs_f64());
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "hostname": m.hostname, "in_container": m.in_container, "cpu_percent": m.cpu_percent, "mem_percent": m.mem_percent,
                        "swap_percent": m.swap_percent, "disk_percent": m.disk_percent, "disks": m.disks, "load": m.load,
                        "rx_bytes_per_sec": m.rx_bytes_per_sec, "tx_bytes_per_sec": m.tx_bytes_per_sec,
                    }))?
                );
                return Ok(());
            }
            let mut terminal = ratatui::init();
            let r = monitor_ui::run(
                &mut terminal,
                Arc::new(session),
                &conn.name,
                Duration::from_secs(interval.max(1)),
                &conn,
            )
            .await;
            crate::tui::restore();
            r
        }

        Cmd::Audit {
            target,
            threshold,
            json,
        } => {
            let conn = store.resolve(&target)?;
            let session = connect(&store, &conn).await?;
            let out = session.exec(authlog::LOG_COMMAND).await?;
            let log = out.stdout_str();
            if log.trim().is_empty() {
                bail!(
                    "could not read any SSH log lines. Reading them usually needs root, or membership in the adm or systemd-journal group."
                );
            }
            let report = authlog::analyze(&log, threshold);
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_audit(&report, threshold);
            }
            Ok(())
        }

        Cmd::Metrics(args) => metrics::command(&store, args),

        Cmd::Service { target, action } => {
            let conn = store.resolve(&target)?;
            let session = connect(&store, &conn).await?;
            service::command(&session, action).await
        }

        Cmd::Docker { target, action } => {
            let conn = store.resolve(&target)?;
            let session = connect(&store, &conn).await?;
            docker_cmd(&session, action).await
        }

        Cmd::Sftp { target, action } => {
            let conn = store.resolve(&target)?;
            let session = connect(&store, &conn).await?;
            sftp_cmd(&session, action).await
        }

        Cmd::Key { action } => key_cmd(&mut store, action).await,
        Cmd::Ai { action } => ai_cmd(&store, action).await,
        Cmd::Rec { action } => rec_cmd(action),
        Cmd::Sync { action } => sync_cmd(&mut store, action),
        Cmd::Agent { action } => agent_cmd(&mut store, action).await,
        Cmd::Snip { action } => snip_cmd(&store, action).await,
        Cmd::History { target, query } => {
            let name = store.resolve(&target)?.name;
            for c in History::for_connection(&name)?.search(query.as_deref().unwrap_or("")) {
                println!("{c}");
            }
            Ok(())
        }
        Cmd::Edit { target, path } => {
            let conn = store.resolve(&target)?;
            let session = connect(&store, &conn).await?;
            let client = session.sftp().await?;
            let editor = sftp::editor_command();
            match sftp::edit_remote(&client, &path, &editor).await? {
                sftp::EditOutcome::Unchanged => println!("No changes; {path} left as it was."),
                sftp::EditOutcome::Saved { bytes } => {
                    println!(
                        "Saved {path} on {} ({}).",
                        conn.name,
                        monitor::human_bytes(bytes as f64)
                    )
                }
            }
            Ok(())
        }
        Cmd::Quota { action } => quota_cmd(&mut store, action).await,
        Cmd::Net { action } => net_cmd(&mut store, action).await,
    }
}

fn print_audit(r: &authlog::Report, threshold: u32) {
    println!(
        "Read {} log lines: {} failed logins, {} successful logins.\n",
        r.lines_read, r.total_failures, r.total_successes
    );
    if r.likely_compromised.is_empty() {
        println!("✓ No address logged in successfully after {threshold}+ failures.");
    } else {
        println!("⚠ LIKELY SUCCESSFUL BRUTE FORCE — check these logins now:");
        for ip in &r.likely_compromised {
            let when = if ip.first_seen.is_empty() {
                String::new()
            } else {
                format!("  (first {}, last {})", ip.first_seen, ip.last_seen)
            };
            println!(
                "  {}  {} failures, then logged in as {}{when}",
                ip.ip,
                ip.failures,
                ip.accepted_users.join(", ")
            );
        }
    }
    println!();
    if r.suspicious.is_empty() {
        println!("No address with {threshold}+ failed logins.");
    } else {
        println!("Addresses with {threshold}+ failed logins:");
        println!(
            "  {:<40} {:>8} {:>8}  users tried",
            "address", "failures", "invalid"
        );
        for ip in r.suspicious.iter().take(30) {
            println!(
                "  {:<40} {:>8} {:>8}  {}",
                ip.ip,
                ip.failures,
                ip.invalid_users,
                ip.users_tried.join(", ")
            );
        }
        if r.suspicious.len() > 30 {
            println!("  … and {} more (use --json)", r.suspicious.len() - 30);
        }
    }
}

async fn run_checked(session: &SshSession, command: &str) -> Result<String> {
    session.exec_checked(command).await
}

async fn docker_cmd(session: &SshSession, action: DockerCmd) -> Result<()> {
    use docker::Action;
    match action {
        DockerCmd::Ps => {
            let cs = docker::parse_ps(&run_checked(session, docker::PS_COMMAND).await?);
            println!(
                "{:<14} {:<28} {:<26} {:<9} {:<24} PORTS",
                "ID", "NAME", "IMAGE", "STATE", "STATUS"
            );
            for c in cs {
                println!(
                    "{:<14} {:<28} {:<26} {:<9} {:<24} {}{}",
                    c.id,
                    c.names,
                    c.image,
                    c.state,
                    c.status,
                    c.ports,
                    c.compose_project
                        .map(|p| format!("  [compose: {p}]"))
                        .unwrap_or_default()
                );
            }
        }
        DockerCmd::Stats => {
            let ss = docker::parse_stats(&run_checked(session, docker::STATS_COMMAND).await?);
            println!(
                "{:<28} {:>8} {:<24} {:>7} {:<22} BLOCK I/O",
                "NAME", "CPU", "MEMORY", "MEM%", "NET I/O"
            );
            for s in ss {
                println!(
                    "{:<28} {:>8} {:<24} {:>7} {:<22} {}",
                    s.name, s.cpu, s.mem_usage, s.mem_percent, s.net_io, s.block_io
                );
            }
        }
        DockerCmd::Logs { container, tail } => print!(
            "{}",
            run_checked(session, &docker::logs_command(&container, tail)?).await?
        ),
        DockerCmd::Start { container } => print!(
            "{}",
            run_checked(
                session,
                &docker::container_action_command(Action::Start, &container)?
            )
            .await?
        ),
        DockerCmd::Stop { container } => print!(
            "{}",
            run_checked(
                session,
                &docker::container_action_command(Action::Stop, &container)?
            )
            .await?
        ),
        DockerCmd::Restart { container } => print!(
            "{}",
            run_checked(
                session,
                &docker::container_action_command(Action::Restart, &container)?
            )
            .await?
        ),
        DockerCmd::Compose { action } => {
            let cmd = match action {
                ComposeCmd::Ls => {
                    let ps = docker::parse_compose_ls(
                        &run_checked(session, docker::COMPOSE_LS_COMMAND).await?,
                    );
                    println!("{:<24} {:<18} CONFIG", "PROJECT", "STATUS");
                    for p in ps {
                        println!("{:<24} {:<18} {}", p.name, p.status, p.config_files);
                    }
                    return Ok(());
                }
                ComposeCmd::Start { project } => {
                    docker::compose_action_command(Action::Start, &project)?
                }
                ComposeCmd::Stop { project } => {
                    docker::compose_action_command(Action::Stop, &project)?
                }
                ComposeCmd::Restart { project } => {
                    docker::compose_action_command(Action::Restart, &project)?
                }
            };
            let out = session.exec(&cmd).await?;
            // compose reports progress on stderr
            eprint!("{}", out.stderr_str());
            print!("{}", out.stdout_str());
            if !out.success() {
                bail!("`{cmd}` failed");
            }
        }
    }
    Ok(())
}

async fn sftp_cmd(session: &SshSession, action: SftpCmd) -> Result<()> {
    let client = session.sftp().await?;
    match action {
        SftpCmd::Ls { path } => {
            let path = path.unwrap_or_else(|| ".".into());
            for e in sftp::list(&client, &path).await? {
                let when = e
                    .modified
                    .and_then(|t| chrono::DateTime::from_timestamp(t as i64, 0))
                    .map(|d| {
                        d.with_timezone(&chrono::Local)
                            .format("%Y-%m-%d %H:%M")
                            .to_string()
                    })
                    .unwrap_or_default();
                println!(
                    "{}{} {:>10} {}  {}{}",
                    e.kind.marker(),
                    e.mode
                        .map(sftp::mode_string)
                        .unwrap_or_else(|| "?????????".into()),
                    monitor::human_bytes(e.size as f64),
                    when,
                    e.name,
                    if e.kind == sftp::EntryKind::Dir {
                        "/"
                    } else {
                        ""
                    }
                );
            }
        }
        SftpCmd::Get { remote, local } => {
            let local = local
                .unwrap_or_else(|| PathBuf::from(remote.rsplit('/').next().unwrap_or("download")));
            let n = sftp::download(&client, &session.label, &remote, &local, |n| {
                eprint!("\r{} ", monitor::human_bytes(n as f64))
            })
            .await?;
            eprintln!(
                "\rDownloaded {} to {}",
                monitor::human_bytes(n as f64),
                local.display()
            );
        }
        SftpCmd::Put { local, remote } => {
            let remote = remote.unwrap_or_else(|| {
                local
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
            let n = sftp::upload(&client, &local, &remote, |n| {
                eprint!("\r{} ", monitor::human_bytes(n as f64))
            })
            .await?;
            eprintln!("\rUploaded {} to {remote}", monitor::human_bytes(n as f64));
        }
        SftpCmd::Mv { from, to } => {
            sftp::rename(&client, &from, &to).await?;
            println!("Renamed {from} to {to}.");
        }
        SftpCmd::Chmod { mode, path } => {
            let mode = sftp::parse_mode(&mode)?;
            sftp::chmod(&client, &path, mode).await?;
            println!("{} {path}", sftp::mode_string(mode));
        }
        SftpCmd::Rm {
            path,
            recursive,
            yes,
        } => {
            let folder = client
                .symlink_metadata(path.trim_end_matches('/'))
                .await
                .with_context(|| format!("opening {path}"))?
                .is_dir();
            if folder && !recursive {
                bail!("{path} is a folder; add -r to delete it and everything in it");
            }
            if folder && !yes {
                let all = sftp::measure_remote(&client, &path).await?;
                let question = format!(
                    "Delete {path} with {} files ({}) (yes/no)? ",
                    all.files + all.skipped,
                    monitor::human_bytes(all.bytes as f64)
                );
                if !confirm(&question, true) {
                    bail!("not deleted");
                }
            }
            sftp::remove(&client, &path).await?;
            println!("Deleted {path}.");
        }
        SftpCmd::Mkdir { path } => {
            client
                .create_dir(&path)
                .await
                .with_context(|| format!("creating {path}"))?;
            println!("Created {path}.");
        }
    }
    Ok(())
}

fn default_key_path(name: Option<&str>) -> Result<PathBuf> {
    Ok(paths::ssh_dir()
        .context("no home directory")?
        .join(name.unwrap_or("id_ed25519_termirustin")))
}

async fn key_cmd(store: &mut Store, action: KeyCmd) -> Result<()> {
    match action {
        KeyCmd::Gen { name, comment } => {
            let path = default_key_path(name.as_deref())?;
            let comment = comment.unwrap_or_else(|| {
                format!("{}@termirustin", termirustin_core::profile::default_user())
            });
            let public = keys::generate_ed25519(&path, &comment)?;
            println!(
                "Private key: {}\nPublic key:  {}\n\n{public}",
                path.display(),
                keys::public_path(&path).display()
            );
            Ok(())
        }
        KeyCmd::Install { target, key } => {
            let path = match key {
                Some(k) => paths::expand_tilde(&k.to_string_lossy()),
                None => default_key_path(None)?,
            };
            if !path.exists() {
                println!("Generating a new Ed25519 key at {}", path.display());
                keys::generate_ed25519(
                    &path,
                    &format!("{}@termirustin", termirustin_core::profile::default_user()),
                )?;
            }
            let public = keys::read_public(&keys::public_path(&path))?;
            let conn = store.resolve(&target)?;
            let session = connect(store, &conn).await?;
            keys::install(&session, &public).await?;
            let _ = session.close().await;
            println!(
                "Installed {} on {}.",
                keys::public_path(&path).display(),
                conn.destination()
            );

            // Check that the key works on its own before relying on it.
            let mut test = conn.clone();
            test.identity_file = Some(path.clone());
            let opts = ConnectOptions {
                use_agent: false,
                ..Default::default()
            };
            match SshSession::connect(
                &test,
                store,
                &opts,
                Arc::new(termirustin_core::ssh::NoPrompt),
            )
            .await
            {
                Ok(s) => {
                    let _ = s.close().await;
                    println!("✓ Key login works.");
                    if let Some(saved) = store.get_mut(&conn.name) {
                        saved.identity_file = Some(path);
                        store.save()?;
                        println!("Profile '{}' now uses this key.", conn.name);
                    }
                    println!(
                        "Once you have confirmed key login, you can disable password login on the server \
                              (PasswordAuthentication no in sshd_config)."
                    );
                }
                Err(e) => println!("⚠ The key was installed but logging in with it failed: {e:#}"),
            }
            Ok(())
        }
    }
}

async fn ai_cmd(store: &Store, action: AiCmd) -> Result<()> {
    use termirustin_core::providers;
    match action {
        AiCmd::Providers => {
            let chosen = providers::load_settings().provider;
            let active = providers::resolve().ok().map(|p| p.id);
            println!(
                "assistant provider: {chosen}{}",
                match (chosen.as_str(), active) {
                    ("auto", Some(id)) => format!(" (now {id})"),
                    _ => String::new(),
                }
            );
            for st in tokio::task::spawn_blocking(providers::status_all).await? {
                let state = if !st.installed && !st.signed_in {
                    format!("not installed — {}", st.install)
                } else if st.signed_in {
                    format!(
                        "signed in{}",
                        st.account.map(|a| format!(" ({a})")).unwrap_or_default()
                    )
                } else {
                    format!("not signed in — termirustin ai login {}", st.id)
                };
                let mark = if active == Some(st.id) { "*" } else { " " };
                println!("{mark} {:<12} {:<12} {state}", st.id, st.name);
            }
            return Ok(());
        }
        AiCmd::Login { provider, device } => {
            let p = providers::find(&provider)?;
            println!("Signing in to {} with `{}`…", p.name, p.bin);
            let status = providers::login_interactive(&provider, device)?;
            if !status.success() {
                bail!("{} sign-in did not finish ({status})", p.name);
            }
            let st = tokio::task::spawn_blocking(move || providers::status(p)).await?;
            if st.signed_in {
                println!(
                    "Signed in to {}{}",
                    p.name,
                    st.account.map(|a| format!(" ({a})")).unwrap_or_default()
                );
            } else {
                println!("{} does not report a sign-in yet.", p.name);
            }
            return Ok(());
        }
        AiCmd::Logout { provider } => {
            let text = providers::logout(&provider)?;
            println!(
                "{}",
                if text.is_empty() {
                    "Signed out."
                } else {
                    &text
                }
            );
            return Ok(());
        }
        AiCmd::Use { provider } => {
            providers::set_provider(&provider)?;
            println!("The assistant now uses {provider}.");
            return Ok(());
        }
        _ => {}
    }
    let assistant = tokio::task::spawn_blocking(ai::Assistant::configured).await??;
    match action {
        AiCmd::Providers | AiCmd::Login { .. } | AiCmd::Logout { .. } | AiCmd::Use { .. } => {
            unreachable!()
        }
        AiCmd::Suggest { request, on } => {
            let request = request.join(" ");
            if request.trim().is_empty() {
                bail!(
                    "say what you want to do, e.g. `termirustin ai suggest find files over 1 GB in /var`"
                );
            }
            let mut ctx = ai::AiContext::default();
            let session = match &on {
                Some(target) => {
                    let conn = store.resolve(target)?;
                    let s = connect(store, &conn).await?;
                    // Tell the model what it is targeting.
                    let info = s.exec(&keys::posix("uname -sr; (. /etc/os-release 2>/dev/null && echo $PRETTY_NAME); echo $SHELL")).await?;
                    ctx.system = Some(
                        info.stdout_str()
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" "),
                    );
                    Some(s)
                }
                None => {
                    ctx.system = Some(format!(
                        "{} ({})",
                        std::env::consts::OS,
                        std::env::var("SHELL").unwrap_or_default()
                    ));
                    ctx.cwd = std::env::current_dir()
                        .ok()
                        .map(|p| p.display().to_string());
                    None
                }
            };
            let cmd = assistant.suggest_command(&request, &ctx).await?;
            println!("{cmd}");
            let runnable: String = cmd
                .lines()
                .filter(|l| !l.trim_start().starts_with('#'))
                .collect::<Vec<_>>()
                .join("\n");
            if let Some(session) = session {
                if runnable.trim().is_empty() {
                    return Ok(());
                }
                let warn = if ai::is_dangerous(&cmd) {
                    " It was flagged as DESTRUCTIVE."
                } else {
                    ""
                };
                if confirm(
                    &format!("Run this on {}?{warn} Type yes to run: ", session.label),
                    true,
                ) {
                    let out = session.exec(&runnable).await?;
                    print!("{}", out.stdout_str());
                    eprint!("{}", out.stderr_str());
                }
            }
            Ok(())
        }
        AiCmd::Explain { text } => {
            let mut text = text.join(" ");
            if text.trim().is_empty() {
                std::io::stdin().read_to_string(&mut text)?;
            }
            if text.trim().is_empty() {
                bail!(
                    "give the error text as arguments or pipe it in: `cmd 2>&1 | termirustin ai explain`"
                );
            }
            let ctx = ai::AiContext {
                system: Some(std::env::consts::OS.into()),
                cwd: None,
            };
            println!("{}", assistant.explain(&text, &ctx).await?);
            Ok(())
        }
    }
}

/// A passphrase from `TERMIRUSTIN_PASSPHRASE`, or typed at the terminal.
fn passphrase(prompt: &str, confirm_new: bool) -> Result<zeroize::Zeroizing<String>> {
    if let Ok(p) = std::env::var("TERMIRUSTIN_PASSPHRASE")
        && !p.is_empty()
    {
        if confirm_new && p.chars().count() < 8 {
            bail!("use a passphrase of at least 8 characters");
        }
        return Ok(p.into());
    }
    let first = zeroize::Zeroizing::new(rpassword::prompt_password(prompt)?);
    if first.is_empty() {
        bail!("no passphrase given");
    }
    if confirm_new {
        if first.chars().count() < 8 {
            bail!("use a passphrase of at least 8 characters");
        }
        let again = zeroize::Zeroizing::new(rpassword::prompt_password("Repeat passphrase: ")?);
        if *again != *first {
            bail!("passphrases do not match");
        }
    }
    Ok(first)
}

fn load_vault() -> Result<Option<crypto::Vault>> {
    crypto::Vault::load(&crypto::Vault::default_path()?)
}

fn unlock_vault() -> Result<x25519_dalek::StaticSecret> {
    let vault = load_vault()?.context("no recording vault; create one with `rec vault init`")?;
    vault.unlock(&passphrase("Recording vault passphrase: ", false)?)
}

/// Start a recording, encrypted when a vault exists. Returns whether it is.
pub fn start_recording(name: &str, cols: u16, rows: u16) -> Result<(recording::Recorder, bool)> {
    let vault = load_vault()?;
    let path = recording::new_recording_path(&paths::recordings_dir()?, name, vault.is_some());
    let public = vault.as_ref().map(|v| v.public_key()).transpose()?;
    let rec = recording::Recorder::create(&path, cols, rows, name, public.as_ref())?;
    Ok((rec, public.is_some()))
}

fn rec_cmd(action: RecCmd) -> Result<()> {
    let dir = paths::recordings_dir()?;
    match action {
        RecCmd::List => {
            let files = recording::list(&dir);
            if files.is_empty() {
                println!(
                    "No recordings in {}. Record with `termirustin connect NAME --record`.",
                    dir.display()
                );
            }
            for f in files {
                let size = std::fs::metadata(&f).map(|m| m.len()).unwrap_or(0);
                let lock = if recording::is_encrypted(&f) {
                    "encrypted"
                } else {
                    "plain"
                };
                println!(
                    "{:>10}  {:<9}  {}",
                    monitor::human_bytes(size as f64),
                    lock,
                    f.display()
                );
            }
        }
        RecCmd::Play {
            file,
            speed,
            max_idle,
        } => {
            let file = if file.exists() { file } else { dir.join(file) };
            let secret = if recording::is_encrypted(&file) {
                Some(unlock_vault()?)
            } else {
                None
            };
            let cast = recording::load(&file, secret.as_ref())?;
            recording::play(&cast, &mut std::io::stdout(), speed, max_idle)?;
            println!();
        }
        RecCmd::Search { query } => {
            let any_encrypted = recording::list(&dir)
                .iter()
                .any(|f| recording::is_encrypted(f));
            let secret = if any_encrypted {
                Some(unlock_vault()?)
            } else {
                None
            };
            let result = recording::search(&dir, &query, secret.as_ref())?;
            if result.hits.is_empty() {
                println!("No matches.");
            }
            for h in result.hits {
                println!(
                    "{} @ {:>7.1}s  {}",
                    h.file.file_name().unwrap_or_default().to_string_lossy(),
                    h.time,
                    h.line
                );
            }
        }
        RecCmd::Vault { action } => {
            let path = crypto::Vault::default_path()?;
            match action {
                VaultCmd::Init => {
                    if path.exists() {
                        bail!("a vault already exists at {}", path.display());
                    }
                    eprintln!(
                        "Choose a passphrase. It is needed to replay or search recordings, and cannot be recovered."
                    );
                    let pass = passphrase("New vault passphrase: ", true)?;
                    crypto::Vault::create(&pass)?.save(&path)?;
                    println!("Vault created at {}.", path.display());
                    println!(
                        "New recordings are encrypted. Encrypt older ones with `rec encrypt`."
                    );
                }
                VaultCmd::Status => match load_vault()? {
                    Some(v) => {
                        let files = recording::list(&dir);
                        let enc = files.iter().filter(|f| recording::is_encrypted(f)).count();
                        println!(
                            "Vault: {} (created {})",
                            path.display(),
                            v.created
                                .with_timezone(&chrono::Local)
                                .format("%Y-%m-%d %H:%M")
                        );
                        println!("Recordings: {enc} encrypted, {} plain", files.len() - enc);
                    }
                    None => println!("No vault: recordings are stored unencrypted."),
                },
            }
        }
        RecCmd::Encrypt => {
            let vault =
                load_vault()?.context("no recording vault; create one with `rec vault init`")?;
            let public = vault.public_key()?;
            let mut n = 0;
            for f in recording::list(&dir) {
                if !recording::is_encrypted(&f) {
                    let out = recording::encrypt_file(&f, &public)?;
                    println!("{} -> {}", f.display(), out.display());
                    n += 1;
                }
            }
            println!("Encrypted {n} recording(s).");
        }
        RecCmd::Export { file, out } => {
            let file = if file.exists() { file } else { dir.join(file) };
            let secret = if recording::is_encrypted(&file) {
                Some(unlock_vault()?)
            } else {
                None
            };
            recording::export_plain(&file, secret.as_ref(), &out)?;
            println!("Wrote {} (unencrypted).", out.display());
        }
    }
    Ok(())
}

fn sync_cmd(store: &mut Store, action: SyncCmd) -> Result<()> {
    match action {
        SyncCmd::Export { path, no_keys } => {
            let path = sync::resolve_path(&path);
            let snippets = Snippets::load_default()?;
            let bundle = sync::build(store, &snippets, !no_keys)?;
            let pass = passphrase("Sync passphrase: ", !path.exists())?;
            // Replacing an existing file: the passphrase must open it, so the
            // devices sharing the folder keep one passphrase.
            if path.exists() {
                sync::open(&std::fs::read(&path)?, &pass).with_context(|| {
                    format!(
                        "the passphrase does not open the existing {}; use the same passphrase, or delete that file to start over",
                        path.display()
                    )
                })?;
            }
            sync::write(&path, &sync::seal(&bundle, &pass)?)?;
            println!(
                "Wrote {}: {} connection(s), {} snippet(s), {} key(s).",
                path.display(),
                bundle.connections.len(),
                bundle.snippets.len(),
                bundle.keys.len()
            );
        }
        SyncCmd::Import { path, dry_run } => {
            let path = sync::resolve_path(&path);
            let data =
                std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
            let bundle = sync::open(&data, &passphrase("Sync passphrase: ", false)?)?;
            println!(
                "Sync file from {} at {}.",
                bundle.device,
                bundle
                    .created
                    .with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M")
            );
            let ssh_dir = paths::ssh_dir().context("no home directory")?;
            let mut snippets = Snippets::load_default()?;
            if dry_run {
                let mut scratch_store = store.clone();
                let mut scratch_snips = snippets.clone();
                let scratch = std::env::temp_dir().join(format!(
                    "termirustin-dry-run-{}",
                    crypto::to_hex(&crypto::random::<8>())
                ));
                // Keys are "written" to a throwaway directory; copy the real
                // ones in so conflicts are reported correctly.
                std::fs::create_dir_all(&scratch)?;
                for k in &bundle.keys {
                    let real = ssh_dir.join(&k.file_name);
                    if real.exists() {
                        let _ = std::fs::copy(&real, scratch.join(&k.file_name));
                    }
                }
                let report = sync::merge(bundle, &mut scratch_store, &mut scratch_snips, &scratch);
                let _ = std::fs::remove_dir_all(&scratch);
                print_sync_report(&report?, true);
            } else {
                std::fs::create_dir_all(&ssh_dir)?;
                let report = sync::merge(bundle, store, &mut snippets, &ssh_dir)?;
                store.save()?;
                snippets.save()?;
                print_sync_report(&report, false);
            }
        }
    }
    Ok(())
}

fn print_sync_report(r: &sync::Report, dry_run: bool) {
    let would = if dry_run { "would be " } else { "" };
    println!(
        "Connections: {} {would}added, {} {would}updated, {} unchanged.",
        r.added.len(),
        r.updated.len(),
        r.unchanged
    );
    for n in &r.added {
        println!("  + {n}");
    }
    for n in &r.updated {
        println!("  ~ {n}");
    }
    println!("Snippets: {} {would}merged.", r.snippets);
    if !dry_run {
        for k in &r.keys_written {
            println!("Key written: {}", k.display());
        }
        for (name, p) in &r.keys_renamed {
            println!(
                "Key {name} differs from your local one; the synced key is at {}.",
                p.display()
            );
        }
    } else {
        println!(
            "Keys: {} new, {} conflicting with local keys.",
            r.keys_written.len(),
            r.keys_renamed.len()
        );
    }
}

fn skill_cmd(action: SkillCmd) -> Result<()> {
    use termirustin_core::skills::{self, State};
    match action {
        SkillCmd::List => {
            for s in skills::catalog() {
                let (files, bytes) = skills::size(&s);
                println!("{} — {} by {} ({})", s.id, s.name, s.publisher, s.license);
                println!("  {}", s.summary);
                println!("  source {} @ {}", s.source, &s.commit[..7]);
                println!(
                    "  {files} files, {} KiB; needs {}",
                    bytes / 1024,
                    s.needs.join(", ")
                );
                for st in skills::status(&s)? {
                    let state = match st.state {
                        State::Installed => "installed",
                        State::Different => "different copy present",
                        State::NotInstalled if st.detected => "not installed",
                        State::NotInstalled => "not installed (agent not set up)",
                    };
                    println!("  {:<16} {:<34} {}", st.name, state, st.path.display());
                }
                println!("  try: {}", s.examples.join(" | "));
            }
            for (tool, v) in skills::tool_versions() {
                println!("{tool}: {}", v.unwrap_or_else(|| "not found".into()));
            }
            Ok(())
        }
        SkillCmd::Install {
            skill,
            agents,
            replace,
        } => {
            let s = skills::find(&skill)?;
            let agents = if agents.is_empty() {
                let found: Vec<String> = skills::status(&s)?
                    .into_iter()
                    .filter(|st| st.detected)
                    .map(|st| st.harness.to_string())
                    .collect();
                if found.is_empty() {
                    bail!(
                        "no coding agent found on this computer; name one with --for (e.g. --for claude-code)"
                    );
                }
                found
            } else {
                agents
            };
            for a in &agents {
                let path = skills::install(&s, a, replace)?;
                println!(
                    "Installed {} for {}: {}",
                    s.id,
                    skills::harness(a)?.name,
                    path.display()
                );
            }
            println!(
                "Start a new agent session to load it. Try: \"{}\"",
                s.examples[0]
            );
            for (tool, v) in skills::tool_versions() {
                if v.is_none() {
                    eprintln!("note: the skill's scripts need {tool}, which was not found");
                }
            }
            Ok(())
        }
        SkillCmd::Remove { skill, agents } => {
            let s = skills::find(&skill)?;
            for a in &agents {
                let path = skills::uninstall(&s, a)?;
                println!("Removed {}", path.display());
            }
            Ok(())
        }
        SkillCmd::License { skill } => {
            print!("{}", skills::find(&skill)?.license_text);
            Ok(())
        }
    }
}

async fn agent_cmd(store: &mut Store, action: AgentCmd) -> Result<()> {
    match action {
        AgentCmd::Skill { action } => skill_cmd(action),
        AgentCmd::Serve { read_only } => bridge::Bridge::new(read_only)?.serve_stdio().await,
        AgentCmd::Allow { name } | AgentCmd::Revoke { name } if store.get(&name).is_none() => {
            bail!("no connection named '{name}'")
        }
        AgentCmd::Allow { name } => {
            store.get_mut(&name).unwrap().agent_allowed = true;
            store.save()?;
            println!(
                "AI agents may now use '{name}'. Every action is logged: `termirustin agent log -f`."
            );
            Ok(())
        }
        AgentCmd::Revoke { name } => {
            store.get_mut(&name).unwrap().agent_allowed = false;
            store.save()?;
            println!("AI agents can no longer use '{name}' (takes effect on their next call).");
            Ok(())
        }
        AgentCmd::Access { name, level } => {
            let c = store
                .get_mut(&name)
                .with_context(|| format!("no connection named '{name}'"))?;
            c.agent_access = match level.as_str() {
                "ask" => AgentAccess::Ask,
                "read-only" => AgentAccess::ReadOnly,
                _ => AgentAccess::Full,
            };
            let allowed = c.agent_allowed;
            store.save()?;
            println!("Agent access to '{name}': {level}.");
            if !allowed {
                println!("Agents may not use it yet: termirustin agent allow {name}");
            }
            Ok(())
        }
        AgentCmd::Approve { agent } => {
            let mut reg = agents::Registry::load_default()?;
            reg.approve(&agent);
            reg.save()?;
            println!("Agent '{agent}' approved. It can use the connections you allowed.");
            Ok(())
        }
        AgentCmd::Deny { agent } => {
            let mut reg = agents::Registry::load_default()?;
            let was = reg.revoke(&agent);
            reg.pending.retain(|p| p.name != agent);
            reg.save()?;
            println!(
                "{}",
                if was {
                    format!("Agent '{agent}' is no longer approved.")
                } else {
                    format!("Agent '{agent}' was not approved.")
                }
            );
            Ok(())
        }
        AgentCmd::Status => {
            let reg = agents::Registry::load_default()?;
            if reg.approved.is_empty() {
                println!("No agent approved yet.");
            } else {
                println!("Approved agents:");
                for a in &reg.approved {
                    println!(
                        "  {:<20} since {}",
                        a.name,
                        &a.approved_at[..19.min(a.approved_at.len())]
                    );
                }
            }
            for p in &reg.pending {
                println!(
                    "  waiting: {:<11} asked {} — approve with `termirustin agent approve {}`",
                    p.name,
                    &p.first_seen[..19.min(p.first_seen.len())],
                    p.name
                );
            }
            println!();
            let allowed: Vec<_> = store
                .connections
                .iter()
                .filter(|c| c.agent_allowed)
                .collect();
            if allowed.is_empty() {
                println!(
                    "No connection is open to agents. Allow one with `termirustin agent allow NAME`."
                );
            } else {
                println!("Connections agents may use:");
                for c in allowed {
                    println!("  {:<20} {}", c.name, c.destination());
                }
            }
            let exe = std::env::current_exe()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| "termirustin".into());
            println!(
                "\nAdd the bridge to Claude Code:\n  claude mcp add termirustin -- {exe} agent serve"
            );
            println!(
                "Read-only variant (no run_command):\n  claude mcp add termirustin -- {exe} agent serve --read-only"
            );
            println!("\nAudit log: {}", paths::agent_audit_log()?.display());
            Ok(())
        }
        AgentCmd::Log { lines, follow } => {
            let path = paths::agent_audit_log()?;
            let mut shown = 0usize;
            loop {
                let all = audit::tail(&path, usize::MAX)?;
                let start = if shown == 0 {
                    all.len().saturating_sub(lines)
                } else {
                    shown
                };
                for e in all.iter().skip(start) {
                    let detail = e
                        .arguments
                        .get("command")
                        .or_else(|| e.arguments.get("path"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    println!(
                        "{}  {:<14} {:<18} {:<14} {}  {}",
                        &e.time[..19.min(e.time.len())],
                        e.agent,
                        e.tool,
                        e.connection.as_deref().unwrap_or("-"),
                        e.outcome,
                        detail
                    );
                }
                shown = all.len();
                if !follow {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            Ok(())
        }
    }
}

async fn snip_cmd(store: &Store, action: SnipCmd) -> Result<()> {
    let mut snips = Snippets::load_default()?;
    match action {
        SnipCmd::Add {
            name,
            command,
            description,
            tags,
        } => {
            snips.add(Snippet {
                name: name.clone(),
                command,
                description,
                tags,
            })?;
            snips.save()?;
            println!("Saved snippet '{name}'.");
        }
        SnipCmd::List { query } => {
            let list = snips.search(query.as_deref().unwrap_or(""));
            if list.is_empty() {
                println!("No snippets. Save one with `termirustin snip add NAME 'COMMAND'`.");
            }
            for s in list {
                println!("{:<20} {}", s.name, s.command);
                if let Some(d) = &s.description {
                    println!("{:<20} └ {d}", "");
                }
            }
        }
        SnipCmd::Remove { name } => {
            snips
                .remove(&name)
                .with_context(|| format!("no snippet named '{name}'"))?;
            snips.save()?;
            println!("Removed snippet '{name}'.");
        }
        SnipCmd::Run { name, target, vars } => {
            let snip = snips
                .get(&name)
                .with_context(|| format!("no snippet named '{name}'"))?;
            let vars: Vec<(String, String)> = vars
                .iter()
                .map(|kv| {
                    kv.split_once('=')
                        .map(|(k, v)| (k.to_string(), v.to_string()))
                        .with_context(|| format!("'{kv}' is not KEY=VALUE"))
                })
                .collect::<Result<_>>()?;
            let command = snippets::render(&snip.command, &vars)?;
            let conn = store.resolve(&target)?;
            let session = connect(store, &conn).await?;
            eprintln!("$ {command}");
            if let Ok(h) = History::for_connection(&conn.name) {
                let _ = h.push(&command);
            }
            let out = session.exec(&command).await?;
            use std::io::Write;
            std::io::stdout().write_all(&out.stdout)?;
            std::io::stderr().write_all(&out.stderr)?;
            if let Some(code) = out.exit_status.filter(|c| *c != 0) {
                std::process::exit(code as i32);
            }
        }
    }
    Ok(())
}

async fn quota_cmd(store: &mut Store, action: QuotaCmd) -> Result<()> {
    match action {
        QuotaCmd::Set {
            name,
            limit_gb,
            reset_day,
            outbound_only,
        } => {
            if !(1..=31).contains(&reset_day) || limit_gb <= 0.0 {
                bail!("reset day must be 1-31 and the limit positive");
            }
            let c = store
                .get_mut(&name)
                .with_context(|| format!("no connection named '{name}'"))?;
            c.traffic_quota = Some(traffic::QuotaConfig {
                limit_gb,
                reset_day,
                counted: if outbound_only {
                    traffic::Counted::Outbound
                } else {
                    traffic::Counted::Both
                },
            });
            store.save()?;
            println!("Quota for '{name}': {limit_gb} GB per month, resets on day {reset_day}.");
            Ok(())
        }
        QuotaCmd::Clear { name } => {
            store
                .get_mut(&name)
                .with_context(|| format!("no connection named '{name}'"))?
                .traffic_quota = None;
            store.save()?;
            println!("Quota for '{name}' removed.");
            Ok(())
        }
        QuotaCmd::Show { target } => {
            let conn = store.resolve(&target)?;
            let cfg = conn.traffic_quota.clone().with_context(|| {
                format!(
                    "no quota set for '{}'; use `termirustin quota set`",
                    conn.name
                )
            })?;
            let session = connect(store, &conn).await?;
            let st = quota_status(&session, &cfg).await?;
            print_quota(&st);
            Ok(())
        }
    }
}

/// Read vnstat on the server and compute the quota status.
pub async fn quota_status(
    session: &SshSession,
    cfg: &traffic::QuotaConfig,
) -> Result<traffic::QuotaStatus> {
    traffic::fetch_status(session, cfg).await
}

fn print_quota(st: &traffic::QuotaStatus) {
    let gb = |b: u64| b as f64 / 1e9;
    println!(
        "Used {:.2} GB of {:.0} GB ({:.1}%) since {} (↓ {:.2} GB, ↑ {:.2} GB)",
        gb(st.used_bytes),
        gb(st.limit_bytes),
        st.percent,
        st.period_start,
        gb(st.rx_bytes),
        gb(st.tx_bytes)
    );
    println!(
        "Resets on {}. At the current rate: {:.1} GB by then.",
        st.next_reset,
        gb(st.projected_bytes)
    );
    if st.projected_bytes > st.limit_bytes {
        println!("⚠ On track to exceed the quota.");
    }
}

fn net_targets(store: &Store, names: &[String]) -> Result<Vec<Connection>> {
    if names.is_empty() {
        let list: Vec<Connection> = store
            .connections
            .iter()
            .filter(|c| c.netcheck)
            .cloned()
            .collect();
        if list.is_empty() {
            bail!(
                "no connection has network checks enabled; name one, or run `termirustin net enable NAME`"
            );
        }
        return Ok(list);
    }
    names.iter().map(|n| store.resolve(n)).collect()
}

async fn net_check_one(
    store: &Store,
    conn: &Connection,
    opts: &netcheck::Options,
    interactive: bool,
) -> netcheck::CheckResult {
    let session = if interactive {
        connect(store, conn).await
    } else {
        // Unattended: never prompt, and only trust known hosts.
        let o = ConnectOptions {
            host_key_policy: HostKeyPolicy::Strict,
            ..Default::default()
        };
        SshSession::connect(conn, store, &o, Arc::new(termirustin_core::ssh::NoPrompt)).await
    };
    match session {
        Ok(s) => {
            let r = netcheck::run(&s, &conn.name, &conn.host, opts).await;
            let _ = s.close().await;
            r
        }
        Err(e) => netcheck::CheckResult {
            time: chrono::Local::now(),
            connection: conn.name.clone(),
            errors: vec![format!("connect: {e:#}")],
            ..Default::default()
        },
    }
}

fn print_net(r: &netcheck::CheckResult, cmp: &[netcheck::Comparison]) {
    let fmt = |metric: &str, v: Option<f64>, unit: &str| -> String {
        let Some(v) = v else { return "—".into() };
        match cmp.iter().find(|c| c.metric == metric) {
            Some(c) if c.degraded => format!("{v:.1}{unit} ⚠ (24h median {:.1})", c.median_24h),
            Some(c) => format!("{v:.1}{unit} (median {:.1})", c.median_24h),
            None => format!("{v:.1}{unit}"),
        }
    };
    println!("{}  {}", r.connection, r.time.format("%Y-%m-%d %H:%M"));
    println!(
        "  SSH command RTT  {}  jitter {}",
        fmt("ssh_rtt_ms", r.ssh_rtt_ms, " ms"),
        r.jitter_ms.map_or("—".into(), |j| format!("{j:.1} ms"))
    );
    println!(
        "  Download         {}",
        fmt("down_mbps", r.down_mbps, " Mbit/s")
    );
    println!(
        "  Upload           {}",
        fmt("up_mbps", r.up_mbps, " Mbit/s")
    );
    if let Some(p) = &r.local_ping {
        println!(
            "  Ping from here   loss {}  avg {}",
            fmt("local_loss_percent", Some(p.loss_percent), "%"),
            p.avg_ms.map_or("—".into(), |a| format!("{a:.1} ms"))
        );
    }
    if let Some(p) = &r.remote_ping {
        println!(
            "  Server → {:<7} loss {}  avg {}",
            p.target,
            fmt("remote_loss_percent", Some(p.loss_percent), "%"),
            fmt("remote_ping_ms", p.avg_ms, " ms")
        );
    }
    for e in &r.errors {
        println!("  ! {e}");
    }
    if cmp.iter().any(|c| c.degraded) {
        println!("  ⚠ worse than the last 24 hours");
    }
}

async fn net_cmd(store: &mut Store, action: NetCmd) -> Result<()> {
    let results = netcheck::Store::default_location()?;
    match action {
        NetCmd::Enable { name } | NetCmd::Disable { name } if store.get(&name).is_none() => {
            bail!("no connection named '{name}'")
        }
        NetCmd::Enable { name } => {
            store.get_mut(&name).unwrap().netcheck = true;
            store.save()?;
            println!(
                "Network checks enabled for '{name}'. Schedule them with `termirustin net watch --every 30m`."
            );
            Ok(())
        }
        NetCmd::Disable { name } => {
            store.get_mut(&name).unwrap().netcheck = false;
            store.save()?;
            println!("Network checks disabled for '{name}'.");
            Ok(())
        }
        NetCmd::Run { names, opts, json } => {
            let opts = opts.options();
            for conn in net_targets(store, &names)? {
                let r = net_check_one(store, &conn, &opts, true).await;
                let cmp = netcheck::compare(&r, &results.load(&conn.name));
                results.append(&r)?;
                if json {
                    println!(
                        "{}",
                        serde_json::to_string(
                            &serde_json::json!({ "result": r, "comparison": cmp })
                        )?
                    );
                } else {
                    print_net(&r, &cmp);
                }
            }
            Ok(())
        }
        NetCmd::History { name, hours } => {
            let since = chrono::Local::now() - chrono::Duration::hours(hours);
            let rows: Vec<_> = results
                .load(&name)
                .into_iter()
                .filter(|r| r.time >= since)
                .collect();
            if rows.is_empty() {
                println!("No results for '{name}' in the last {hours} h.");
                return Ok(());
            }
            println!(
                "{:<12} {:>9} {:>11} {:>11} {:>8} {:>9}",
                "time", "rtt ms", "down Mbit/s", "up Mbit/s", "loss %", "srv loss"
            );
            let opt = |v: Option<f64>| v.map_or("—".to_string(), |v| format!("{v:.1}"));
            for r in &rows {
                println!(
                    "{:<12} {:>9} {:>11} {:>11} {:>8} {:>9}{}",
                    r.time.format("%m-%d %H:%M"),
                    opt(r.ssh_rtt_ms),
                    opt(r.down_mbps),
                    opt(r.up_mbps),
                    opt(r.local_ping.as_ref().map(|p| p.loss_percent)),
                    opt(r.remote_ping.as_ref().map(|p| p.loss_percent)),
                    if r.errors.is_empty() { "" } else { "  !" }
                );
            }
            let med = |f: fn(&netcheck::CheckResult) -> Option<f64>| {
                let v: Vec<f64> = rows.iter().filter_map(f).collect();
                if v.is_empty() {
                    "—".to_string()
                } else {
                    format!("{:.1}", netcheck::median(&v))
                }
            };
            println!(
                "{:<12} {:>9} {:>11} {:>11}",
                "median",
                med(|r| r.ssh_rtt_ms),
                med(|r| r.down_mbps),
                med(|r| r.up_mbps)
            );
            Ok(())
        }
        NetCmd::Watch { every, names, opts } => {
            let interval = netcheck::parse_interval(&every)?;
            let opts = opts.options();
            eprintln!("Checking every {every}. Stop with Ctrl-C.");
            loop {
                // Re-read the profiles each round so enable/disable takes effect.
                let current = Store::load_default()?;
                for conn in net_targets(&current, &names)? {
                    let r = net_check_one(&current, &conn, &opts, false).await;
                    let cmp = netcheck::compare(&r, &results.load(&conn.name));
                    results.append(&r)?;
                    print_net(&r, &cmp);
                }
                tokio::time::sleep(interval).await;
            }
        }
    }
}
