//! Docker and Docker Compose over SSH.
//!
//! Commands are built from validated names only, so nothing a container or
//! project is called can inject shell syntax.

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Container {
    #[serde(rename = "ID", default)]
    pub id: String,
    #[serde(rename = "Names", default)]
    pub names: String,
    #[serde(rename = "Image", default)]
    pub image: String,
    #[serde(rename = "State", default)]
    pub state: String,
    #[serde(rename = "Status", default)]
    pub status: String,
    #[serde(rename = "Ports", default)]
    pub ports: String,
    /// From the `com.docker.compose.project` label, when set.
    #[serde(skip_deserializing, default)]
    pub compose_project: Option<String>,
    #[serde(rename = "Labels", default, skip_serializing)]
    labels: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ContainerStats {
    #[serde(rename = "Name", default)]
    pub name: String,
    #[serde(rename = "CPUPerc", default)]
    pub cpu: String,
    #[serde(rename = "MemUsage", default)]
    pub mem_usage: String,
    #[serde(rename = "MemPerc", default)]
    pub mem_percent: String,
    #[serde(rename = "NetIO", default)]
    pub net_io: String,
    #[serde(rename = "BlockIO", default)]
    pub block_io: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ComposeProject {
    #[serde(rename = "Name", default)]
    pub name: String,
    #[serde(rename = "Status", default)]
    pub status: String,
    #[serde(rename = "ConfigFiles", default)]
    pub config_files: String,
}

pub const PS_COMMAND: &str = "docker ps -a --no-trunc --format '{{json .}}'";
pub const STATS_COMMAND: &str = "docker stats --no-stream --format '{{json .}}'";
pub const COMPOSE_LS_COMMAND: &str = "docker compose ls -a --format json";

/// Parse `docker ps --format '{{json .}}'` output (one JSON object per line).
pub fn parse_ps(output: &str) -> Vec<Container> {
    json_lines::<Container>(output)
        .into_iter()
        .map(|mut c| {
            c.compose_project = c
                .labels
                .split(',')
                .find_map(|kv| kv.strip_prefix("com.docker.compose.project="))
                .map(str::to_string);
            if c.id.len() > 12 {
                c.id.truncate(12);
            }
            c
        })
        .collect()
}

pub fn parse_stats(output: &str) -> Vec<ContainerStats> {
    json_lines(output)
}

/// `docker compose ls --format json` prints a single JSON array.
pub fn parse_compose_ls(output: &str) -> Vec<ComposeProject> {
    serde_json::from_str(output.trim()).unwrap_or_default()
}

fn json_lines<T: for<'de> Deserialize<'de>>(output: &str) -> Vec<T> {
    output
        .lines()
        .filter(|l| l.trim_start().starts_with('{'))
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// Container and project names Docker allows: `[a-zA-Z0-9][a-zA-Z0-9_.-]*`.
pub fn validate_name(name: &str) -> Result<&str> {
    let ok = !name.is_empty()
        && name.len() <= 128
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c));
    if !ok {
        bail!("'{name}' is not a valid container or project name");
    }
    Ok(name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Start,
    Stop,
    Restart,
}

impl Action {
    fn verb(self) -> &'static str {
        match self {
            Action::Start => "start",
            Action::Stop => "stop",
            Action::Restart => "restart",
        }
    }
}

pub fn container_action_command(action: Action, container: &str) -> Result<String> {
    Ok(format!(
        "docker {} {}",
        action.verb(),
        validate_name(container)?
    ))
}

pub fn logs_command(container: &str, tail: u32) -> Result<String> {
    Ok(format!(
        "docker logs --tail {tail} --timestamps {} 2>&1",
        validate_name(container)?
    ))
}

/// Start/stop/restart every service of a Compose project as a group.
pub fn compose_action_command(action: Action, project: &str) -> Result<String> {
    let p = validate_name(project)?;
    Ok(match action {
        Action::Start => format!("docker compose -p {p} start"),
        Action::Stop => format!("docker compose -p {p} stop"),
        Action::Restart => format!("docker compose -p {p} restart"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ps_and_compose_label() {
        let out = r#"{"Command":"\"nginx\"","ID":"0123456789abcdef0123","Image":"nginx:1.27","Labels":"com.docker.compose.project=shop,com.docker.compose.service=web","Names":"shop-web-1","Ports":"0.0.0.0:80->80/tcp","State":"running","Status":"Up 3 hours"}
{"ID":"fedcba987654","Image":"redis","Labels":"","Names":"cache","Ports":"","State":"exited","Status":"Exited (0) 2 days ago"}
warning: not json
"#;
        let cs = parse_ps(out);
        assert_eq!(cs.len(), 2);
        assert_eq!(cs[0].id, "0123456789ab");
        assert_eq!(cs[0].compose_project.as_deref(), Some("shop"));
        assert_eq!(cs[1].compose_project, None);
        assert_eq!(cs[1].state, "exited");
    }

    #[test]
    fn parses_compose_ls() {
        let p = parse_compose_ls(
            r#"[{"Name":"shop","Status":"running(2)","ConfigFiles":"/srv/shop/compose.yml"}]"#,
        );
        assert_eq!(p[0].name, "shop");
        assert!(parse_compose_ls("garbage").is_empty());
    }

    #[test]
    fn refuses_injection() {
        assert!(container_action_command(Action::Stop, "web; rm -rf /").is_err());
        assert!(logs_command("$(id)", 10).is_err());
        assert!(validate_name("-flag").is_err());
        assert_eq!(
            compose_action_command(Action::Restart, "shop").unwrap(),
            "docker compose -p shop restart"
        );
    }
}
