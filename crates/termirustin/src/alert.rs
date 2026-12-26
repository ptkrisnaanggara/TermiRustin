//! `termirustin alert`: warnings about CPU, memory and disk space.

use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use termirustin_core::alerts::{Alerts, Watch};
use termirustin_core::ssh::{Unattended, refused};
use termirustin_core::{Connection, SshSession, Store, monitor};

#[derive(Subcommand)]
pub enum AlertCmd {
    /// Warn from these percentages on (0: do not watch that one).
    Set {
        name: String,
        #[arg(long, value_parser = clap::value_parser!(u8).range(0..=100))]
        cpu: Option<u8>,
        #[arg(long, value_parser = clap::value_parser!(u8).range(0..=100))]
        memory: Option<u8>,
        /// Applies to every disk.
        #[arg(long, value_parser = clap::value_parser!(u8).range(0..=100))]
        disk: Option<u8>,
    },
    /// Stop warning about a connection.
    Off { name: String },
    #[command(alias = "ls")]
    List,
    /// Keep checking, and print what gets too full and what recovers. Never
    /// prompts: log in once before. Run it as a service.
    Watch {
        /// Without names: every connection with alerts.
        names: Vec<String>,
        /// Seconds between checks.
        #[arg(long, default_value_t = 60, value_parser = clap::value_parser!(u64).range(5..))]
        every: u64,
        /// Local command to run for each message; it finds the server in
        /// $TERMIRUSTIN_SERVER and the text in $TERMIRUSTIN_ALERT.
        #[arg(long)]
        exec: Option<String>,
    },
}

pub async fn command(store: &mut Store, action: AlertCmd) -> Result<()> {
    match action {
        AlertCmd::Set {
            name,
            cpu,
            memory,
            disk,
        } => {
            let c = store
                .get_mut(&name)
                .with_context(|| format!("no connection named '{name}'"))?;
            let mut a = c.alerts.clone().unwrap_or_default();
            for (value, slot) in [
                (cpu, &mut a.cpu),
                (memory, &mut a.memory),
                (disk, &mut a.disk),
            ] {
                if let Some(v) = value {
                    *slot = Some(v).filter(|v| *v > 0);
                }
            }
            println!("{name}: {}", describe(&a));
            c.alerts = Some(a);
            store.save()
        }
        AlertCmd::Off { name } => {
            store
                .get_mut(&name)
                .with_context(|| format!("no connection named '{name}'"))?
                .alerts = None;
            store.save()?;
            println!("No alerts for {name}.");
            Ok(())
        }
        AlertCmd::List => {
            for c in store.search("") {
                if let Some(a) = &c.alerts {
                    println!("{:<20} {}", c.name, describe(a));
                }
            }
            Ok(())
        }
        AlertCmd::Watch { names, every, exec } => {
            let mut conns = Vec::new();
            for n in &names {
                conns.push(
                    store
                        .get(n)
                        .cloned()
                        .with_context(|| format!("no connection named '{n}'"))?,
                );
            }
            if names.is_empty() {
                conns = store.search("").into_iter().cloned().collect();
                conns.retain(|c| c.alerts.is_some());
            }
            if conns.is_empty() {
                bail!("no connection has alerts; see `termirustin alert set --help`");
            }
            eprintln!("Watching {} servers every {every}s.", conns.len());
            let mut jobs = tokio::task::JoinSet::new();
            for c in conns {
                jobs.spawn(watch(
                    c,
                    store.clone(),
                    Duration::from_secs(every),
                    exec.clone(),
                ));
            }
            while jobs.join_next().await.is_some() {}
            bail!("no server left to watch")
        }
    }
}

fn describe(a: &Alerts) -> String {
    let part = |name: &str, v: Option<u8>| match v {
        Some(v) => format!("{name} ≥ {v}%"),
        None => format!("{name} not watched"),
    };
    [
        part("CPU", a.cpu),
        part("memory", a.memory),
        part("disks", a.disk),
    ]
    .join(", ")
}

async fn say(conn: &Connection, text: &str, exec: Option<&str>) {
    let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
    println!("{now}  {:<20} {text}", conn.name);
    let Some(command) = exec else { return };
    let (shell, flag) = if cfg!(windows) {
        ("cmd", "/C")
    } else {
        ("sh", "-c")
    };
    // Through the environment: a mount point's name is not part of the command.
    let done = tokio::process::Command::new(shell)
        .args([flag, command])
        .env("TERMIRUSTIN_SERVER", &conn.name)
        .env("TERMIRUSTIN_ALERT", text)
        .stdin(std::process::Stdio::null())
        .status()
        .await;
    if let Err(e) = done {
        eprintln!("could not run '{command}': {e}");
    }
}

async fn watch(conn: Connection, store: Store, every: Duration, exec: Option<String>) {
    let exec = exec.as_deref();
    let limits = conn.alerts.clone().unwrap_or_default();
    let mut state = Watch::default();
    let mut session: Option<SshSession> = None;
    let mut last: Option<(monitor::Snapshot, Instant)> = None;
    let mut down = false;
    loop {
        let check = async {
            let s = match session.take().filter(|s| !s.is_closed()) {
                Some(s) => s,
                None => {
                    let asks = std::sync::Arc::new(Unattended::default());
                    SshSession::connect(&conn, &store, &crate::options(), asks).await?
                }
            };
            let snap = tokio::time::timeout(Duration::from_secs(30), monitor::sample(&s))
                .await
                .context("no answer in 30 seconds")??;
            anyhow::Ok((s, snap))
        };
        match check.await {
            Ok((s, snap)) => {
                session = Some(s);
                if std::mem::take(&mut down) {
                    say(&conn, "is reachable again", exec).await;
                }
                // The first sample only has the average since boot.
                if let Some((prev, at)) = &last {
                    let secs = at.elapsed().as_secs_f64();
                    let m = monitor::Metrics::between(Some(prev), &snap, secs);
                    for alert in state.check(&limits, &m) {
                        say(&conn, &alert.to_string(), exec).await;
                    }
                }
                last = Some((snap, Instant::now()));
            }
            Err(e) => {
                if !std::mem::replace(&mut down, true) {
                    say(&conn, &format!("cannot be checked: {e:#}"), exec).await;
                }
                if refused(&e) {
                    return; // asking again would only repeat the failed login
                }
            }
        }
        tokio::time::sleep(every).await;
    }
}
