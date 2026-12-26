//! Monthly traffic quota, as many VPS providers bill it.
//!
//! Usage comes from vnstat on the server (`vnstat --json d`), which keeps
//! per-day totals across reboots. Without vnstat only the counters since
//! boot are known, which the caller is told about.

use anyhow::{Context, Result, bail};
use chrono::{Datelike, Months, NaiveDate};
use serde::{Deserialize, Serialize};

pub const VNSTAT_COMMAND: &str = "vnstat --json d 2>/dev/null";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Counted {
    /// Inbound plus outbound (most providers).
    #[default]
    Both,
    /// Outbound only.
    Outbound,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaConfig {
    pub limit_gb: f64,
    /// Day of month the counter resets (1-31; clamped to short months).
    #[serde(default = "one")]
    pub reset_day: u8,
    #[serde(default)]
    pub counted: Counted,
}

fn one() -> u8 {
    1
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct QuotaStatus {
    pub period_start: NaiveDate,
    pub next_reset: NaiveDate,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub used_bytes: u64,
    pub limit_bytes: u64,
    pub percent: f64,
    /// Usage at the current daily rate by the end of the period.
    pub projected_bytes: u64,
}

fn clamp_day(year: i32, month: u32, day: u8) -> NaiveDate {
    let mut d = day.clamp(1, 31) as u32;
    loop {
        if let Some(date) = NaiveDate::from_ymd_opt(year, month, d) {
            return date;
        }
        d -= 1;
    }
}

/// The first day of the billing period containing `today`.
pub fn period_start(today: NaiveDate, reset_day: u8) -> NaiveDate {
    let this_month = clamp_day(today.year(), today.month(), reset_day);
    if today >= this_month {
        this_month
    } else {
        let prev = today.checked_sub_months(Months::new(1)).unwrap_or(today);
        clamp_day(prev.year(), prev.month(), reset_day)
    }
}

pub fn next_reset(start: NaiveDate, reset_day: u8) -> NaiveDate {
    let next = start.checked_add_months(Months::new(1)).unwrap_or(start);
    clamp_day(next.year(), next.month(), reset_day)
}

/// Sum vnstat's daily totals from `since` on, over the interfaces in
/// [`crate::monitor::counted_interfaces`].
/// Returns (rx, tx) in bytes.
pub fn vnstat_usage(json: &str, since: NaiveDate) -> Result<(u64, u64)> {
    let v: serde_json::Value =
        serde_json::from_str(json.trim()).context("vnstat output is not JSON")?;
    let v1 = v.get("jsonversion").and_then(|x| x.as_str()) == Some("1");
    let ifaces = v
        .get("interfaces")
        .and_then(|x| x.as_array())
        .context("no interfaces in vnstat output")?;
    let (mut rx, mut tx) = (0u64, 0u64);
    let name = |iface: &serde_json::Value| {
        let n = iface.get("name").or_else(|| iface.get("id"));
        n.and_then(|n| n.as_str()).unwrap_or("").to_string()
    };
    let counted = crate::monitor::counted_interfaces(&ifaces.iter().map(name).collect::<Vec<_>>());
    for iface in ifaces.iter().filter(|i| counted.contains(&name(i))) {
        let days = if v1 {
            iface.pointer("/traffic/days")
        } else {
            iface.pointer("/traffic/day")
        };
        for day in days.and_then(|d| d.as_array()).into_iter().flatten() {
            let date = day.get("date").and_then(|d| {
                NaiveDate::from_ymd_opt(
                    d.get("year")?.as_i64()? as i32,
                    d.get("month")?.as_u64()? as u32,
                    d.get("day")?.as_u64()? as u32,
                )
            });
            if date.is_some_and(|d| d >= since) {
                // vnstat 1.x reports KiB, 2.x bytes.
                let scale = if v1 { 1024 } else { 1 };
                rx += day.get("rx").and_then(|x| x.as_u64()).unwrap_or(0) * scale;
                tx += day.get("tx").and_then(|x| x.as_u64()).unwrap_or(0) * scale;
            }
        }
    }
    Ok((rx, tx))
}

pub fn status(cfg: &QuotaConfig, today: NaiveDate, rx: u64, tx: u64) -> Result<QuotaStatus> {
    if cfg.limit_gb <= 0.0 {
        bail!("quota must be positive");
    }
    let start = period_start(today, cfg.reset_day);
    let end = next_reset(start, cfg.reset_day);
    let used = match cfg.counted {
        Counted::Both => rx + tx,
        Counted::Outbound => tx,
    };
    let limit = (cfg.limit_gb * 1e9) as u64;
    let elapsed_days = (today - start).num_days() as f64 + 1.0;
    let period_days = (end - start).num_days().max(1) as f64;
    Ok(QuotaStatus {
        period_start: start,
        next_reset: end,
        rx_bytes: rx,
        tx_bytes: tx,
        used_bytes: used,
        limit_bytes: limit,
        percent: used as f64 * 100.0 / limit as f64,
        projected_bytes: (used as f64 / elapsed_days * period_days) as u64,
    })
}

/// Read this period's usage from vnstat on the server.
pub async fn fetch_status(session: &crate::SshSession, cfg: &QuotaConfig) -> Result<QuotaStatus> {
    let out = session.exec(VNSTAT_COMMAND).await?;
    if out.stdout_str().trim().is_empty() {
        anyhow::bail!(
            "vnstat is not installed or has no data on the server; install it (e.g. `apt install vnstat`) to track traffic per billing period"
        );
    }
    let today = chrono::Local::now().date_naive();
    let start = period_start(today, cfg.reset_day);
    let (rx, tx) = vnstat_usage(&out.stdout_str(), start)?;
    status(cfg, today, rx, tx)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn periods() {
        assert_eq!(period_start(d(2026, 12, 19), 1), d(2026, 12, 1));
        assert_eq!(period_start(d(2026, 12, 19), 20), d(2026, 11, 20));
        assert_eq!(period_start(d(2026, 12, 20), 20), d(2026, 12, 20));
        // Reset on the 31st clamps to the end of short months.
        assert_eq!(period_start(d(2026, 3, 1), 31), d(2026, 2, 28));
        assert_eq!(next_reset(d(2026, 1, 31), 31), d(2026, 2, 28));
        assert_eq!(next_reset(d(2026, 12, 5), 5), d(2027, 1, 5));
    }

    #[test]
    fn vnstat_v2_and_status() {
        let json = r#"{"vnstatversion":"2.12","jsonversion":"2","interfaces":[
          {"name":"eth0","traffic":{"day":[
            {"date":{"year":2026,"month":11,"day":30},"rx":5000000000,"tx":1000000000},
            {"date":{"year":2026,"month":12,"day":1},"rx":2000000000,"tx":1000000000},
            {"date":{"year":2026,"month":12,"day":10},"rx":3000000000,"tx":4000000000}]}},
          {"name":"docker0","traffic":{"day":[{"date":{"year":2026,"month":12,"day":2},"rx":999,"tx":999}]}},
          {"name":"eth1","traffic":{"day":[{"date":{"year":2026,"month":12,"day":2},"rx":10,"tx":20}]}}]}"#;
        let (rx, tx) = vnstat_usage(json, d(2026, 12, 1)).unwrap();
        assert_eq!((rx, tx), (5_000_000_010, 5_000_000_020));

        let cfg = QuotaConfig {
            limit_gb: 100.0,
            reset_day: 1,
            counted: Counted::Both,
        };
        let st = status(&cfg, d(2026, 12, 10), rx, tx).unwrap();
        assert!((st.percent - 10.00000003).abs() < 1e-6);
        assert_eq!(st.next_reset, d(2027, 1, 1));
        // 10 GB in 10 of 31 days → 31 GB projected.
        assert_eq!(st.projected_bytes / 1_000_000, 31_000);

        let out = QuotaConfig {
            counted: Counted::Outbound,
            ..cfg
        };
        assert_eq!(
            status(&out, d(2026, 12, 10), rx, tx).unwrap().used_bytes,
            tx
        );
    }

    #[test]
    fn vnstat_v1_kib() {
        let json = r#"{"jsonversion":"1","interfaces":[{"traffic":{"days":[{"date":{"year":2026,"month":12,"day":3},"rx":1,"tx":2}]}}]}"#;
        assert_eq!(vnstat_usage(json, d(2026, 12, 1)).unwrap(), (1024, 2048));
        assert!(vnstat_usage("", d(2026, 12, 1)).is_err());
    }
}
