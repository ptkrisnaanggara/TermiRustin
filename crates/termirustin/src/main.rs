//! TermiRustin — a cross-platform SSH workspace for the terminal.

mod bridge;
mod monitor_ui;
mod prompt;
mod shell;
mod tui;

use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use termirustin_core::ssh::ConnectOptions;
use termirustin_core::{
    Connection, HostKeyPolicy, SshSession, Store, ai, audit, authlog, docker, keys, monitor, paths,
    recording, sftp, sshconfig,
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

#[derive(Subcommand)]
enum Cmd {
    /// Open the connection manager (the default when no command is given).
    Ui,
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
    },
    /// Delete a saved connection.
    #[command(alias = "rm")]
    Remove { name: String },
    /// Toggle a connection's favorite mark.
    Fav { name: String },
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
    /// Run one command and print its output.
    Exec {
        target: String,
        #[arg(trailing_var_arg = true, required = true)]
        command: Vec<String>,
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
    /// Read-only SSH security audit of the server's auth log.
    Audit {
        target: String,
        /// Failed logins that make an address suspicious.
        #[arg(long, default_value_t = 5)]
        threshold: u32,
        #[arg(long)]
        json: bool,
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
    /// Session recordings.
    Rec {
        #[command(subcommand)]
        action: RecCmd,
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
    Ls { path: Option<String> },
    /// Download a remote file.
    Get {
        remote: String,
        local: Option<PathBuf>,
    },
    /// Upload a local file.
    Put {
        local: PathBuf,
        remote: Option<String>,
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
    /// Stop agents from using a connection.
    Revoke { name: String },
    /// Show which connections agents may use, and how to configure an agent.
    Status,
    /// Show what agents did.
    Log {
        #[arg(short = 'n', default_value_t = 50)]
        lines: usize,
        /// Keep printing new entries.
        #[arg(short, long)]
        follow: bool,
    },
}

static ACCEPT_NEW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Connect interactively (prompts for host keys and passwords).
pub async fn connect(store: &Store, conn: &Connection) -> Result<SshSession> {
    let mut opts = ConnectOptions::default();
    if ACCEPT_NEW.load(std::sync::atomic::Ordering::Relaxed) {
        opts.host_key_policy = HostKeyPolicy::AcceptNew;
    }
    SshSession::connect(conn, store, &opts, Arc::new(TerminalPrompter)).await
}

#[tokio::main]
async fn main() {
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
            let summary = format!("Saved {} → {}", c.name, c.destination());
            store.add(c)?;
            store.save()?;
            println!("{summary}");
            Ok(())
        }

        Cmd::Remove { name } => {
            store
                .remove(&name)
                .with_context(|| format!("no connection named '{name}'"))?;
            store.save()?;
            println!("Removed {name}.");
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
                let path = recording::new_recording_path(&paths::recordings_dir()?, &conn.name);
                Some(recording::Recorder::create(&path, cols, rows, &conn.name)?)
            } else {
                None
            };
            let code = shell::interactive(&session, recorder).await?;
            let _ = session.close().await;
            if let Some(code) = code.filter(|c| *c != 0) {
                std::process::exit(code as i32);
            }
            Ok(())
        }

        Cmd::Exec { target, command } => {
            let conn = store.resolve(&target)?;
            let session = connect(&store, &conn).await?;
            let out = session.exec(&command.join(" ")).await?;
            use std::io::Write;
            std::io::stdout().write_all(&out.stdout)?;
            std::io::stderr().write_all(&out.stderr)?;
            let code = out.exit_status.unwrap_or(255);
            let _ = session.close().await;
            if code != 0 {
                std::process::exit(code as i32);
            }
            Ok(())
        }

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
                        "hostname": m.hostname, "cpu_percent": m.cpu_percent, "mem_percent": m.mem_percent,
                        "swap_percent": m.swap_percent, "disk_percent": m.disk_percent, "load": m.load,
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
            )
            .await;
            ratatui::restore();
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
        Cmd::Agent { action } => agent_cmd(&mut store, action).await,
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
    let out = session.exec(command).await?;
    if !out.success() {
        bail!("`{command}` failed: {}", out.stderr_str().trim());
    }
    Ok(out.stdout_str())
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
            let n = sftp::download(&client, &remote, &local, |n| {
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
    let assistant = ai::Assistant::from_env()?;
    match action {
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
                    let info = s.exec("uname -sr; (. /etc/os-release 2>/dev/null && echo $PRETTY_NAME); echo $SHELL").await?;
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

fn rec_cmd(action: RecCmd) -> Result<()> {
    let dir = paths::recordings_dir()?;
    match action {
        RecCmd::List => {
            let mut files: Vec<_> = std::fs::read_dir(&dir)
                .map(|it| {
                    it.filter_map(|e| e.ok())
                        .map(|e| e.path())
                        .filter(|p| p.extension().is_some_and(|x| x == "cast"))
                        .collect()
                })
                .unwrap_or_default();
            files.sort();
            if files.is_empty() {
                println!(
                    "No recordings in {}. Record with `termirustin connect NAME --record`.",
                    dir.display()
                );
            }
            for f in files {
                let size = std::fs::metadata(&f).map(|m| m.len()).unwrap_or(0);
                println!("{:>10}  {}", monitor::human_bytes(size as f64), f.display());
            }
        }
        RecCmd::Play {
            file,
            speed,
            max_idle,
        } => {
            let file = if file.exists() { file } else { dir.join(file) };
            let cast = recording::load(&file)?;
            recording::play(&cast, &mut std::io::stdout(), speed, max_idle)?;
            println!();
        }
        RecCmd::Search { query } => {
            let hits = recording::search(&dir, &query)?;
            if hits.is_empty() {
                println!("No matches.");
            }
            for h in hits {
                println!(
                    "{} @ {:>7.1}s  {}",
                    h.file.file_name().unwrap_or_default().to_string_lossy(),
                    h.time,
                    h.line
                );
            }
        }
    }
    Ok(())
}

async fn agent_cmd(store: &mut Store, action: AgentCmd) -> Result<()> {
    match action {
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
        AgentCmd::Status => {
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
