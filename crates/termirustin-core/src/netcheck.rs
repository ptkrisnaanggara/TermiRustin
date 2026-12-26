//! Network path checks: SSH round-trip time, throughput in both
//! directions, and packet loss (from this machine to the server, and from
//! the server to an internet target). Results are kept for 7 days and each
//! new result is compared with the median of the previous 24 hours.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};

use crate::SshSession;

pub const RETENTION_DAYS: i64 = 7;

#[derive(Debug, Clone)]
pub struct Options {
    /// Bytes moved in each direction for the throughput test.
    pub transfer_bytes: usize,
    /// Number of SSH round trips to time.
    pub rtt_samples: usize,
    /// Pinged from the server to measure its internet path.
    pub remote_target: Option<String>,
    /// Ping the server from this machine with the system `ping`.
    pub local_ping: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            transfer_bytes: 4 * 1024 * 1024,
            rtt_samples: 5,
            remote_target: Some("1.1.1.1".into()),
            local_ping: true,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Ping {
    pub target: String,
    pub sent: u32,
    pub loss_percent: f64,
    pub avg_ms: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CheckResult {
    pub time: DateTime<Local>,
    pub connection: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_rtt_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jitter_ms: Option<f64>,
    /// Bytes per direction used for the throughput test.
    #[serde(default)]
    pub transfer_bytes: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub down_mbps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub up_mbps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_ping: Option<Ping>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_ping: Option<Ping>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
}

/// Run every test against an open session. Individual failures are recorded
/// in `errors` rather than aborting the whole check.
pub async fn run(
    session: &SshSession,
    connection: &str,
    host: &str,
    opts: &Options,
) -> CheckResult {
    let mut r = CheckResult {
        time: Local::now(),
        connection: connection.into(),
        ..Default::default()
    };

    let mut rtts = Vec::new();
    for _ in 0..opts.rtt_samples.max(1) {
        let t = Instant::now();
        match session.exec_timeout("true", Duration::from_secs(10)).await {
            Ok(_) => rtts.push(t.elapsed().as_secs_f64() * 1000.0),
            Err(e) => {
                r.errors.push(format!("rtt: {e:#}"));
                break;
            }
        }
    }
    if !rtts.is_empty() {
        r.ssh_rtt_ms = Some(round2(median(&rtts)));
        r.jitter_ms = Some(round2(mean_abs_diff(&rtts)));
    }

    if opts.transfer_bytes > 0 {
        let n = opts.transfer_bytes;
        r.transfer_bytes = n;
        let t = Instant::now();
        match session
            .exec_timeout(&format!("head -c {n} /dev/zero"), Duration::from_secs(120))
            .await
        {
            Ok(out) if out.stdout.len() == n => r.down_mbps = Some(mbps(n, t.elapsed())),
            Ok(out) => r
                .errors
                .push(format!("download: got {} of {n} bytes", out.stdout.len())),
            Err(e) => r.errors.push(format!("download: {e:#}")),
        }
        let payload = vec![0u8; n];
        let t = Instant::now();
        match session.exec_with_input("cat > /dev/null", &payload).await {
            Ok(out) if out.success() => r.up_mbps = Some(mbps(n, t.elapsed())),
            Ok(out) => r
                .errors
                .push(format!("upload: {}", out.stderr_str().trim())),
            Err(e) => r.errors.push(format!("upload: {e:#}")),
        }
    }

    if let Some(target) = &opts.remote_target {
        if valid_host(target) {
            match session
                .exec_timeout(
                    &format!("ping -c 10 -i 0.2 -W 2 {target} 2>&1"),
                    Duration::from_secs(30),
                )
                .await
            {
                Ok(out) => match parse_ping(&out.stdout_str(), target) {
                    Some(p) => r.remote_ping = Some(p),
                    None => r
                        .errors
                        .push(format!("remote ping: {}", first_line(&out.stdout_str()))),
                },
                Err(e) => r.errors.push(format!("remote ping: {e:#}")),
            }
        } else {
            r.errors
                .push(format!("remote ping: '{target}' is not a host name"));
        }
    }

    if opts.local_ping && valid_host(host) {
        match local_ping(host).await {
            Ok(p) => r.local_ping = Some(p),
            Err(e) => r.errors.push(format!("local ping: {e:#}")),
        }
    }
    r
}

async fn local_ping(host: &str) -> Result<Ping> {
    let mut cmd = tokio::process::Command::new("ping");
    if cfg!(windows) {
        cmd.args(["-n", "10", "-w", "2000", host]);
    } else {
        cmd.args(["-c", "10", "-i", "0.2", host]);
    }
    let out = tokio::time::timeout(Duration::from_secs(40), cmd.output())
        .await
        .context("ping timed out")?
        .context("the system `ping` command is not available")?;
    let text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    parse_ping(&text, host)
        .with_context(|| format!("could not read ping output: {}", first_line(&text)))
}

fn first_line(s: &str) -> String {
    s.lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim()
        .to_string()
}

/// Host names and IP addresses only, so they are safe in a shell command.
pub fn valid_host(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && !h.starts_with('-')
        && h.chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-:".contains(c))
}

/// Parse Linux/BSD/macOS or Windows `ping` summaries.
pub fn parse_ping(text: &str, target: &str) -> Option<Ping> {
    let mut p = Ping {
        target: target.into(),
        ..Default::default()
    };
    let mut found = false;
    for line in text.lines() {
        let l = line.trim();
        // Linux/macOS: "10 packets transmitted, 9 received, 10% packet loss"
        if let Some(i) = l.find("% packet loss") {
            let num: String = l[..i]
                .chars()
                .rev()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            p.loss_percent = num.parse().ok()?;
            p.sent = l
                .split_whitespace()
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            found = true;
        }
        // Linux: "rtt min/avg/max/mdev = 1.1/2.2/3.3/0.4 ms", macOS: "round-trip min/avg/max/stddev = ..."
        if (l.starts_with("rtt ") || l.starts_with("round-trip")) && l.contains('=') {
            let vals = l.split('=').nth(1)?.trim();
            p.avg_ms = vals.split('/').nth(1).and_then(|v| v.trim().parse().ok());
        }
        // Windows: "Packets: Sent = 10, Received = 10, Lost = 0 (0% loss),"
        if l.starts_with("Packets: Sent") {
            p.sent = l
                .split("Sent = ")
                .nth(1)?
                .split(',')
                .next()?
                .trim()
                .parse()
                .ok()?;
            let pct = l.split('(').nth(1)?.split('%').next()?.trim();
            p.loss_percent = pct.parse().ok()?;
            found = true;
        }
        // Windows: "Minimum = 1ms, Maximum = 3ms, Average = 2ms"
        if let Some(avg) = l.split("Average = ").nth(1) {
            p.avg_ms = avg.trim().trim_end_matches("ms").parse().ok();
        }
    }
    found.then_some(p)
}

fn mbps(bytes: usize, d: Duration) -> f64 {
    round2(bytes as f64 * 8.0 / d.as_secs_f64().max(1e-6) / 1e6)
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

pub fn median(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut v = values.to_vec();
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

fn mean_abs_diff(v: &[f64]) -> f64 {
    if v.len() < 2 {
        return 0.0;
    }
    v.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f64>() / (v.len() - 1) as f64
}

/// One metric compared with its 24-hour median.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Comparison {
    pub metric: &'static str,
    pub value: f64,
    pub median_24h: f64,
    pub samples: usize,
    pub degraded: bool,
}

/// Compare `current` with results from the 24 hours before it.
pub fn compare(current: &CheckResult, history: &[CheckResult]) -> Vec<Comparison> {
    let since = current.time - chrono::Duration::hours(24);
    let window: Vec<&CheckResult> = history
        .iter()
        .filter(|h| h.time >= since && h.time < current.time)
        .collect();
    type Getter = fn(&CheckResult) -> Option<f64>;
    type IsWorse = fn(f64, f64) -> bool;
    // (name, getter, degraded(value, median))
    let metrics: [(&'static str, Getter, IsWorse); 6] = [
        (
            "ssh_rtt_ms",
            |r| r.ssh_rtt_ms,
            |v, m| v > m * 1.5 && v - m > 10.0,
        ),
        ("down_mbps", |r| r.down_mbps, |v, m| v < m * 0.5),
        ("up_mbps", |r| r.up_mbps, |v, m| v < m * 0.5),
        (
            "local_loss_percent",
            |r| r.local_ping.as_ref().map(|p| p.loss_percent),
            |v, m| v > m + 2.0,
        ),
        (
            "remote_loss_percent",
            |r| r.remote_ping.as_ref().map(|p| p.loss_percent),
            |v, m| v > m + 2.0,
        ),
        (
            "remote_ping_ms",
            |r| r.remote_ping.as_ref().and_then(|p| p.avg_ms),
            |v, m| v > m * 1.5 && v - m > 10.0,
        ),
    ];
    let mut out = Vec::new();
    for (name, get, bad) in metrics {
        let Some(value) = get(current) else { continue };
        // Throughput depends on the transfer size, so only compare like with like.
        let same_size = |r: &&&CheckResult| {
            !name.ends_with("_mbps") || r.transfer_bytes == current.transfer_bytes
        };
        let past: Vec<f64> = window
            .iter()
            .filter(same_size)
            .filter_map(|r| get(r))
            .collect();
        if past.is_empty() {
            continue;
        }
        let m = median(&past);
        out.push(Comparison {
            metric: name,
            value,
            median_24h: round2(m),
            samples: past.len(),
            degraded: bad(value, m),
        });
    }
    out
}

/// Results stored per connection as JSON lines.
pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn default_location() -> Result<Self> {
        Ok(Self {
            dir: crate::paths::data_dir()?.join("netcheck"),
        })
    }

    pub fn at(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
        }
    }

    fn file(&self, connection: &str) -> PathBuf {
        let safe: String = connection
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || "-_.".contains(c) {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.dir.join(format!("{safe}.jsonl"))
    }

    /// Keep the results of a connection that was renamed.
    pub fn rename(&self, old: &str, new: &str) -> Result<()> {
        let (from, to) = (self.file(old), self.file(new));
        if from.exists() && !to.exists() {
            std::fs::rename(from, to)?;
        }
        Ok(())
    }

    pub fn load(&self, connection: &str) -> Vec<CheckResult> {
        std::fs::read_to_string(self.file(connection))
            .map(|t| {
                t.lines()
                    .filter_map(|l| serde_json::from_str(l).ok())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Append a result and drop anything older than the retention period.
    pub fn append(&self, result: &CheckResult) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let cutoff = result.time - chrono::Duration::days(RETENTION_DAYS);
        let mut all: Vec<CheckResult> = self
            .load(&result.connection)
            .into_iter()
            .filter(|r| r.time >= cutoff)
            .collect();
        all.push(result.clone());
        let mut text = String::new();
        for r in &all {
            text.push_str(&serde_json::to_string(r)?);
            text.push('\n');
        }
        let path = self.file(&result.connection);
        let tmp = path.with_extension("jsonl.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }
}

/// Parse durations like `30m`, `1h`, `90s`.
pub fn parse_interval(s: &str) -> Result<Duration> {
    let s = s.trim();
    let (num, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    let n: u64 = num
        .parse()
        .with_context(|| format!("invalid interval '{s}'"))?;
    let secs = match unit {
        "" | "s" => n,
        "m" => n * 60,
        "h" => n * 3600,
        _ => anyhow::bail!("invalid interval unit in '{s}' (use s, m or h)"),
    };
    anyhow::ensure!(secs >= 60, "interval must be at least 60s");
    Ok(Duration::from_secs(secs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ping_linux_mac_windows() {
        let linux = "PING 1.1.1.1 (1.1.1.1) 56(84) bytes of data.\n\n--- 1.1.1.1 ping statistics ---\n10 packets transmitted, 9 received, 10% packet loss, time 1810ms\nrtt min/avg/max/mdev = 1.105/2.250/3.300/0.400 ms\n";
        let p = parse_ping(linux, "1.1.1.1").unwrap();
        assert_eq!((p.sent, p.loss_percent, p.avg_ms), (10, 10.0, Some(2.25)));

        let mac = "10 packets transmitted, 10 packets received, 0.0% packet loss\nround-trip min/avg/max/stddev = 10.1/12.5/15.0/1.2 ms";
        let p = parse_ping(mac, "h").unwrap();
        assert_eq!((p.loss_percent, p.avg_ms), (0.0, Some(12.5)));

        let win = "Ping statistics for 1.1.1.1:\n    Packets: Sent = 10, Received = 8, Lost = 2 (20% loss),\nApproximate round trip times in milli-seconds:\n    Minimum = 1ms, Maximum = 3ms, Average = 2ms\n";
        let p = parse_ping(win, "1.1.1.1").unwrap();
        assert_eq!((p.sent, p.loss_percent, p.avg_ms), (10, 20.0, Some(2.0)));

        let all_lost = "3 packets transmitted, 0 received, 100% packet loss, time 2040ms\n";
        assert_eq!(parse_ping(all_lost, "x").unwrap().avg_ms, None);
        assert!(parse_ping("ping: unknown host", "x").is_none());
    }

    #[test]
    fn host_validation() {
        assert!(valid_host("1.1.1.1") && valid_host("example.com") && valid_host("fe80::1"));
        assert!(!valid_host("a; rm -rf /") && !valid_host("-f") && !valid_host(""));
    }

    fn result_at(hours_ago: i64, rtt: f64, down: f64) -> CheckResult {
        CheckResult {
            time: Local::now() - chrono::Duration::hours(hours_ago),
            connection: "web".into(),
            ssh_rtt_ms: Some(rtt),
            down_mbps: Some(down),
            ..Default::default()
        }
    }

    #[test]
    fn compares_with_24h_median() {
        let history = vec![
            result_at(30, 500.0, 1.0),
            result_at(5, 20.0, 100.0),
            result_at(3, 22.0, 90.0),
            result_at(1, 24.0, 110.0),
        ];
        let now = result_at(0, 60.0, 40.0);
        let c = compare(&now, &history);
        let rtt = c.iter().find(|c| c.metric == "ssh_rtt_ms").unwrap();
        assert_eq!(
            (rtt.median_24h, rtt.samples, rtt.degraded),
            (22.0, 3, true),
            "older than 24h ignored"
        );
        let down = c.iter().find(|c| c.metric == "down_mbps").unwrap();
        assert!(down.degraded);
        let mut other_size = result_at(0, 25.0, 10.0);
        other_size.transfer_bytes = 1;
        assert!(
            compare(&other_size, &history)
                .iter()
                .all(|c| c.metric != "down_mbps")
        );
        let ok = compare(&result_at(0, 25.0, 95.0), &history);
        assert!(ok.iter().all(|c| !c.degraded));
        assert!(compare(&now, &[]).is_empty());
    }

    #[test]
    fn store_prunes_old() {
        let dir = std::env::temp_dir().join(format!("trs-net-{}", std::process::id()));
        let store = Store::at(&dir);
        store.append(&result_at(24 * 8, 1.0, 1.0)).unwrap();
        store.append(&result_at(24 * 2, 2.0, 2.0)).unwrap();
        store.append(&result_at(0, 3.0, 3.0)).unwrap();
        let all = store.load("web");
        assert_eq!(
            all.iter()
                .map(|r| r.ssh_rtt_ms.unwrap())
                .collect::<Vec<_>>(),
            vec![2.0, 3.0]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn intervals() {
        assert_eq!(parse_interval("30m").unwrap(), Duration::from_secs(1800));
        assert_eq!(parse_interval("2h").unwrap(), Duration::from_secs(7200));
        assert!(parse_interval("10s").is_err());
        assert!(parse_interval("5d").is_err());
    }
}
