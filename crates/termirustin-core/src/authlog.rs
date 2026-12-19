//! Read-only analysis of SSH authentication logs.
//!
//! Flags addresses with many failed logins, and — more importantly — any
//! address that logged in successfully after failing many times, which is
//! what a successful brute-force attack looks like.

use std::collections::BTreeMap;

/// Reads the last lines of the SSH log via journald, falling back to the
/// classic log files. Nothing is changed on the server. Reading these logs
/// usually needs root or membership in `adm`/`systemd-journal`.
pub const LOG_COMMAND: &str = "journalctl -u ssh -u sshd --no-pager -o short -n 20000 2>/dev/null | grep -i sshd \
|| tail -n 20000 /var/log/auth.log 2>/dev/null \
|| tail -n 20000 /var/log/secure 2>/dev/null";

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct IpReport {
    pub ip: String,
    pub failures: u32,
    pub invalid_users: u32,
    pub successes: u32,
    /// User names tried, most frequent first (at most 10).
    pub users_tried: Vec<String>,
    pub accepted_users: Vec<String>,
    pub first_seen: String,
    pub last_seen: String,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct Report {
    pub lines_read: usize,
    pub total_failures: u32,
    pub total_successes: u32,
    /// Addresses with at least `threshold` failures, worst first.
    pub suspicious: Vec<IpReport>,
    /// Addresses that succeeded after at least `threshold` failures.
    pub likely_compromised: Vec<IpReport>,
    /// Every successful login: (time, user, ip, method).
    pub accepted: Vec<(String, String, String, String)>,
}

#[derive(Default)]
struct Acc {
    failures: u32,
    invalid: u32,
    successes: u32,
    users: BTreeMap<String, u32>,
    accepted_users: Vec<String>,
    first: String,
    last: String,
}

/// Analyse log text. `threshold` is how many failures make an address suspicious.
pub fn analyze(log: &str, threshold: u32) -> Report {
    let mut per_ip: BTreeMap<String, Acc> = BTreeMap::new();
    let mut report = Report::default();

    for line in log.lines() {
        report.lines_read += 1;
        let Some(event) = parse_line(line) else {
            continue;
        };
        let acc = per_ip.entry(event.ip.clone()).or_default();
        if acc.first.is_empty() {
            acc.first = event.time.clone();
        }
        acc.last = event.time.clone();
        match event.kind {
            Kind::Failed { invalid } => {
                acc.failures += 1;
                if invalid {
                    acc.invalid += 1;
                }
                report.total_failures += 1;
                *acc.users.entry(event.user).or_default() += 1;
            }
            Kind::Accepted { method } => {
                acc.successes += 1;
                report.total_successes += 1;
                if !acc.accepted_users.contains(&event.user) {
                    acc.accepted_users.push(event.user.clone());
                }
                report
                    .accepted
                    .push((event.time, event.user, event.ip, method));
            }
        }
    }

    for (ip, acc) in per_ip {
        if acc.failures < threshold {
            continue;
        }
        let mut users: Vec<(String, u32)> = acc.users.into_iter().collect();
        users.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let r = IpReport {
            ip,
            failures: acc.failures,
            invalid_users: acc.invalid,
            successes: acc.successes,
            users_tried: users.into_iter().take(10).map(|(u, _)| u).collect(),
            accepted_users: acc.accepted_users,
            first_seen: acc.first,
            last_seen: acc.last,
        };
        if r.successes > 0 {
            report.likely_compromised.push(r.clone());
        }
        report.suspicious.push(r);
    }
    report
        .suspicious
        .sort_by_key(|r| std::cmp::Reverse(r.failures));
    report
        .likely_compromised
        .sort_by_key(|r| std::cmp::Reverse(r.failures));
    report
}

enum Kind {
    Failed { invalid: bool },
    Accepted { method: String },
}

struct Event {
    time: String,
    user: String,
    ip: String,
    kind: Kind,
}

fn parse_line(line: &str) -> Option<Event> {
    // Syslog lines start with "Mon DD HH:MM:SS"; ISO lines with a timestamp token.
    let time = timestamp(line);

    if let Some(rest) =
        after(line, "Failed password for ").or_else(|| after(line, "Failed publickey for "))
    {
        let (invalid, rest) = match rest.strip_prefix("invalid user ") {
            Some(r) => (true, r),
            None => (false, rest),
        };
        let (user, ip) = user_and_ip(rest)?;
        return Some(Event {
            time,
            user,
            ip,
            kind: Kind::Failed { invalid },
        });
    }
    if let Some(rest) = after(line, "Invalid user ") {
        // "Invalid user admin from 1.2.3.4 port 5555" — counted as a failure
        // only if no "Failed password" line follows, which we cannot know, so
        // these are skipped to avoid counting the same attempt twice.
        let _ = rest;
        return None;
    }
    for method in ["password", "publickey", "keyboard-interactive/pam"] {
        if let Some(rest) = after(line, &format!("Accepted {method} for ")) {
            let (user, ip) = user_and_ip(rest)?;
            return Some(Event {
                time,
                user,
                ip,
                kind: Kind::Accepted {
                    method: method.into(),
                },
            });
        }
    }
    None
}

fn after<'a>(line: &'a str, marker: &str) -> Option<&'a str> {
    line.find(marker).map(|i| &line[i + marker.len()..])
}

fn user_and_ip(rest: &str) -> Option<(String, String)> {
    let (user, after_from) = rest.split_once(" from ")?;
    let ip = after_from.split_whitespace().next()?;
    Some((user.trim().to_string(), ip.to_string()))
}

fn timestamp(line: &str) -> String {
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts
        .first()
        .is_some_and(|p| p.len() >= 19 && p.as_bytes()[4] == b'-')
    {
        return parts[0].to_string();
    }
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    if parts.len() >= 3 && MONTHS.contains(&parts[0]) {
        return parts[..3].join(" ");
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "\
Dec 18 10:00:01 web sshd[1]: Failed password for root from 203.0.113.9 port 4000 ssh2
Dec 18 10:00:02 web sshd[1]: Failed password for invalid user admin from 203.0.113.9 port 4001 ssh2
Dec 18 10:00:03 web sshd[1]: Failed password for root from 203.0.113.9 port 4002 ssh2
Dec 18 10:00:04 web sshd[1]: Accepted password for root from 203.0.113.9 port 4003 ssh2
Dec 18 10:01:00 web sshd[2]: Failed password for invalid user test from 198.51.100.7 port 1 ssh2
Dec 18 10:01:01 web sshd[2]: Failed password for invalid user oracle from 198.51.100.7 port 2 ssh2
Dec 18 10:01:02 web sshd[2]: Failed password for invalid user test from 198.51.100.7 port 3 ssh2
Dec 18 11:00:00 web sshd[3]: Accepted publickey for deploy from 192.0.2.1 port 5 ssh2: ED25519 SHA256:abc
Dec 18 11:00:01 web sshd[3]: Invalid user x from 192.0.2.50 port 6
2026-12-18T12:00:00.000000+00:00 web sshd[4]: Failed password for bob from 192.0.2.77 port 7 ssh2
";

    #[test]
    fn finds_brute_force_success() {
        let r = analyze(LOG, 3);
        assert_eq!(r.total_failures, 7);
        assert_eq!(r.total_successes, 2);
        assert_eq!(r.suspicious.len(), 2);
        assert_eq!(r.likely_compromised.len(), 1);
        let bad = &r.likely_compromised[0];
        assert_eq!(bad.ip, "203.0.113.9");
        assert_eq!(bad.accepted_users, vec!["root"]);
        assert_eq!(bad.users_tried[0], "root");
        assert_eq!(bad.first_seen, "Dec 18 10:00:01");

        let scanner = r
            .suspicious
            .iter()
            .find(|s| s.ip == "198.51.100.7")
            .unwrap();
        assert_eq!(scanner.invalid_users, 3);
        assert_eq!(scanner.users_tried, vec!["test", "oracle"]);
        assert_eq!(r.accepted[1].3, "publickey");
    }

    #[test]
    fn iso_timestamps() {
        let r = analyze(LOG, 1);
        let bob = r.suspicious.iter().find(|s| s.ip == "192.0.2.77").unwrap();
        assert_eq!(bob.first_seen, "2026-12-18T12:00:00.000000+00:00");
        // sshd -E logs have no timestamp at all.
        let r = analyze(
            "sshd[9]: Failed password for root from 10.0.0.1 port 1 ssh2",
            1,
        );
        assert_eq!(r.suspicious[0].first_seen, "");
    }
}
