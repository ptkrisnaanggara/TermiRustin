//! `termirustin metrics`: CPU, memory and disk use of the last days.

use anyhow::{Context, Result};
use chrono::{Local, TimeZone};
use termirustin_core::Store;
use termirustin_core::metrics::{self, Bucket, Range, Stat};

#[derive(clap::Args)]
pub struct MetricsArgs {
    name: String,
    /// How far back to look.
    #[arg(long, value_enum, default_value = "24h")]
    range: RangeArg,
    #[arg(long)]
    json: bool,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum RangeArg {
    #[value(name = "1h")]
    Hour,
    #[value(name = "24h")]
    Day,
    #[value(name = "7d")]
    Week,
}

pub fn command(store: &Store, args: MetricsArgs) -> Result<()> {
    let name = &args.name;
    let conn = store
        .get(name)
        .with_context(|| format!("no connection named '{name}'"))?;
    let (range, step, format) = match args.range {
        RangeArg::Hour => (Range::Hour, 300, "%H:%M"),
        RangeArg::Day => (Range::Day, 3600, "%a %H:%M"),
        RangeArg::Week => (Range::Week, 6 * 3600, "%a %d %b %H:%M"),
    };
    let points = metrics::Store::default_location()?.load(name)?;
    let series = metrics::series(&points, chrono::Utc::now().timestamp(), range, step);
    if args.json {
        println!("{}", serde_json::to_string_pretty(&series)?);
        return Ok(());
    }
    let Some(total) = &series.total else {
        println!("Nothing recorded for {name} in this period.");
        if conn.alerts.is_none() {
            println!("Only servers with alerts are recorded: termirustin alert set {name}");
        }
        println!("It is recorded while `termirustin alert watch` or the desktop app runs.");
        return Ok(());
    };
    println!(
        "{:<18}{:>13}{:>13}  FULLEST DISK",
        "AVERAGE (PEAK)", "CPU", "MEMORY"
    );
    for b in &series.buckets {
        let time = Local.timestamp_opt(b.t, 0).single();
        let time = time.map(|t| t.format(format).to_string());
        println!("{}", row(&time.unwrap_or_default(), b));
    }
    println!("{}", row("all", total));
    Ok(())
}

fn row(label: &str, b: &Bucket) -> String {
    let show = |s: &Stat| format!("{:.0}% ({:.0}%)", s.avg, s.peak);
    let disk = b.disks.iter().max_by(|a, b| a.1.peak.total_cmp(&b.1.peak));
    // The name comes from the server: nothing in it may control the terminal.
    let disk = disk.map(|(mount, s)| {
        let mount = mount.replace(char::is_control, "?");
        format!("{:.0}%  {mount}", s.peak)
    });
    format!(
        "{label:<18}{:>13}{:>13}  {}",
        show(&b.cpu),
        show(&b.mem),
        disk.unwrap_or_else(|| "-".into())
    )
}

/// After a connection was deleted.
pub fn forget(name: &str) {
    if let Err(e) = metrics::Store::default_location().and_then(|s| s.forget(name)) {
        eprintln!("The recorded metrics of {name} could not be deleted: {e:#}");
    }
}
