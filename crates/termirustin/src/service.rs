//! `termirustin service`: systemd services of a server.

use std::io::Write;

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use termirustin_core::services::{self, Action, Outcome};
use termirustin_core::{Prompter, SshSession, monitor};
use zeroize::Zeroizing;

use crate::prompt::{TerminalPrompter, confirm};

#[derive(Subcommand)]
pub enum ServiceCmd {
    /// List running and failed services.
    #[command(alias = "list")]
    Ls {
        /// Stopped ones too.
        #[arg(long)]
        all: bool,
        #[arg(long, conflicts_with = "all")]
        failed: bool,
    },
    /// Show a service's log.
    Logs {
        service: String,
        #[arg(short = 'n', long, default_value_t = 200)]
        tail: u32,
        /// Keep showing new lines, until Ctrl+C.
        #[arg(short, long)]
        follow: bool,
    },
    Start {
        service: String,
    },
    Stop {
        service: String,
        /// Do not ask, even if it may lock you out.
        #[arg(short, long)]
        yes: bool,
    },
    Restart {
        service: String,
        /// Do not ask, even if it may lock you out.
        #[arg(short, long)]
        yes: bool,
    },
    /// Start it at boot from now on.
    Enable {
        service: String,
    },
    /// Do not start it at boot any more.
    Disable {
        service: String,
        /// Do not ask, even if it may lock you out.
        #[arg(short, long)]
        yes: bool,
    },
}

pub async fn command(session: &SshSession, cmd: ServiceCmd) -> Result<()> {
    let (action, service, yes) = match cmd {
        ServiceCmd::Ls { all, failed } => return list(session, all, failed).await,
        ServiceCmd::Logs {
            service,
            tail,
            follow,
        } => {
            let command = services::logs_command(&service, tail, follow)?;
            let status = session
                .exec_stream(&command, |data, _| {
                    let mut out = std::io::stdout().lock();
                    out.write_all(data)?;
                    out.flush()
                })
                .await?;
            if status != Some(0) {
                bail!("journalctl failed");
            }
            return Ok(());
        }
        ServiceCmd::Start { service } => (Action::Start, service, true),
        ServiceCmd::Stop { service, yes } => (Action::Stop, service, yes),
        ServiceCmd::Restart { service, yes } => (Action::Restart, service, yes),
        ServiceCmd::Enable { service } => (Action::Enable, service, true),
        ServiceCmd::Disable { service, yes } => (Action::Disable, service, yes),
    };
    let unit = services::unit_name(&service)?;
    if !yes && let Some(why) = services::lockout(action, &unit) {
        eprintln!("{why}");
        if !confirm(&format!("{} {unit} (yes/no)? ", action.verb()), true) {
            bail!("nothing was done");
        }
    }
    let mut done = services::act(session, action, &unit, None).await?;
    for _ in 0..3 {
        if done == Outcome::Done {
            break;
        }
        if done == Outcome::Wrong {
            eprintln!("Wrong password.");
        }
        let password = TerminalPrompter
            .secret("Password for sudo on the server: ")
            .map(Zeroizing::new)
            .context("nothing was done: sudo needs a password")?;
        done = services::act(session, action, &unit, Some(&password)).await?;
    }
    if done != Outcome::Done {
        bail!("nothing was done: sudo did not accept the password");
    }
    // A service can start and then fail at once.
    match services::list(session)
        .await?
        .iter()
        .find(|s| s.unit == unit)
    {
        Some(s) => println!("{unit}: {} ({}), at boot: {}", s.active, s.sub, s.boot),
        None => println!("{unit}: done"),
    }
    Ok(())
}

async fn list(session: &SshSession, all: bool, failed: bool) -> Result<()> {
    let mut list = services::list(session).await?;
    let total = list.len();
    list.retain(|s| all || s.failed() || (!failed && s.active != "inactive"));
    println!(
        "{:<40} {:<22} {:<10} {:>9}  DESCRIPTION",
        "SERVICE", "STATE", "AT BOOT", "MEMORY"
    );
    for s in &list {
        println!(
            "{:<40} {:<22} {:<10} {:>9}  {}",
            s.unit.trim_end_matches(".service"),
            format!("{} ({})", s.active, s.sub),
            s.boot,
            s.memory_bytes
                .map_or("-".into(), |b| monitor::human_bytes(b as f64)),
            s.description
        );
    }
    println!("{} of {total} services", list.len());
    Ok(())
}
