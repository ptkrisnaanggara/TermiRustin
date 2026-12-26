//! Warnings when a server runs out of CPU, memory or disk space.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::monitor::Metrics;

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
}
