//! `termirustin tunnel`: port forwarding from the command line.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use termirustin_core::Store;
use termirustin_core::forward::{self, Forward, Kind, Status, Tunnel};

#[derive(clap::Args, Default)]
pub struct Rules {
    /// Port here → address the server reaches: [bind:]port:host:hostport.
    #[arg(short = 'L', value_name = "RULE")]
    local: Vec<String>,
    /// Port on the server → address this computer reaches: [bind:]port:host:hostport.
    #[arg(short = 'R', value_name = "RULE")]
    remote: Vec<String>,
    /// SOCKS5 proxy here: [bind:]port.
    #[arg(short = 'D', value_name = "RULE")]
    dynamic: Vec<String>,
}

impl Rules {
    fn parse(&self) -> Result<Vec<Forward>> {
        let of = |kind, list: &[String]| -> Result<Vec<Forward>> {
            list.iter().map(|s| Forward::parse(kind, s)).collect()
        };
        Ok([
            of(Kind::Local, &self.local)?,
            of(Kind::Remote, &self.remote)?,
            of(Kind::Dynamic, &self.dynamic)?,
        ]
        .concat())
    }
}

#[derive(Subcommand)]
pub enum TunnelCmd {
    /// Forward ports until Ctrl+C. Without rules: the ones saved for the connection.
    Open {
        target: String,
        #[command(flatten)]
        rules: Rules,
    },
    /// Save rules with a connection.
    Add {
        name: String,
        #[command(flatten)]
        rules: Rules,
    },
    /// Show saved rules, numbered.
    #[command(alias = "ls")]
    List { name: Option<String> },
    /// Delete a saved rule by its number in `tunnel list`.
    #[command(alias = "rm")]
    Remove { name: String, number: usize },
}

pub async fn command(store: &mut Store, action: TunnelCmd) -> Result<()> {
    match action {
        TunnelCmd::Open { target, rules } => open(store, &target, rules.parse()?).await,
        TunnelCmd::Add { name, rules } => {
            let rules = rules.parse()?;
            if rules.is_empty() {
                bail!("give at least one rule with -L, -R or -D");
            }
            let c = store
                .get_mut(&name)
                .with_context(|| format!("no connection named '{name}'"))?;
            for r in rules {
                if !c.forwards.contains(&r) {
                    println!("Saved {r}");
                    c.forwards.push(r);
                }
            }
            store.save()
        }
        TunnelCmd::List { name } => {
            for c in store.search("") {
                if name.as_ref().is_some_and(|n| *n != c.name) {
                    continue;
                }
                for (i, r) in c.forwards.iter().enumerate() {
                    println!("{:<20} {:>2}  {r}", c.name, i + 1);
                }
            }
            Ok(())
        }
        TunnelCmd::Remove { name, number } => {
            let c = store
                .get_mut(&name)
                .with_context(|| format!("no connection named '{name}'"))?;
            if number == 0 || number > c.forwards.len() {
                bail!("'{name}' has no rule {number}; see `termirustin tunnel list {name}`");
            }
            println!("Removed {}", c.forwards.remove(number - 1));
            store.save()
        }
    }
}

async fn open(store: &Store, target: &str, mut rules: Vec<Forward>) -> Result<()> {
    let conn = store.resolve(target)?;
    if rules.is_empty() {
        rules = conn.forwards.clone();
    }
    if rules.is_empty() {
        bail!("no saved rules for '{target}'; give one with -L, -R or -D");
    }
    let session = Arc::new(crate::connect(store, &conn).await?);
    let connector = forward::connector(conn, crate::options(), Some(session));
    let mut tunnels = Vec::new();
    for rule in rules {
        if rule.is_public() {
            eprintln!("Note: {rule} accepts connections from other computers.");
        }
        tunnels.push((Tunnel::start(rule, connector.clone()).await?, None));
    }
    eprintln!("Press Ctrl+C to stop.");
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => return Ok(()),
            _ = tick.tick() => {}
        }
        for (tunnel, shown) in &mut tunnels {
            let now = tunnel.status();
            if shown.as_ref() != Some(&now) {
                eprintln!("{}  {}", tunnel.forward, describe(&now));
                *shown = Some(now);
            }
        }
        if tunnels
            .iter()
            .all(|(t, _)| matches!(t.status(), Status::Failed { .. }))
        {
            bail!("every tunnel has stopped");
        }
    }
}

pub fn describe(status: &Status) -> String {
    match status {
        Status::Connecting => "connecting…".into(),
        Status::Active { port } => format!("on, port {port}"),
        Status::Waiting { error } => format!("trying again soon: {error}"),
        Status::Failed { error } => format!("stopped: {error}"),
    }
}
