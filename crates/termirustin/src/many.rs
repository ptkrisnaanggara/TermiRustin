//! One command on many servers at once.

use std::io::{IsTerminal, Write};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, bail};
use termirustin_core::ssh::{ExecOutput, Unattended};
use termirustin_core::{Connection, SshSession, Store, access};

use crate::prompt::confirm;

#[derive(clap::Args)]
pub struct RunArgs {
    /// Every server in this group (repeatable).
    #[arg(short, long = "group", value_name = "GROUP")]
    groups: Vec<String>,
    /// Every server with this tag (repeatable).
    #[arg(short, long = "tag", value_name = "TAG")]
    tags: Vec<String>,
    /// A server by name (repeatable).
    #[arg(short = 'H', long = "host", value_name = "NAME")]
    hosts: Vec<String>,
    /// Every saved server.
    #[arg(long)]
    all: bool,
    /// How many servers to work on at the same time.
    #[arg(long, default_value_t = 8, value_parser = clap::value_parser!(u16).range(1..=64))]
    parallel: u16,
    /// Seconds a server gets before its command is stopped.
    #[arg(long, default_value_t = 300)]
    timeout: u64,
    /// Print one JSON array instead of text.
    #[arg(long)]
    json: bool,
    /// Do not ask before a command that looks destructive.
    #[arg(long)]
    yes: bool,
    #[arg(trailing_var_arg = true, required = true)]
    command: Vec<String>,
}

/// The servers meant by names, groups and tags, each once. A name, group or
/// tag that nothing matches is an error: better than silently doing less.
fn select(store: &Store, args: &RunArgs) -> Result<Vec<Connection>> {
    let all = store.search("");
    let mut picked: Vec<&Connection> = Vec::new();
    let mut add = |what: &str, value: &str, wanted: &dyn Fn(&Connection) -> bool| {
        let before: Vec<_> = all.iter().filter(|c| wanted(c)).collect();
        if before.is_empty() {
            bail!("no server matches {what} '{value}'");
        }
        for c in before {
            if !picked.iter().any(|p| p.name == c.name) {
                picked.push(c);
            }
        }
        Ok(())
    };
    if args.all {
        add("all", "", &|_| true)?;
    }
    for g in &args.groups {
        add("group", g, &|c| c.group.as_deref() == Some(g))?;
    }
    for t in &args.tags {
        add("tag", t, &|c| c.tags.contains(t))?;
    }
    for h in &args.hosts {
        add("name", h, &|c| c.name == *h)?;
    }
    if picked.is_empty() {
        bail!("choose servers with --group, --tag, --host or --all");
    }
    Ok(picked.into_iter().cloned().collect())
}

enum Outcome {
    Done(ExecOutput),
    /// Logging in needs an answer from the user.
    Ask,
    Failed(String),
}

async fn work(session: Result<SshSession>, command: &str, limit: Duration) -> Outcome {
    let run = async {
        let session = session?;
        let out = session.exec_timeout(command, limit).await?;
        let _ = session.close().await;
        anyhow::Ok(out)
    };
    match run.await {
        Ok(out) => Outcome::Done(out),
        Err(e) => Outcome::Failed(format!("{e:#}")),
    }
}

/// Returns whether the command succeeded everywhere.
pub async fn run(store: &Store, args: RunArgs) -> Result<bool> {
    let conns = select(store, &args)?;
    let command = args.command.join(" ");
    if let Some(why) = access::dangerous(&command).filter(|_| !args.yes) {
        if !std::io::stdin().is_terminal() {
            bail!(
                "this command {why}; add --yes to run it on {} servers",
                conns.len()
            );
        }
        let names: Vec<_> = conns.iter().map(|c| c.name.as_str()).collect();
        eprintln!(
            "This command {why}:\n  {command}\nServers: {}",
            names.join(", ")
        );
        if !confirm("Run it on all of them (yes/no)? ", true) {
            bail!("not run");
        }
    }
    let limit = Duration::from_secs(args.timeout.max(1));
    let turns = Arc::new(tokio::sync::Semaphore::new(args.parallel as usize));
    let mut jobs = tokio::task::JoinSet::new();
    for conn in conns.iter().cloned() {
        let (store, command, turns) = (store.clone(), command.clone(), turns.clone());
        jobs.spawn(async move {
            let _turn = turns.acquire_owned().await;
            let prompter = Arc::new(Unattended::default());
            let session =
                SshSession::connect(&conn, &store, &crate::options(), prompter.clone()).await;
            if session.is_err() && prompter.was_asked() {
                return (conn, Outcome::Ask);
            }
            let outcome = work(session, &command, limit).await;
            (conn, outcome)
        });
    }
    let mut report = Report {
        json: args.json.then(Vec::new),
        ok: 0,
        total: conns.len(),
    };
    let mut ask = Vec::new();
    while let Some(done) = jobs.join_next().await {
        match done? {
            (conn, Outcome::Ask) => ask.push(conn),
            (conn, outcome) => report.add(&conn, outcome)?,
        }
    }
    // Questions come one at a time, once the others are done.
    let person = std::io::stdin().is_terminal();
    for conn in ask {
        let outcome = if person {
            work(crate::connect(store, &conn).await, &command, limit).await
        } else {
            Outcome::Failed("needs a password, or its host key is not known yet".into())
        };
        report.add(&conn, outcome)?;
    }
    report.finish()
}

struct Report {
    json: Option<Vec<serde_json::Value>>,
    ok: usize,
    total: usize,
}

impl Report {
    fn add(&mut self, conn: &Connection, outcome: Outcome) -> Result<()> {
        let (out, error) = match outcome {
            Outcome::Done(out) => (out, None),
            Outcome::Failed(e) => (ExecOutput::default(), Some(e)),
            Outcome::Ask => unreachable!("handled by the caller"),
        };
        let ok = error.is_none() && out.success();
        self.ok += ok as usize;
        if let Some(list) = &mut self.json {
            list.push(serde_json::json!({
                "name": conn.name, "exit_status": out.exit_status, "error": error,
                "stdout": out.stdout_str(), "stderr": out.stderr_str(),
            }));
            return Ok(());
        }
        let state = match (&error, out.exit_status) {
            (Some(e), _) => format!("✗ {e}"),
            (None, Some(0)) => "✓".into(),
            (None, Some(code)) => format!("✗ exit {code}"),
            (None, None) => "✗ ended without an exit status".into(),
        };
        let mut stdout = std::io::stdout().lock();
        writeln!(stdout, "── {} {state}", conn.name)?;
        for part in [&out.stdout, &out.stderr] {
            stdout.write_all(part)?;
            if part.last().is_some_and(|b| *b != b'\n') {
                writeln!(stdout)?;
            }
        }
        stdout.flush()?;
        Ok(())
    }

    fn finish(self) -> Result<bool> {
        match self.json {
            Some(list) => println!("{}", serde_json::to_string_pretty(&list)?),
            None => eprintln!("\n{} of {} servers succeeded.", self.ok, self.total),
        }
        Ok(self.ok == self.total)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Cli {
        #[command(flatten)]
        args: RunArgs,
    }

    #[test]
    fn picks_servers_once() {
        let mut store = Store::default();
        for (name, group, tag) in [
            ("a", "prod", "web"),
            ("b", "prod", "db"),
            ("c", "dev", "web"),
        ] {
            let mut c = Connection::new(name, "h", "u");
            c.group = Some(group.into());
            c.tags = vec![tag.into()];
            store.add(c).unwrap();
        }
        let pick = |args: &[&str]| {
            let line = ["x"].iter().chain(args).chain(&["--", "uptime", "-p"]);
            let args = Cli::parse_from(line).args;
            assert_eq!(args.command, ["uptime", "-p"]);
            select(&store, &args)
                .map(|l| l.into_iter().map(|c| c.name).collect::<Vec<_>>())
                .map_err(|e| e.to_string())
        };
        assert_eq!(pick(&["-g", "prod", "-t", "web"]).unwrap(), ["a", "b", "c"]);
        assert_eq!(pick(&["-H", "b"]).unwrap(), ["b"]);
        assert_eq!(pick(&["--all"]).unwrap().len(), 3);
        assert!(pick(&["-g", "prd"]).unwrap_err().contains("prd"));
        assert!(pick(&[]).is_err(), "never everything by accident");
    }
}
