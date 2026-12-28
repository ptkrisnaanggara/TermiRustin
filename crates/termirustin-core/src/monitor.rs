//! Live server metrics from `/proc`, read over one SSH command per sample.
//!
//! CPU usage and network rates need two samples: take one with
//! [`Snapshot::parse`], wait, take another, then call [`Metrics::between`].

use std::collections::BTreeMap;

use anyhow::{Context, Result};

use crate::keys::posix;

/// One remote command that prints everything a snapshot needs, separated by
/// marker lines. It only reads files and runs `df`, `nproc` and `hostname`.
pub const SNAPSHOT_COMMAND: &str = "LC_ALL=C; \
echo '@@stat'; head -n1 /proc/stat; \
echo '@@meminfo'; cat /proc/meminfo; \
echo '@@loadavg'; cat /proc/loadavg; \
echo '@@netdev'; cat /proc/net/dev; \
echo '@@uptime'; cat /proc/uptime; \
echo '@@nproc'; nproc 2>/dev/null || getconf _NPROCESSORS_ONLN; \
echo '@@df'; df -Pk / | tail -n1; \
echo '@@disks'; df -Pkl 2>/dev/null || df -Pk 2>/dev/null; \
echo '@@hostname'; hostname; \
echo '@@container'; if [ -f /.dockerenv ] || [ -f /run/.containerenv ] \
  || grep -qE '/(docker|lxc|kubepods|containerd|libpod)' /proc/1/cgroup 2>/dev/null \
  || grep -qa 'container=' /proc/1/environ 2>/dev/null; then echo yes; fi; \
echo '@@cgroup'; if [ -f /sys/fs/cgroup/cpu.stat ]; then \
  echo \"cpu.max $(cat /sys/fs/cgroup/cpu.max 2>/dev/null)\"; grep '^usage_usec ' /sys/fs/cgroup/cpu.stat; \
  echo \"memory.current $(cat /sys/fs/cgroup/memory.current 2>/dev/null)\"; \
  echo \"memory.max $(cat /sys/fs/cgroup/memory.max 2>/dev/null)\"; \
  grep '^inactive_file ' /sys/fs/cgroup/memory.stat 2>/dev/null; fi; \
echo '@@end'";

/// Resource accounting of the container the shell runs in (cgroup v2).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Cgroup {
    pub usage_usec: u64,
    /// CPU limit in cores (`cpu.max` quota / period), if one is set.
    pub cpu_limit: Option<f64>,
    pub mem_current: u64,
    pub mem_max: Option<u64>,
    pub inactive_file: u64,
}

impl Cgroup {
    fn parse(text: &str) -> Option<Self> {
        let mut c = Cgroup::default();
        let mut seen = false;
        for line in text.lines() {
            let mut it = line.split_whitespace();
            let (Some(key), rest) = (it.next(), it.collect::<Vec<_>>()) else {
                continue;
            };
            match key {
                "usage_usec" => {
                    c.usage_usec = rest.first()?.parse().ok()?;
                    seen = true;
                }
                "cpu.max" => {
                    if let (Some(q), Some(p)) = (rest.first(), rest.get(1))
                        && let (Ok(q), Ok(p)) = (q.parse::<f64>(), p.parse::<f64>())
                        && p > 0.0
                    {
                        c.cpu_limit = Some(q / p);
                    }
                }
                "memory.current" => {
                    c.mem_current = rest.first().and_then(|v| v.parse().ok()).unwrap_or(0)
                }
                "memory.max" => c.mem_max = rest.first().and_then(|v| v.parse().ok()),
                "inactive_file" => {
                    c.inactive_file = rest.first().and_then(|v| v.parse().ok()).unwrap_or(0)
                }
                _ => {}
            }
        }
        seen.then_some(c)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CpuTimes {
    pub busy: u64,
    pub total: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct NetCounters {
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    pub hostname: String,
    pub cpu: CpuTimes,
    pub cpus: u32,
    pub mem_total_kb: u64,
    pub mem_available_kb: u64,
    pub swap_total_kb: u64,
    pub swap_free_kb: u64,
    pub load: [f64; 3],
    pub uptime_secs: f64,
    pub disk_total_kb: u64,
    pub disk_used_kb: u64,
    pub disk_avail_kb: u64,
    /// Every real disk, the root one first.
    pub disks: Vec<Disk>,
    /// Per interface that carries the server's own traffic, see
    /// [`counted_interfaces`].
    pub net: BTreeMap<String, NetCounters>,
    /// Set when the shell runs inside a container with cgroup v2 accounting.
    pub container: Option<Cgroup>,
}

impl Snapshot {
    pub fn parse(output: &str) -> Result<Self> {
        let sections = split_sections(output);
        let get = |name: &str| sections.get(name).map(String::as_str).unwrap_or("");
        let mut s = Snapshot::default();

        // cpu  user nice system idle iowait irq softirq steal guest guest_nice
        let cpu_line = get("stat").lines().next().context("missing /proc/stat")?;
        let fields: Vec<u64> = cpu_line
            .split_whitespace()
            .skip(1)
            .filter_map(|v| v.parse().ok())
            .collect();
        if fields.len() < 4 {
            anyhow::bail!("unexpected /proc/stat line: {cpu_line}");
        }
        // guest time is already counted in user; count the first 8 fields only.
        let total: u64 = fields.iter().take(8).sum();
        let idle = fields[3] + fields.get(4).copied().unwrap_or(0);
        s.cpu = CpuTimes {
            busy: total - idle,
            total,
        };

        for line in get("meminfo").lines() {
            let mut it = line.split_whitespace();
            let (Some(key), Some(val)) = (it.next(), it.next()) else {
                continue;
            };
            let val: u64 = val.parse().unwrap_or(0);
            match key {
                "MemTotal:" => s.mem_total_kb = val,
                "MemAvailable:" => s.mem_available_kb = val,
                "SwapTotal:" => s.swap_total_kb = val,
                "SwapFree:" => s.swap_free_kb = val,
                _ => {}
            }
        }

        let load: Vec<f64> = get("loadavg")
            .split_whitespace()
            .take(3)
            .filter_map(|v| v.parse().ok())
            .collect();
        if load.len() == 3 {
            s.load = [load[0], load[1], load[2]];
        }

        for line in get("netdev").lines().skip(2) {
            let Some((iface, rest)) = line.split_once(':') else {
                continue;
            };
            let iface = iface.trim();
            let nums: Vec<u64> = rest
                .split_whitespace()
                .filter_map(|v| v.parse().ok())
                .collect();
            if nums.len() >= 9 {
                s.net.insert(
                    iface.to_string(),
                    NetCounters {
                        rx_bytes: nums[0],
                        tx_bytes: nums[8],
                    },
                );
            }
        }

        let names: Vec<String> = s.net.keys().cloned().collect();
        let counted = counted_interfaces(&names);
        s.net.retain(|name, _| counted.contains(name));

        s.uptime_secs = get("uptime")
            .split_whitespace()
            .next()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0.0);
        s.cpus = get("nproc").trim().parse().unwrap_or(1);

        // Filesystem 1024-blocks Used Available Capacity Mounted
        let df: Vec<&str> = get("df").split_whitespace().collect();
        if df.len() >= 4 {
            s.disk_total_kb = df[1].parse().unwrap_or(0);
            s.disk_used_kb = df[2].parse().unwrap_or(0);
            s.disk_avail_kb = df[3].parse().unwrap_or(0);
        }
        s.disks = parse_disks(get("disks"));
        s.hostname = get("hostname").trim().to_string();
        if get("container").trim() == "yes" {
            s.container = Cgroup::parse(get("cgroup"));
        }
        Ok(s)
    }

    pub fn mem_used_kb(&self) -> u64 {
        self.mem_total_kb.saturating_sub(self.mem_available_kb)
    }
}

/// One mounted file system.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct Disk {
    pub mount: String,
    pub total_kb: u64,
    pub used_kb: u64,
    /// Of what users can fill, as `df` counts it.
    pub percent: f64,
}

/// The disks in `df -Pk` output, without memory-backed and read-only image
/// file systems. One that is mounted in several places is listed once.
fn parse_disks(df: &str) -> Vec<Disk> {
    const PSEUDO: [&str; 13] = [
        "tmpfs", "devtmpfs", "udev", "none", "shm", "run", "dev", "overlay", "efivarfs", "rootfs",
        "cgroup", "squashfs", "cgmfs",
    ];
    let mut found: Vec<(&str, Disk)> = Vec::new();
    for line in df.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        let [device, total, used, avail, _, mount @ ..] = f.as_slice() else {
            continue;
        };
        let (Ok(total_kb), Ok(used_kb), Ok(avail_kb)) =
            (total.parse(), used.parse::<u64>(), avail.parse::<u64>())
        else {
            continue; // the header, or a size `df` does not know
        };
        let mount = mount.join(" ");
        let hidden = PSEUDO.contains(device)
            || device.starts_with("/dev/loop")
            || ["/proc", "/sys", "/dev", "/run", "/snap"]
                .iter()
                .any(|d| mount == *d || mount.starts_with(&format!("{d}/")));
        if total_kb == 0 || mount.is_empty() || (hidden && mount != "/") {
            continue;
        }
        let disk = Disk {
            percent: pct(used_kb, used_kb + avail_kb),
            mount,
            total_kb,
            used_kb,
        };
        match found.iter_mut().find(|(d, _)| d == device) {
            Some((_, first)) if disk.mount.len() < first.mount.len() => *first = disk,
            Some(_) => {}
            None => found.push((device, disk)),
        }
    }
    let mut disks: Vec<Disk> = found.into_iter().map(|(_, d)| d).collect();
    disks.sort_by(|a, b| a.mount.cmp(&b.mount));
    disks
}

/// The interfaces to add up for a server's traffic. Loopback is not traffic,
/// and what goes through bridges, containers, tunnels, VLANs and bonds also
/// passes a real interface, where it would be counted a second time.
pub fn counted_interfaces(names: &[String]) -> Vec<String> {
    const VIRTUAL: [&str; 27] = [
        "docker",
        "veth",
        "br-",
        "virbr",
        "vnet",
        "vmbr",
        "fwbr",
        "fwpr",
        "fwln",
        "tap",
        "tun",
        "wg",
        "tailscale",
        "zt",
        "cni",
        "flannel",
        "cali",
        "cilium",
        "lxc",
        "lxdbr",
        "podman",
        "kube-",
        "nodelocaldns",
        "dummy",
        "ifb",
        "vxlan",
        "sit",
    ];
    let numbered = |name: &str, prefix: &str| {
        name.strip_prefix(prefix)
            .is_some_and(|n| n.starts_with(|c: char| c.is_ascii_digit()))
    };
    let real = |name: &str| {
        let vlan = name
            .split_once('.')
            .is_some_and(|(parent, _)| names.iter().any(|n| n == parent));
        !vlan
            && !VIRTUAL.iter().any(|v| name.starts_with(v))
            && !["br", "bond", "team"].iter().any(|p| numbered(name, p))
    };
    let outside: Vec<String> = names.iter().filter(|n| *n != "lo").cloned().collect();
    let counted: Vec<String> = outside.iter().filter(|n| real(n)).cloned().collect();
    // Only virtual ones (some containers): better those than nothing.
    if counted.is_empty() { outside } else { counted }
}

fn split_sections(output: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let mut current: Option<String> = None;
    for line in output.lines() {
        if let Some(name) = line.strip_prefix("@@") {
            current = Some(name.trim().to_string());
            continue;
        }
        if let Some(name) = &current {
            let entry: &mut String = map.entry(name.clone()).or_default();
            entry.push_str(line);
            entry.push('\n');
        }
    }
    map
}

/// Rates and percentages derived from two snapshots.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct Metrics {
    pub hostname: String,
    /// True when CPU and memory are the container's own numbers.
    pub in_container: bool,
    pub cpu_percent: f64,
    pub cpus: u32,
    pub mem_percent: f64,
    pub mem_used_kb: u64,
    pub mem_total_kb: u64,
    pub swap_percent: f64,
    pub disk_percent: f64,
    pub disk_used_kb: u64,
    pub disk_total_kb: u64,
    pub disks: Vec<Disk>,
    pub load: [f64; 3],
    pub uptime_secs: f64,
    pub rx_bytes_per_sec: f64,
    pub tx_bytes_per_sec: f64,
    pub rx_total: u64,
    pub tx_total: u64,
}

fn pct(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        0.0
    } else {
        part as f64 * 100.0 / whole as f64
    }
}

impl Metrics {
    /// Metrics for `cur`, with rates measured since `prev` over `secs` seconds.
    /// With no previous sample, CPU is averaged since boot and rates are zero.
    pub fn between(prev: Option<&Snapshot>, cur: &Snapshot, secs: f64) -> Self {
        let (busy, total) = match prev {
            Some(p) if cur.cpu.total > p.cpu.total => (
                cur.cpu.busy.saturating_sub(p.cpu.busy),
                cur.cpu.total - p.cpu.total,
            ),
            _ => (cur.cpu.busy, cur.cpu.total),
        };
        let rx_total: u64 = cur.net.values().map(|n| n.rx_bytes).sum();
        let tx_total: u64 = cur.net.values().map(|n| n.tx_bytes).sum();
        let (rx_rate, tx_rate) = match prev {
            Some(p) if secs > 0.0 => {
                let prx: u64 = p.net.values().map(|n| n.rx_bytes).sum();
                let ptx: u64 = p.net.values().map(|n| n.tx_bytes).sum();
                (
                    rx_total.saturating_sub(prx) as f64 / secs,
                    tx_total.saturating_sub(ptx) as f64 / secs,
                )
            }
            _ => (0.0, 0.0),
        };
        let mut cpu_percent = pct(busy, total);
        let (mut mem_used_kb, mut mem_total_kb) = (cur.mem_used_kb(), cur.mem_total_kb);
        let mut cpus = cur.cpus;
        if let Some(cg) = &cur.container {
            let cores = cg.cpu_limit.unwrap_or(cur.cpus as f64).max(0.01);
            if let (Some(pc), true) = (prev.and_then(|p| p.container.as_ref()), secs > 0.0) {
                let used = cg.usage_usec.saturating_sub(pc.usage_usec) as f64;
                cpu_percent = (used / (secs * 1e6 * cores) * 100.0).clamp(0.0, 100.0);
            } else if cur.uptime_secs > 0.0 {
                cpu_percent = 0.0;
            }
            mem_used_kb = cg.mem_current.saturating_sub(cg.inactive_file) / 1024;
            if let Some(max) = cg.mem_max {
                mem_total_kb = (max / 1024).min(cur.mem_total_kb.max(1));
            }
            cpus = cores.ceil() as u32;
        }
        Metrics {
            hostname: cur.hostname.clone(),
            in_container: cur.container.is_some(),
            cpu_percent,
            cpus,
            mem_percent: pct(mem_used_kb, mem_total_kb),
            mem_used_kb,
            mem_total_kb,
            swap_percent: pct(
                cur.swap_total_kb.saturating_sub(cur.swap_free_kb),
                cur.swap_total_kb,
            ),
            disk_percent: pct(cur.disk_used_kb, cur.disk_used_kb + cur.disk_avail_kb),
            disk_used_kb: cur.disk_used_kb,
            disk_total_kb: cur.disk_total_kb,
            disks: cur.disks.clone(),
            load: cur.load,
            uptime_secs: cur.uptime_secs,
            rx_bytes_per_sec: rx_rate,
            tx_bytes_per_sec: tx_rate,
            rx_total,
            tx_total,
        }
    }
}

/// Take one snapshot over an SSH session.
pub async fn sample(session: &crate::SshSession) -> Result<Snapshot> {
    let out = session.exec(&posix(SNAPSHOT_COMMAND)).await?;
    Snapshot::parse(&out.stdout_str()).context("the server does not look like Linux (no /proc)")
}

/// `1536` → `1.5 KiB`.
pub fn human_bytes(bytes: f64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut v = bytes;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{v:.0} {}", UNITS[i])
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

/// `93784` → `1d 2h 3m`.
pub fn human_duration(secs: f64) -> String {
    let s = secs as u64;
    let (d, h, m) = (s / 86400, (s % 86400) / 3600, (s % 3600) / 60);
    if d > 0 {
        format!("{d}d {h}h {m}m")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{m}m")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_output(user: u64, idle: u64, rx: u64, tx: u64) -> String {
        format!(
            "@@stat\ncpu  {user} 0 100 {idle} 50 0 0 0 0 0\n\
@@meminfo\nMemTotal:       8000000 kB\nMemFree:  1000000 kB\nMemAvailable:   6000000 kB\nSwapTotal: 1000 kB\nSwapFree: 250 kB\n\
@@loadavg\n0.50 0.40 0.30 1/200 1234\n\
@@netdev\nInter-|   Receive |  Transmit\n face |bytes packets\n    lo: 999 1 0 0 0 0 0 0 999 1 0 0 0 0 0 0\n  eth0: {rx} 10 0 0 0 0 0 0 {tx} 5 0 0 0 0 0 0\n\
@@uptime\n93784.12 1000.0\n@@nproc\n4\n\
@@df\n/dev/sda1 100000000 25000000 75000000 25% /\n@@hostname\nweb-1\n@@end\n"
        )
    }

    #[test]
    fn parse_and_rates() {
        let a = Snapshot::parse(&sample_output(1000, 8850, 1_000, 2_000)).unwrap();
        assert_eq!(a.hostname, "web-1");
        assert_eq!(a.cpus, 4);
        assert_eq!(a.load, [0.5, 0.4, 0.3]);
        assert_eq!(a.net.len(), 1, "loopback excluded");
        assert_eq!(a.mem_used_kb(), 2_000_000);

        let b = Snapshot::parse(&sample_output(1500, 9350, 11_000, 4_000)).unwrap();
        let m = Metrics::between(Some(&a), &b, 2.0);
        // 500 busy out of 1000 total since the last sample.
        assert!((m.cpu_percent - 50.0).abs() < 1e-9);
        assert!((m.mem_percent - 25.0).abs() < 1e-9);
        assert!((m.swap_percent - 75.0).abs() < 1e-9);
        assert!((m.disk_percent - 25.0).abs() < 1e-9);
        assert_eq!(m.rx_bytes_per_sec, 5_000.0);
        assert_eq!(m.tx_bytes_per_sec, 1_000.0);
    }

    #[test]
    fn real_disks_only() {
        let disks = parse_disks(
            "Filesystem 1024-blocks Used Available Capacity Mounted on\n\
             udev 100 0 100 0% /dev\ntmpfs 100 1 99 1% /run\n/dev/loop1 50 50 0 100% /snap/x/1\n\
             /dev/sdb1 1000 900 50 95% /mnt/my data\n/dev/sda1 100 40 60 40% /\n\
             /dev/sda1 100 40 60 40% /var/lib/docker\noverlay 100 40 60 40% /var/lib/docker/x\n\
             tank/home 10 1 9 10% /home\n/dev/sr0 0 0 0 - /cd\n",
        );
        let names: Vec<_> = disks.iter().map(|d| d.mount.as_str()).collect();
        assert_eq!(names, ["/", "/home", "/mnt/my data"]);
        assert!((disks[2].percent - 94.7).abs() < 0.1);
        // In a container the root is an overlay.
        assert_eq!(parse_disks("overlay 100 40 60 40% /\n").len(), 1);
    }

    #[test]
    fn traffic_is_counted_once() {
        let pick = |names: &[&str]| {
            counted_interfaces(&names.iter().map(|n| n.to_string()).collect::<Vec<_>>())
        };
        assert_eq!(
            pick(&[
                "lo", "eth0", "docker0", "veth12ab", "br-9f", "wg0", "eth0.100"
            ]),
            ["eth0"]
        );
        assert_eq!(pick(&["bond0", "eno1", "eno2", "br0"]), ["eno1", "eno2"]);
        assert_eq!(pick(&["enp3s0", "wlan0", "ens5"]).len(), 3);
        assert_eq!(pick(&["lo", "tun0"]), ["tun0"]);
    }

    #[test]
    fn container_numbers() {
        let cg = |usage: u64| {
            format!(
                "@@container\nyes\n@@cgroup\ncpu.max 50000 100000\nusage_usec {usage}\nmemory.current 314572800\nmemory.max 536870912\ninactive_file 104857600\n"
            )
        };
        let a = Snapshot::parse(&(sample_output(1000, 8850, 0, 0) + &cg(1_000_000))).unwrap();
        let b = Snapshot::parse(&(sample_output(1500, 9350, 0, 0) + &cg(1_500_000))).unwrap();
        let m = Metrics::between(Some(&a), &b, 2.0);
        assert!(m.in_container);
        // 0.5 s of CPU over 2 s with a 0.5-core limit = 50 %.
        assert!((m.cpu_percent - 50.0).abs() < 1e-9, "{}", m.cpu_percent);
        assert_eq!(m.mem_used_kb, 200 * 1024);
        assert_eq!(m.mem_total_kb, 512 * 1024);
        assert_eq!(m.cpus, 1);

        // A host (no container marker) ignores the root cgroup.
        let host = Snapshot::parse(
            &(sample_output(1000, 8850, 0, 0) + "@@container\n@@cgroup\nusage_usec 5\n"),
        )
        .unwrap();
        assert!(host.container.is_none());
    }

    #[test]
    fn rejects_non_linux() {
        assert!(Snapshot::parse("@@stat\n@@end\n").is_err());
    }

    #[test]
    fn humanize() {
        assert_eq!(human_bytes(1536.0), "1.5 KiB");
        assert_eq!(human_bytes(12.0), "12 B");
        assert_eq!(human_duration(93784.0), "1d 2h 3m");
    }
}

/// Static facts about a server, for the "Server specs" view. Every field is
/// best effort: an empty string means the server did not say.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Specs {
    /// `ID` from /etc/os-release, e.g. "ubuntu", "debian", "alpine".
    pub os_id: String,
    /// `PRETTY_NAME`, e.g. "Ubuntu 24.04.1 LTS".
    pub os_name: String,
    pub kernel: String,
    pub arch: String,
    pub hostname: String,
    pub cpu_model: String,
    pub cpus: u32,
    pub mem_total_kb: u64,
    /// systemd-detect-virt's answer ("kvm", "docker", "none", …).
    pub virtualization: String,
}

const SPECS_SCRIPT: &str = r#"
. /etc/os-release 2>/dev/null
echo "id=$ID"
echo "name=$PRETTY_NAME"
echo "kernel=$(uname -sr)"
echo "arch=$(uname -m)"
echo "hostname=$(hostname 2>/dev/null || uname -n)"
echo "cpu=$(grep -m1 'model name' /proc/cpuinfo 2>/dev/null | cut -d: -f2- | sed 's/^ *//')"
echo "cpus=$(nproc 2>/dev/null || getconf _NPROCESSORS_ONLN)"
echo "mem=$(awk '/^MemTotal:/ {print $2}' /proc/meminfo 2>/dev/null)"
echo "virt=$(systemd-detect-virt 2>/dev/null)"
"#;

/// Read the server's OS, kernel, CPU and memory size (one exec, read-only).
pub async fn specs(session: &crate::SshSession) -> Result<Specs> {
    let out = session.exec(&posix(SPECS_SCRIPT)).await?;
    Ok(parse_specs(&String::from_utf8_lossy(&out.stdout)))
}

pub fn parse_specs(text: &str) -> Specs {
    let mut s = Specs::default();
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = v.trim().trim_matches('"').to_string();
        match k {
            "id" => s.os_id = v.to_lowercase(),
            "name" => s.os_name = v,
            "kernel" => s.kernel = v,
            "arch" => s.arch = v,
            "hostname" => s.hostname = v,
            "cpu" => s.cpu_model = v,
            "cpus" => s.cpus = v.parse().unwrap_or(0),
            "mem" => s.mem_total_kb = v.parse().unwrap_or(0),
            "virt" => s.virtualization = v,
            _ => {}
        }
    }
    s
}

#[cfg(test)]
mod specs_tests {
    #[cfg(target_os = "linux")]
    #[test]
    fn asks_any_login_shell() {
        for shell in ["sh", "bash", "zsh", "fish"] {
            let run = |script: &str| {
                let out = std::process::Command::new(shell)
                    .args(["-c", &super::posix(script)])
                    .output();
                // Not every shell is installed everywhere.
                out.ok().map(|o| String::from_utf8(o.stdout).unwrap())
            };
            let Some(text) = run(super::SNAPSHOT_COMMAND) else {
                continue;
            };
            let s = super::Snapshot::parse(&text).unwrap_or_else(|e| panic!("{shell}: {e:#}"));
            assert!(s.cpu.total > 0 && s.mem_total_kb > 0, "{shell}");
            let specs = super::parse_specs(&run(super::SPECS_SCRIPT).unwrap());
            assert!(!specs.os_name.is_empty(), "{shell}: {specs:?}");
        }
    }

    #[test]
    fn parses_specs() {
        let s = super::parse_specs(
            "id=ubuntu\nname=Ubuntu 24.04.1 LTS\nkernel=Linux 6.8.0\narch=x86_64\n\
             hostname=web-1\ncpu=AMD EPYC 7B13\ncpus=8\nmem=16318412\nvirt=kvm\n",
        );
        assert_eq!(s.os_id, "ubuntu");
        assert_eq!(s.os_name, "Ubuntu 24.04.1 LTS");
        assert_eq!(s.cpus, 8);
        assert_eq!(s.mem_total_kb, 16318412);
        assert_eq!(s.virtualization, "kvm");
        let empty = super::parse_specs("cpus=\nmem=\n");
        assert_eq!(empty.cpus, 0);
    }
}
