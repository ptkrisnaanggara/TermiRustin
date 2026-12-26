//! Agent Bridge: an MCP server (JSON-RPC 2.0 over stdio) that lets AI agents
//! such as Claude Code or Codex work on your servers, under these rules:
//!
//! * An agent sees and uses only connections you marked with
//!   `termirustin agent allow <name>` (off by default, revocable).
//! * Passwords and private keys never reach the agent. The bridge logs in
//!   with your ssh-agent or unencrypted default keys and never prompts.
//! * Only hosts already in `known_hosts` are accepted.
//! * Every call, allowed or refused, is appended to the audit log
//!   (`termirustin agent log`).
//! * Each agent must be approved by name (`termirustin agent approve NAME`).
//! * `--read-only` removes the `run_command` tool; `termirustin agent access`
//!   does that for one connection, or makes destructive commands wait until
//!   the user approves them in the app or the workspace.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use termirustin_core::access::{self, AgentAccess};
use termirustin_core::ssh::{ConnectOptions, NoPrompt};
use termirustin_core::{
    HostKeyPolicy, SshSession, Store, agents, audit, authlog, docker, monitor, paths, sftp,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

const SUPPORTED_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const MAX_OUTPUT: usize = 100 * 1024;
/// How long the user has to answer, on top of the command's own time limit.
const APPROVAL_TIME: Duration = Duration::from_secs(300);

/// One connection's session, once it is open.
type Slot = tokio::sync::Mutex<Option<Arc<SshSession>>>;

pub struct Bridge {
    read_only: bool,
    skip_approval: bool,
    /// Run commands in a running workspace's tab when there is one.
    use_workspace: bool,
    agent: Mutex<String>,
    /// Per connection, locked while connecting so that is done once.
    sessions: Mutex<HashMap<String, Arc<Slot>>>,
    /// Per connection: commands in the workspace share a tab, one at a time.
    turns: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Calls being worked on, by request id, to cancel them.
    running: Mutex<HashMap<String, oneshot::Sender<()>>>,
    /// Held while the list of agents is read and changed.
    registry: Mutex<()>,
    audit_path: std::path::PathBuf,
}

impl Bridge {
    pub fn new(read_only: bool) -> Result<Self> {
        Ok(Self {
            read_only,
            skip_approval: false,
            use_workspace: true,
            agent: Mutex::new("unknown-agent".into()),
            sessions: Default::default(),
            turns: Default::default(),
            running: Default::default(),
            registry: Default::default(),
            audit_path: paths::agent_audit_log()?,
        })
    }

    /// Answer requests until stdin closes. Tool calls run side by side, so a
    /// long one does not hold up the others and can be cancelled.
    pub async fn serve_stdio(self) -> Result<()> {
        let mut lines = BufReader::new(tokio::io::stdin()).lines();
        let (replies, mut to_write) = mpsc::unbounded_channel::<Value>();
        let writer = tokio::spawn(async move {
            let mut stdout = tokio::io::stdout();
            while let Some(reply) = to_write.recv().await {
                let line = format!("{reply}\n");
                stdout.write_all(line.as_bytes()).await?;
                stdout.flush().await?;
            }
            std::io::Result::Ok(())
        });
        let mut calls = tokio::task::JoinSet::new();
        eprintln!(
            "termirustin agent bridge ready{}",
            if self.read_only { " (read-only)" } else { "" }
        );
        let bridge = Arc::new(self);
        while let Some(line) = lines.next_line().await? {
            while calls.try_join_next().is_some() {}
            if line.trim().is_empty() {
                continue;
            }
            let msg = match serde_json::from_str::<Value>(&line) {
                Ok(msg) => msg,
                Err(e) => {
                    let text = format!("parse error: {e}");
                    let _ = replies.send(error_response(Value::Null, -32700, &text));
                    continue;
                }
            };
            let is_call = msg.get("method").and_then(Value::as_str) == Some("tools/call");
            let cancel = bridge.register(&msg);
            let (bridge, replies) = (bridge.clone(), replies.clone());
            let work = async move {
                if let Some(reply) = bridge.answer(msg, cancel).await {
                    let _ = replies.send(reply);
                }
            };
            if is_call {
                calls.spawn(work);
            } else {
                work.await;
            }
        }
        while calls.join_next().await.is_some() {}
        drop(replies);
        writer.await??;
        Ok(())
    }

    /// Handle one JSON-RPC message. Notifications get no reply.
    #[cfg(test)]
    async fn handle(&self, msg: Value) -> Option<Value> {
        let cancel = self.register(&msg);
        self.answer(msg, cancel).await
    }

    /// Note a call before work on it starts, so that it can be cancelled.
    fn register(&self, msg: &Value) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        if let Some(id) = msg.get("id")
            && msg.get("method").and_then(Value::as_str) == Some("tools/call")
        {
            self.running.lock().unwrap().insert(id.to_string(), tx);
        }
        rx
    }

    async fn answer(&self, msg: Value, cancel: oneshot::Receiver<()>) -> Option<Value> {
        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let params = msg.get("params").cloned().unwrap_or(json!({}));
        if method == "notifications/cancelled"
            && let Some(call) = params.get("requestId")
            && let Some(tx) = self.running.lock().unwrap().remove(&call.to_string())
        {
            let _ = tx.send(());
        }
        let id = id?; // notifications (initialized, cancelled, …) need no answer

        let result = match method {
            "initialize" => Ok(self.initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": self.tools() })),
            "tools/call" => {
                let result = self.call_tool(&params, cancel).await;
                self.running.lock().unwrap().remove(&id.to_string());
                Ok(result?) // a cancelled call gets no answer
            }
            _ => Err((-32601, format!("method not found: {method}"))),
        };
        Some(match result {
            Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
            Err((code, m)) => error_response(id, code, &m),
        })
    }

    fn initialize(&self, params: &Value) -> Value {
        if let Some(name) = params.pointer("/clientInfo/name").and_then(Value::as_str) {
            *self.agent.lock().unwrap() =
                name.chars().filter(|c| !c.is_control()).take(64).collect();
        }
        let requested = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or("");
        let version = if SUPPORTED_VERSIONS.contains(&requested) {
            requested
        } else {
            SUPPORTED_VERSIONS[0]
        };
        json!({
            "protocolVersion": version,
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "termirustin", "version": env!("CARGO_PKG_VERSION") },
            "instructions": "Tools to inspect and operate the user's SSH servers. Only connections the user \
                allowed are listed; call list_connections first. Every call is logged and shown to the user. \
                Prefer read-only tools; explain destructive commands before running them."
        })
    }

    fn tools(&self) -> Vec<Value> {
        let conn =
            json!({ "type": "string", "description": "Connection name from list_connections" });
        let mut tools = vec![
            tool(
                "list_connections",
                "List the SSH connections the user allowed agents to use.",
                json!({}),
                vec![],
            ),
            tool(
                "server_metrics",
                "CPU, memory, swap, disk, load and network rates of a Linux server (two samples, 1 s apart).",
                json!({ "connection": conn }),
                vec!["connection"],
            ),
            tool(
                "list_directory",
                "List a remote directory over SFTP.",
                json!({ "connection": conn, "path": { "type": "string", "description": "Remote path; default is the home directory" } }),
                vec!["connection"],
            ),
            tool(
                "read_file",
                "Read the beginning of a remote text file over SFTP.",
                json!({ "connection": conn, "path": { "type": "string" }, "max_bytes": { "type": "integer", "minimum": 1, "maximum": 1048576, "default": 65536 } }),
                vec!["connection", "path"],
            ),
            tool(
                "docker_containers",
                "List Docker containers (all states) with image, status, ports and Compose project.",
                json!({ "connection": conn }),
                vec!["connection"],
            ),
            tool(
                "ssh_security_audit",
                "Read-only analysis of the server's SSH auth log: failing IPs and likely successful brute-force logins. Needs log read permission.",
                json!({ "connection": conn, "threshold": { "type": "integer", "minimum": 1, "default": 5 } }),
                vec!["connection"],
            ),
        ];
        if !self.read_only {
            tools.push(tool("run_command", "Run a shell command on the server and return stdout, stderr and exit status. Logged and visible to the user.",
                json!({ "connection": conn, "command": { "type": "string" }, "timeout_seconds": { "type": "integer", "minimum": 1, "maximum": 3600, "default": 60 } }),
                vec!["connection", "command"]));
        }
        tools
    }

    fn agent(&self) -> String {
        self.agent.lock().unwrap().clone()
    }

    /// None when the agent cancelled the call.
    async fn call_tool(&self, params: &Value, cancel: oneshot::Receiver<()>) -> Option<Value> {
        let agent = self.agent();
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let args = params.get("arguments").cloned().unwrap_or(json!({}));
        let connection = args
            .get("connection")
            .and_then(Value::as_str)
            .map(str::to_string);
        let mut entry = audit::Entry::new(&agent, &name, connection.as_deref(), args.clone());
        let started = Instant::now();

        let mut cancelled = false;
        let outcome = match self.check_approved() {
            // Dropping the work also stops its command on the server.
            Ok(()) => tokio::select! {
                r = self.dispatch(&name, &args, &mut entry) => r,
                Ok(()) = cancel => {
                    cancelled = true;
                    Err(anyhow!("cancelled by the agent"))
                }
            },
            Err(e) => Err(e),
        };
        if let Ok(text) = &outcome {
            entry.output_preview = Some(audit::preview(text, 2048));
        }
        entry.outcome = match &outcome {
            Ok(_) => format!("ok ({} ms)", started.elapsed().as_millis()),
            Err(e) => format!("error: {e:#}"),
        };
        if let Err(e) = audit::append(&self.audit_path, &entry) {
            eprintln!("could not write audit log: {e:#}");
        }
        eprintln!(
            "[{}] {} {} → {}",
            agent,
            name,
            connection.unwrap_or_default(),
            entry.outcome
        );

        if cancelled {
            return None;
        }
        Some(match outcome {
            Ok(text) => json!({ "content": [{ "type": "text", "text": text }], "isError": false }),
            Err(e) => {
                json!({ "content": [{ "type": "text", "text": format!("{e:#}") }], "isError": true })
            }
        })
    }

    /// Agents must be approved by name before any tool works.
    fn check_approved(&self) -> Result<()> {
        if self.skip_approval {
            return Ok(());
        }
        let agent = self.agent();
        let _one_at_a_time = self.registry.lock().unwrap();
        let mut reg = agents::Registry::load_default()?;
        if reg.is_approved(&agent) {
            return Ok(());
        }
        if reg.note_pending(&agent) {
            let _ = reg.save();
        }
        bail!(
            "agent '{agent}' is not approved for TermiRustin yet. Ask the user to run: termirustin agent approve {agent}"
        )
    }

    async fn dispatch(&self, name: &str, args: &Value, entry: &mut audit::Entry) -> Result<String> {
        match name {
            "list_connections" => {
                let store = Store::load_default()?;
                let list: Vec<Value> = store
                    .search("")
                    .into_iter()
                    .filter(|c| c.agent_allowed)
                    .map(|c| json!({ "name": c.name, "destination": c.destination(), "group": c.group, "access": c.agent_access, "tags": c.tags, "notes": c.notes }))
                    .collect();
                Ok(serde_json::to_string_pretty(&list)?)
            }
            "run_command" if !self.read_only => {
                let command = str_arg(args, "command")?;
                let timeout = args
                    .get("timeout_seconds")
                    .and_then(Value::as_u64)
                    .unwrap_or(60)
                    .clamp(1, 3600);
                let connection = allowed_connection(str_arg(args, "connection")?)?;
                if connection.agent_access == AgentAccess::ReadOnly {
                    bail!(
                        "agents may only read on '{}': commands are off. Use the other tools.",
                        connection.name
                    );
                }
                let ask = access::needs_approval(&connection, command);
                if self.use_workspace {
                    let mut req = crate::agent_link::WireRequest {
                        agent: self.agent(),
                        connection: connection.name.clone(),
                        command: command.to_string(),
                        ask_command: None,
                    };
                    let mut wait = Duration::from_secs(timeout);
                    if ask.is_some() {
                        req.ask_command = Some(std::mem::take(&mut req.command));
                        wait += APPROVAL_TIME;
                    }
                    let turn = {
                        let mut turns = self.turns.lock().unwrap();
                        turns.entry(connection.name.clone()).or_default().clone()
                    };
                    let _turn = turn.lock().await;
                    if let Some(reply) = crate::agent_link::run_in_workspace(&req, wait).await? {
                        if let Some(err) = reply.error {
                            bail!(err);
                        }
                        entry.exit_status = reply.exit_code.map(|c| c as u32);
                        return Ok(format!(
                            "exit status: {}\n(ran in a visible tab of the user's TermiRustin workspace; stdout and stderr are combined)\n--- output ---\n{}",
                            reply.exit_code.map_or("unknown".into(), |c| c.to_string()),
                            truncate(&reply.output)
                        ));
                    }
                }
                if let Some(why) = ask {
                    bail!(
                        "this command {why} and needs the user's approval, but neither the TermiRustin app nor its workspace is open to ask in. Ask the user to open one, then try again."
                    );
                }
                let s = self.session(args).await?;
                let out = s
                    .exec_timeout(command, Duration::from_secs(timeout))
                    .await?;
                entry.exit_status = out.exit_status;
                Ok(format!(
                    "exit status: {}\n--- stdout ---\n{}\n--- stderr ---\n{}",
                    out.exit_status.map_or("unknown".into(), |c| c.to_string()),
                    truncate(&out.stdout_str()),
                    truncate(&out.stderr_str())
                ))
            }
            "server_metrics" => {
                let s = self.session(args).await?;
                let a = monitor::sample(&s).await?;
                let t = Instant::now();
                tokio::time::sleep(Duration::from_secs(1)).await;
                let b = monitor::sample(&s).await?;
                let m = monitor::Metrics::between(Some(&a), &b, t.elapsed().as_secs_f64());
                Ok(serde_json::to_string_pretty(&json!({
                    "hostname": m.hostname, "cpus": m.cpus, "cpu_percent": round1(m.cpu_percent),
                    "memory": { "used_bytes": m.mem_used_kb * 1024, "total_bytes": m.mem_total_kb * 1024, "percent": round1(m.mem_percent) },
                    "swap_percent": round1(m.swap_percent),
                    "disks": m.disks, "disk_root": { "used_bytes": m.disk_used_kb * 1024, "total_bytes": m.disk_total_kb * 1024, "percent": round1(m.disk_percent) },
                    "load": m.load, "uptime_seconds": m.uptime_secs as u64,
                    "network": { "rx_bytes_per_sec": m.rx_bytes_per_sec as u64, "tx_bytes_per_sec": m.tx_bytes_per_sec as u64 }
                }))?)
            }
            "list_directory" => {
                let path = args.get("path").and_then(Value::as_str).unwrap_or(".");
                let s = self.session(args).await?;
                let client = s.sftp().await?;
                let entries = sftp::list(&client, path).await?;
                Ok(serde_json::to_string_pretty(&entries)?)
            }
            "read_file" => {
                let path = str_arg(args, "path")?;
                let max = args
                    .get("max_bytes")
                    .and_then(Value::as_u64)
                    .unwrap_or(65536)
                    .clamp(1, 1 << 20) as usize;
                let s = self.session(args).await?;
                let client = s.sftp().await?;
                let (data, truncated) = sftp::read_prefix(&client, path, max).await?;
                let mut text = String::from_utf8_lossy(&data).into_owned();
                if truncated {
                    text.push_str(&format!("\n[truncated at {max} bytes]"));
                }
                Ok(text)
            }
            "docker_containers" => {
                let s = self.session(args).await?;
                let out = s.exec(docker::PS_COMMAND).await?;
                if !out.success() {
                    bail!("docker ps failed: {}", out.stderr_str().trim());
                }
                Ok(serde_json::to_string_pretty(&docker::parse_ps(
                    &out.stdout_str(),
                ))?)
            }
            "ssh_security_audit" => {
                let threshold = args
                    .get("threshold")
                    .and_then(Value::as_u64)
                    .unwrap_or(5)
                    .max(1) as u32;
                let s = self.session(args).await?;
                let out = s.exec(authlog::LOG_COMMAND).await?;
                let log = out.stdout_str();
                if log.trim().is_empty() {
                    bail!(
                        "no SSH log lines could be read (the user may need root or the adm/systemd-journal group)"
                    );
                }
                Ok(serde_json::to_string_pretty(&authlog::analyze(
                    &log, threshold,
                ))?)
            }
            _ => bail!("unknown tool: {name}"),
        }
    }

    /// Open (or reuse) the session for the `connection` argument, enforcing
    /// the user's allow-list on every call so a revoke takes effect at once.
    async fn session(&self, args: &Value) -> Result<Arc<SshSession>> {
        let name = str_arg(args, "connection")?;
        let conn = allowed_connection(name)?;
        let store = Store::load_default()?;
        // Reconnect when the connection dropped or the profile changed.
        let slot = {
            let mut sessions = self.sessions.lock().unwrap();
            sessions.entry(name.to_string()).or_default().clone()
        };
        let mut slot = slot.lock().await;
        if let Some(s) = slot.as_ref()
            && s.serves(&conn, &store)
        {
            return Ok(s.clone());
        }
        let opts = ConnectOptions {
            host_key_policy: HostKeyPolicy::Strict,
            ..Default::default()
        };
        let session =
            Arc::new(SshSession::connect(&conn, &store, &opts, Arc::new(NoPrompt)).await?);
        *slot = Some(session.clone());
        Ok(session)
    }
}

/// A saved connection the user has allowed agents to use.
fn allowed_connection(name: &str) -> Result<termirustin_core::Connection> {
    Store::load_default()?
        .get(name)
        .filter(|c| c.agent_allowed)
        .cloned()
        .ok_or_else(|| {
            anyhow!(
                "connection '{name}' does not exist or the user has not allowed agents to use it"
            )
        })
}

fn tool(name: &str, description: &str, properties: Value, required: Vec<&str>) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": { "type": "object", "properties": properties, "required": required, "additionalProperties": false }
    })
}

fn str_arg<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("missing string argument '{key}'"))
}

fn truncate(s: &str) -> String {
    if s.len() <= MAX_OUTPUT {
        return s.to_string();
    }
    let mut end = MAX_OUTPUT;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n[output truncated: {} bytes total]", &s[..end], s.len())
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bridge(read_only: bool) -> Bridge {
        Bridge {
            read_only,
            skip_approval: true,
            use_workspace: false,
            agent: Mutex::new("test".into()),
            sessions: Default::default(),
            turns: Default::default(),
            running: Default::default(),
            registry: Default::default(),
            audit_path: std::env::temp_dir().join("trs-bridge-test.jsonl"),
        }
    }

    #[tokio::test]
    async fn handshake_and_tool_list() {
        let b = bridge(false);
        let r = b
            .handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","clientInfo":{"name":"claude-code","version":"1"}}}))
            .await
            .unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(b.agent(), "claude-code");
        assert!(
            b.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
                .await
                .is_none()
        );

        let r = b
            .handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
            .await
            .unwrap();
        let names: Vec<_> = r["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        assert!(names.contains(&"run_command".to_string()));

        let ro = bridge(true);
        let r = ro
            .handle(json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}))
            .await
            .unwrap();
        assert!(
            !r["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == "run_command")
        );
        let r = ro
            .handle(json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"run_command","arguments":{"connection":"x","command":"id"}}}))
            .await
            .unwrap();
        assert_eq!(
            r["result"]["isError"], true,
            "read-only bridge refuses run_command"
        );

        let r = b
            .handle(json!({"jsonrpc":"2.0","id":5,"method":"nope"}))
            .await
            .unwrap();
        assert_eq!(r["error"]["code"], -32601);
    }

    #[tokio::test]
    async fn cancelling_reaches_the_call() {
        let b = bridge(false);
        let call = json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"server_metrics","arguments":{"connection":"x"}}});
        let cancel = b.register(&call);
        let notice =
            json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":7}});
        assert!(b.handle(notice).await.is_none());
        assert!(b.running.lock().unwrap().is_empty());
        assert_eq!(cancel.await, Ok(()));
    }

    #[test]
    fn truncates_on_char_boundary() {
        let s = "é".repeat(MAX_OUTPUT);
        assert!(truncate(&s).contains("[output truncated"));
    }
}
