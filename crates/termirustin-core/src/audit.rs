//! Append-only log of everything AI agents do through the Agent Bridge.
//! One JSON object per line.

use std::io::Write;
use std::path::Path;

use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub time: String,
    pub agent: String,
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<String>,
    pub arguments: serde_json::Value,
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_status: Option<u32>,
    /// The start of what the agent received back, so the user can see it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_preview: Option<String>,
}

impl Entry {
    pub fn new(
        agent: &str,
        tool: &str,
        connection: Option<&str>,
        arguments: serde_json::Value,
    ) -> Self {
        Self {
            time: chrono::Local::now().to_rfc3339(),
            agent: agent.to_string(),
            tool: tool.to_string(),
            connection: connection.map(str::to_string),
            arguments,
            outcome: String::new(),
            exit_status: None,
            output_preview: None,
        }
    }
}

/// Keep at most `max` bytes of `text`, cut on a character boundary.
pub fn preview(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

pub fn append(path: &Path, entry: &Entry) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    // One write, so entries written at the same time do not mix.
    let mut line = serde_json::to_string(entry)?;
    line.push('\n');
    f.write_all(line.as_bytes())?;
    Ok(())
}

/// The last `n` entries, oldest first.
pub fn tail(path: &Path, n: usize) -> Result<Vec<Entry>> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Ok(Vec::new());
    };
    let entries: Vec<Entry> = text
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let skip = entries.len().saturating_sub(n);
    Ok(entries.into_iter().skip(skip).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_and_tail() {
        let path = std::env::temp_dir().join(format!("trs-audit-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&path);
        for i in 0..5 {
            let mut e = Entry::new(
                "claude-code",
                "run_command",
                Some("web"),
                serde_json::json!({"command": format!("echo {i}")}),
            );
            e.outcome = "ok".into();
            e.exit_status = Some(0);
            append(&path, &e).unwrap();
        }
        let t = tail(&path, 2).unwrap();
        assert_eq!(t.len(), 2);
        assert_eq!(t[1].arguments["command"], "echo 4");
        let _ = std::fs::remove_file(&path);
    }
}
