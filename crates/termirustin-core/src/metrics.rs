//! CPU, memory and disk use of the last days, as seen by the regular checks
//! (see [`crate::alerts::watch`]). Kept on this computer only.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::monitor::Metrics;

pub const RETENTION_DAYS: i64 = 7;
const DAY: i64 = 86_400;
/// One point a minute is enough for a week. A little less, so that checks
/// made every minute are all kept.
pub const SPACING: Duration = Duration::from_secs(55);

/// Percentages at one moment; CPU is the average since the point before.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Point {
    /// Unix time in seconds.
    pub t: i64,
    pub cpu: f64,
    pub mem: f64,
    /// By mount point.
    #[serde(default)]
    pub disks: BTreeMap<String, f64>,
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

impl Point {
    pub fn new(t: i64, m: &Metrics) -> Self {
        Self {
            t,
            cpu: round1(m.cpu_percent),
            mem: round1(m.mem_percent),
            disks: m
                .disks
                .iter()
                .map(|d| (d.mount.clone(), round1(d.percent)))
                .collect(),
        }
    }
}

/// How far back to look.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Range {
    #[serde(rename = "1h")]
    Hour,
    #[serde(rename = "24h")]
    Day,
    #[serde(rename = "7d")]
    Week,
}

impl Range {
    pub fn secs(self) -> i64 {
        match self {
            Range::Hour => 3600,
            Range::Day => DAY,
            Range::Week => 7 * DAY,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Stat {
    pub avg: f64,
    pub peak: f64,
}

impl Stat {
    fn of(values: impl Iterator<Item = f64>) -> Option<Self> {
        let (mut n, mut sum, mut peak) = (0u32, 0.0, 0.0f64);
        for v in values {
            n += 1;
            sum += v;
            peak = peak.max(v);
        }
        (n > 0).then(|| Stat {
            avg: round1(sum / f64::from(n)),
            peak,
        })
    }
}

/// The points of a stretch of time, taken together.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Bucket {
    /// Where it starts, Unix time in seconds.
    pub t: i64,
    pub cpu: Stat,
    pub mem: Stat,
    pub disks: BTreeMap<String, Stat>,
}

impl Bucket {
    fn of(t: i64, points: &[Point]) -> Option<Self> {
        let mut mounts: Vec<&String> = points.iter().flat_map(|p| p.disks.keys()).collect();
        mounts.sort();
        mounts.dedup();
        Some(Self {
            t,
            cpu: Stat::of(points.iter().map(|p| p.cpu))?,
            mem: Stat::of(points.iter().map(|p| p.mem))?,
            disks: mounts
                .into_iter()
                .filter_map(|m| {
                    let s = Stat::of(points.iter().filter_map(|p| p.disks.get(m).copied()))?;
                    Some((m.clone(), s))
                })
                .collect(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Series {
    pub since: i64,
    pub until: i64,
    /// Seconds per bucket.
    pub step: i64,
    /// Oldest first; stretches without any point are left out.
    pub buckets: Vec<Bucket>,
    /// Everything together; None: no points.
    pub total: Option<Bucket>,
}

/// Group `points` (oldest first) from the time before `until` into stretches
/// of `step` seconds.
pub fn series(points: &[Point], until: i64, range: Range, step: i64) -> Series {
    let since = until - range.secs();
    let from = points.partition_point(|p| p.t <= since);
    let to = points.partition_point(|p| p.t <= until).max(from);
    let points = &points[from..to];
    Series {
        since,
        until,
        step,
        buckets: points
            .chunk_by(|a, b| a.t.div_euclid(step) == b.t.div_euclid(step))
            .filter_map(|c| Bucket::of(c[0].t.div_euclid(step) * step, c))
            .collect(),
        total: Bucket::of(since, points),
    }
}

/// One file with JSON lines per connection.
#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn default_location() -> Result<Self> {
        Ok(Self::at(&crate::paths::data_dir()?.join("metrics")))
    }

    pub fn at(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
        }
    }

    /// Two connections never share a file, also where file names ignore case.
    fn file(&self, connection: &str) -> PathBuf {
        let mut safe = String::new();
        for b in connection.bytes() {
            match b {
                b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => safe.push(b.into()),
                _ => safe.push_str(&format!("%{b:02x}")),
            }
        }
        self.dir.join(format!("{safe}.jsonl"))
    }

    /// Oldest first, only what is within the retention period.
    pub fn load(&self, connection: &str) -> Result<Vec<Point>> {
        let path = self.file(connection);
        let text = match std::fs::read(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let since = chrono::Utc::now().timestamp() - RETENTION_DAYS * DAY;
        let mut points: Vec<Point> = String::from_utf8_lossy(&text)
            .lines()
            // A line cut off by a crash is skipped.
            .filter_map(|l| serde_json::from_str(l).ok())
            .filter(|p: &Point| p.t >= since)
            .collect();
        // The clock may have been set back.
        points.sort_by_key(|p| p.t);
        Ok(points)
    }

    pub fn append(&self, connection: &str, point: &Point) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let path = self.file(connection);
        if self.outdated(&path) {
            let mut text = String::new();
            for p in self.load(connection)? {
                text.push_str(&serde_json::to_string(&p)?);
                text.push('\n');
            }
            let tmp = path.with_extension("jsonl.tmp");
            let _ = std::fs::remove_file(&tmp);
            crate::paths::create_private(&tmp, text.as_bytes())?;
            std::fs::rename(tmp, &path)?;
        }
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        // In one write: the app and the command-line tool may both be at it.
        let line = format!("{}\n", serde_json::to_string(point)?);
        opts.open(&path)
            .and_then(|mut f| f.write_all(line.as_bytes()))
            .with_context(|| format!("writing {}", path.display()))
    }

    /// The oldest line is a day past the retention period (or not readable):
    /// this way the file is rewritten once a day, not for every point.
    fn outdated(&self, path: &Path) -> bool {
        let Ok(f) = std::fs::File::open(path) else {
            return false;
        };
        let mut first = String::new();
        let _ = std::io::BufReader::new(f).read_line(&mut first);
        let oldest = chrono::Utc::now().timestamp() - (RETENTION_DAYS + 1) * DAY;
        serde_json::from_str::<Point>(&first).map_or(!first.is_empty(), |p| p.t < oldest)
    }

    /// Delete the files of servers that are no longer checked, once
    /// everything in them is past the retention period.
    pub fn clean(&self) {
        let Ok(files) = std::fs::read_dir(&self.dir) else {
            return;
        };
        let keep = Duration::from_secs((RETENTION_DAYS * DAY) as u64);
        for f in files.flatten() {
            let old = f.metadata().and_then(|m| m.modified()).is_ok_and(|t| {
                SystemTime::now()
                    .duration_since(t)
                    .is_ok_and(|age| age > keep)
            });
            if old {
                let _ = std::fs::remove_file(f.path());
            }
        }
    }

    /// Keep the points of a connection that was renamed.
    pub fn rename(&self, old: &str, new: &str) -> Result<()> {
        let from = self.file(old);
        if from.exists() {
            std::fs::rename(from, self.file(new))?;
        }
        Ok(())
    }

    /// Another server may get the same name later.
    pub fn forget(&self, connection: &str) -> Result<()> {
        match std::fs::remove_file(self.file(connection)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(t: i64, cpu: f64) -> Point {
        Point {
            t,
            cpu,
            mem: 50.0,
            disks: [("/".to_string(), 40.0)].into(),
        }
    }

    fn temp(name: &str) -> Store {
        let dir =
            std::env::temp_dir().join(format!("termirustin-metrics-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Store::at(&dir)
    }

    #[test]
    fn groups_and_keeps_peaks() {
        let until = 1_000_000 * 60;
        let mut points = vec![
            point(until - 3600, 99.0), // just outside
            point(until - 590, 10.0),
            point(until - 550, 30.0),
            point(until - 5, 90.0),
            point(until + 60, 99.0), // the future
        ];
        points[3].disks.insert("/data".into(), 70.0);
        let s = series(&points, until, Range::Hour, 300);
        let got: Vec<_> = s
            .buckets
            .iter()
            .map(|b| (b.t - until, b.cpu.avg, b.cpu.peak))
            .collect();
        assert_eq!(got, [(-600, 20.0, 30.0), (-300, 90.0, 90.0)]);
        let total = s.total.unwrap();
        assert_eq!((total.cpu.avg, total.cpu.peak), (43.3, 90.0));
        assert_eq!(total.disks["/data"].avg, 70.0, "not counted where absent");
        assert_eq!(series(&[], until, Range::Week, 3600).total, None);
    }

    #[test]
    fn stores_and_drops_old_points() {
        let store = temp("store");
        let now = chrono::Utc::now().timestamp();
        assert!(store.load("web").unwrap().is_empty());
        for t in [now - 9 * DAY, now - 8 * DAY + 60, now - DAY, now] {
            store.append("web", &point(t, 1.0)).unwrap();
        }
        let times = |name| -> Vec<i64> {
            let points = store.load(name).unwrap();
            points.iter().map(|p| p.t - now).collect()
        };
        assert_eq!(times("web"), [-DAY, 0]);
        let text = std::fs::read_to_string(store.file("web")).unwrap();
        assert!(!text.contains(&(now - 9 * DAY).to_string()), "rewritten");

        // A line cut off by a crash costs no more than itself and the next.
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(store.file("web"))
            .unwrap();
        f.write_all(b"{\"t\":12").unwrap();
        store.append("web", &point(now + 1, 1.0)).unwrap();
        store.append("web", &point(now + 2, 1.0)).unwrap();
        assert_eq!(times("web"), [-DAY, 0, 2]);

        assert_ne!(store.file("Web"), store.file("web"));
        assert_ne!(store.file("a/b"), store.file("a_b"));
        store.rename("web", "Web 2").unwrap();
        assert!(times("web").is_empty());
        assert_eq!(times("Web 2").len(), 3);
        store.clean();
        assert_eq!(times("Web 2").len(), 3, "still in use");
        // Windows changes the date only of a file opened for writing.
        let f = std::fs::OpenOptions::new()
            .write(true)
            .open(store.file("Web 2"))
            .unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(8 * 86_400))
            .unwrap();
        drop(f);
        store.clean();
        assert!(!store.file("Web 2").exists());
        store.forget("Web 2").unwrap();
        std::fs::remove_dir_all(&store.dir).unwrap();
    }
}
