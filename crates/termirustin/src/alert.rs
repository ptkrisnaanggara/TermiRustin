//! `termirustin alert`: warnings about CPU, memory and disk space.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use termirustin_core::alerts::{self, Alerts, Event};
use termirustin_core::metrics;
use termirustin_core::notify::{self, Channel};
use termirustin_core::{Prompter, Store, forward};

use crate::prompt::TerminalPrompter;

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
    /// Keep checking, and print what gets too full and what recovers. Also
    /// keeps the numbers for `termirustin metrics`. Never prompts: log in once
    /// before. Run it as a service.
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
    /// Send alerts to Telegram or a webhook as well.
    Notify {
        #[command(subcommand)]
        action: NotifyCmd,
    },
}

#[derive(Subcommand)]
pub enum NotifyCmd {
    /// Through your own bot; asks for its token. For services without a
    /// password store: set $TERMIRUSTIN_TELEGRAM_TOKEN and
    /// $TERMIRUSTIN_TELEGRAM_CHAT instead.
    Telegram {
        /// A number, or @channel. Write to the bot first.
        #[arg(allow_hyphen_values = true)]
        chat: String,
    },
    /// Slack, Discord, or any address that takes JSON; asks for it. For
    /// services without a password store: set $TERMIRUSTIN_WEBHOOK_URL.
    Webhook,
    /// Stop using a channel, and delete its secret.
    Off {
        channel: ChannelArg,
    },
    Status,
    /// Send a test message.
    Test,
}

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum ChannelArg {
    Telegram,
    Webhook,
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
        AlertCmd::Notify { action } => notify_command(action).await,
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
            for c in notify::active()? {
                eprintln!("Alerts also go to {c}.");
            }
            let mut jobs = tokio::task::JoinSet::new();
            for c in conns {
                let exec = exec.clone();
                jobs.spawn(async move {
                    let limits = c.alerts.clone().unwrap_or_default();
                    let name = c.name.clone();
                    let connect = forward::connector(c, crate::options(), None);
                    let every = Duration::from_secs(every);
                    let keep = metrics::Store::default_location().ok();
                    let tell = |e| say(e, exec.clone());
                    alerts::watch(&name, &limits, connect, every, keep, tell).await;
                });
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

async fn say(event: Event, exec: Option<String>) {
    let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
    println!("{now}  {:<20} {}", event.server, event.text);
    // On its own: the next check does not wait for a slow service.
    let sent = event.clone();
    tokio::spawn(async move {
        match notify::send(&sent).await {
            Ok(failed) => complain(&failed),
            Err(e) => eprintln!("the alert could not be sent: {e:#}"),
        }
    });
    let Some(command) = exec else { return };
    let (shell, flag) = if cfg!(windows) {
        ("cmd", "/C")
    } else {
        ("sh", "-c")
    };
    // Through the environment: a mount point's name is not part of the command.
    let done = tokio::process::Command::new(shell)
        .args([flag, &command])
        .env("TERMIRUSTIN_SERVER", &event.server)
        .env("TERMIRUSTIN_ALERT", &event.text)
        // The command has no use for them.
        .env_remove(notify::TOKEN_VAR)
        .env_remove(notify::WEBHOOK_VAR)
        .stdin(std::process::Stdio::null())
        .status()
        .await;
    if let Err(e) = done {
        eprintln!("could not run '{command}': {e}");
    }
}

fn complain(failed: &[notify::Failure]) {
    for f in failed {
        eprintln!("{} did not get the message: {}", f.channel, f.error);
    }
}

async fn notify_command(action: NotifyCmd) -> Result<()> {
    let ask = |prompt: &str| TerminalPrompter.secret(prompt).context("nothing entered");
    match action {
        NotifyCmd::Telegram { chat } => {
            let token = ask("Bot token from @BotFather: ")?;
            notify::set_telegram(Some(&token), &chat)?;
            println!("Alerts go to Telegram. Try it: termirustin alert notify test");
        }
        NotifyCmd::Webhook => {
            notify::set_webhook(&ask("Webhook address: ")?)?;
            println!("Alerts go to the webhook. Try it: termirustin alert notify test");
        }
        NotifyCmd::Off { channel } => {
            let channel = match channel {
                ChannelArg::Telegram => Channel::Telegram,
                ChannelArg::Webhook => Channel::Webhook,
            };
            notify::turn_off(channel)?;
            println!("{channel} is off, and its secret is deleted.");
        }
        NotifyCmd::Status => {
            let on = notify::active()?;
            for c in [Channel::Telegram, Channel::Webhook] {
                println!(
                    "{:<10} {}",
                    c.to_string(),
                    if on.contains(&c) { "on" } else { "off" }
                );
            }
        }
        NotifyCmd::Test => {
            if notify::active()?.is_empty() {
                bail!("nothing is set up; see `termirustin alert notify --help`");
            }
            let failed = notify::test().await?;
            complain(&failed);
            if !failed.is_empty() {
                bail!("the test message did not arrive everywhere");
            }
            println!("Sent.");
        }
    }
    Ok(())
}
