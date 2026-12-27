//! Warnings when a server runs out of CPU, memory or disk space.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::forward::Connector;
use crate::metrics::{self, Point};
use crate::monitor::{self, Metrics};

/// Percentages from which to warn; None: not watched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alerts {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<u8>,
    /// Applies to every disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk: Option<u8>,
}

impl Default for Alerts {
    fn default() -> Self {
        Self {
            cpu: Some(90),
            memory: Some(90),
            disk: Some(90),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Alert {
    /// `cpu`, `memory` or `disk /mount`.
    pub what: String,
    pub percent: f64,
    /// False when it is back to normal.
    pub raised: bool,
}

impl std::fmt::Display for Alert {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self.what.split_once(' ') {
            Some((_, mount)) => format!("Disk {mount}"),
            None if self.what == "cpu" => "CPU".into(),
            None => "Memory".into(),
        };
        if self.raised {
            write!(f, "{name} is at {:.0}%", self.percent)
        } else {
            write!(f, "{name} is back to {:.0}%", self.percent)
        }
    }
}

/// How many samples in a row CPU and memory must be high: short peaks are
/// normal.
const LASTING: u32 = 3;
/// How far below the limit counts as back to normal, so that a value moving
/// around the limit does not warn again and again.
const MARGIN: f64 = 5.0;

/// Remembers what was already warned about, for one server.
#[derive(Debug, Default)]
pub struct Watch {
    high: BTreeMap<String, u32>,
    raised: BTreeMap<String, ()>,
}

impl Watch {
    /// What changed with this sample.
    pub fn check(&mut self, limits: &Alerts, m: &Metrics) -> Vec<Alert> {
        let mut values = vec![
            ("cpu".to_string(), m.cpu_percent, limits.cpu, LASTING),
            ("memory".to_string(), m.mem_percent, limits.memory, LASTING),
        ];
        for d in &m.disks {
            values.push((format!("disk {}", d.mount), d.percent, limits.disk, 1));
        }
        // A disk that was unmounted is no longer a problem.
        self.raised.retain(|k, _| values.iter().any(|v| v.0 == *k));
        let mut out = Vec::new();
        for (what, percent, limit, lasting) in values {
            let Some(limit) = limit.map(f64::from) else {
                self.raised.remove(&what);
                self.high.remove(&what);
                continue;
            };
            let count = self.high.entry(what.clone()).or_default();
            *count = if percent >= limit { *count + 1 } else { 0 };
            let raised = if *count >= lasting && !self.raised.contains_key(&what) {
                self.raised.insert(what.clone(), ());
                true
            } else if percent < limit - MARGIN && self.raised.remove(&what).is_some() {
                false
            } else {
                continue;
            };
            out.push(Alert {
                what,
                percent,
                raised,
            });
        }
        out
    }
}

/// Something to tell the user about a server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Event {
    pub server: String,
    pub text: String,
    /// False when it is good news.
    pub raised: bool,
}

/// Failed checks in a row before saying so: a laptop that wakes up, or a
/// short network problem, is no news about the server.
const UNREACHABLE: u32 = 2;

/// Adds to the stored history of a server, about once a minute.
struct Keeper {
    /// None: there is nowhere to write to.
    store: Option<metrics::Store>,
    /// What the next point is measured from.
    last: Option<(monitor::Snapshot, chrono::DateTime<chrono::Utc>)>,
    complained: bool,
}

impl Keeper {
    fn new(store: Option<metrics::Store>) -> Self {
        Self {
            store,
            last: None,
            complained: false,
        }
    }

    /// `every`: the time between checks.
    fn add(
        &mut self,
        server: &str,
        snap: &monitor::Snapshot,
        now: chrono::DateTime<chrono::Utc>,
        every: Duration,
    ) {
        let Some(store) = &self.store else { return };
        if let Some((prev, at)) = &self.last {
            // Negative when the clock was set back: start again.
            let since = (now - *at).to_std().unwrap_or(Duration::MAX);
            if since < metrics::SPACING {
                return;
            }
            // After a longer pause (this computer slept) the average since
            // then says nothing about now.
            if since < every * 2 + metrics::SPACING * 2 {
                let m = Metrics::between(Some(prev), snap, since.as_secs_f64());
                let done = store.append(server, &Point::new(now.timestamp(), &m));
                if let Err(e) = done
                    && !std::mem::replace(&mut self.complained, true)
                {
                    eprintln!("the history of {server} cannot be kept: {e:#}");
                }
            }
        }
        self.last = Some((snap.clone(), now));
    }
}

/// Check a server again and again, `tell` what changes, and add to its
/// history in `keep`. Ends only when the login is refused: asking again would
/// only repeat that.
pub async fn watch<F, Fut>(
    server: &str,
    limits: &Alerts,
    connect: Connector,
    every: Duration,
    keep: Option<metrics::Store>,
    tell: F,
) where
    F: Fn(Event) -> Fut,
    Fut: Future<Output = ()>,
{
    let say = |text: String, raised| {
        tell(Event {
            server: server.into(),
            text,
            raised,
        })
    };
    if let Some(store) = &keep {
        store.clean();
    }
    let mut keeper = Keeper::new(keep);
    let mut state = Watch::default();
    let mut last: Option<(monitor::Snapshot, Instant)> = None;
    let mut failures = 0;
    loop {
        let check = async {
            let s = connect().await?;
            tokio::time::timeout(Duration::from_secs(30), monitor::sample(&s))
                .await
                .context("no answer in 30 seconds")?
        };
        match check.await {
            Ok(snap) => {
                if std::mem::take(&mut failures) >= UNREACHABLE {
                    say("is reachable again".into(), false).await;
                }
                keeper.add(server, &snap, chrono::Utc::now(), every);
                let now = Instant::now();
                // The first sample only has the average since boot.
                if let Some((prev, at)) = &last {
                    let secs = now.duration_since(*at).as_secs_f64();
                    let m = Metrics::between(Some(prev), &snap, secs);
                    for alert in state.check(limits, &m) {
                        say(alert.to_string(), alert.raised).await;
                    }
                }
                last = Some((snap, now));
            }
            Err(e) => {
                keeper.last = None;
                failures += 1;
                let refused = crate::ssh::refused(&e);
                if failures == UNREACHABLE || (refused && failures < UNREACHABLE) {
                    say(format!("cannot be checked: {e:#}"), true).await;
                }
                if refused {
                    return;
                }
            }
        }
        tokio::time::sleep(every).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor::Disk;

    #[test]
    fn warns_once_and_clears() {
        let limits = Alerts {
            memory: None,
            ..Default::default()
        };
        let sample = |cpu: f64, disk: f64| Metrics {
            cpu_percent: cpu,
            mem_percent: 99.0,
            disks: vec![Disk {
                mount: "/data".into(),
                percent: disk,
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut w = Watch::default();
        let mut run = |cpu, disk| {
            w.check(&limits, &sample(cpu, disk))
                .iter()
                .map(|a| a.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(run(95.0, 91.0), ["Disk /data is at 91%"]);
        assert!(run(95.0, 92.0).is_empty());
        assert_eq!(run(96.0, 89.0), ["CPU is at 96%"], "after three samples");
        assert!(run(88.0, 90.0).is_empty(), "within the margin");
        assert_eq!(
            run(10.0, 50.0),
            ["CPU is back to 10%", "Disk /data is back to 50%"]
        );
        assert!(run(95.0, 50.0).is_empty(), "a short peak");
    }

    #[test]
    fn keeps_a_point_a_minute() {
        let dir = std::env::temp_dir().join(format!("termirustin-keeper-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = metrics::Store::at(&dir);
        let mut k = Keeper::new(Some(store.clone()));
        let start = chrono::Utc::now() - chrono::Duration::hours(2);
        // 100 ticks a second, all busy in the second half of each minute.
        let mut add = |secs: i64| {
            let snap = monitor::Snapshot {
                cpu: monitor::CpuTimes {
                    busy: (secs / 60 * 30 + (secs % 60 - 30).max(0)) as u64 * 100,
                    total: secs as u64 * 100,
                },
                ..Default::default()
            };
            let every = Duration::from_secs(10);
            k.add("web", &snap, start + chrono::Duration::seconds(secs), every);
        };
        for secs in (60..=180).step_by(10) {
            add(secs);
        }
        add(6000); // slept: only a new start
        add(6060);
        let got: Vec<_> = store
            .load("web")
            .unwrap()
            .iter()
            .map(|p| (p.t - start.timestamp(), p.cpu))
            .collect();
        assert_eq!(got, [(120, 50.0), (180, 50.0), (6060, 50.0)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
