//! AI providers for the assistant: sign in once, with the provider's own tool.
//!
//! TermiRustin never sees a password or token. Signing in runs the provider's
//! official command-line tool (`claude auth login`, `codex login`,
//! `ant auth login`), which stores its credentials where it always does; the
//! assistant then either calls the Claude API through the official SDK (which
//! finds the `ant` profile or `ANTHROPIC_API_KEY`), or asks the signed-in tool
//! itself in its non-interactive mode, with its tools turned off where it
//! allows that.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

/// One way to reach a model.
#[derive(Debug)]
pub struct Provider {
    pub id: &'static str,
    pub name: &'static str,
    pub vendor: &'static str,
    /// What the person signs in with.
    pub plan: &'static str,
    pub bin: &'static str,
    pub install: &'static str,
    pub docs: &'static str,
    login: &'static [&'static str],
    /// For machines whose browser can't reach a local callback.
    device_login: Option<&'static [&'static str]>,
    logout: &'static [&'static str],
}

pub const PROVIDERS: &[Provider] = &[
    Provider {
        id: "claude-code",
        name: "Claude Code",
        vendor: "Anthropic",
        plan: "Claude subscription (Pro, Max, Team, Enterprise)",
        bin: "claude",
        install: "npm install -g @anthropic-ai/claude-code",
        docs: "https://code.claude.com/docs/en/setup",
        login: &["auth", "login"],
        device_login: None,
        logout: &["auth", "logout"],
    },
    Provider {
        id: "codex",
        name: "Codex",
        vendor: "OpenAI",
        plan: "ChatGPT plan (Plus, Pro, Business, Enterprise)",
        bin: "codex",
        install: "npm install -g @openai/codex",
        docs: "https://developers.openai.com/codex/cli",
        login: &["login"],
        device_login: Some(&["login", "--device-auth"]),
        logout: &["logout"],
    },
    Provider {
        id: "claude-api",
        name: "Claude API",
        vendor: "Anthropic",
        plan: "Claude Console account (API billing), or ANTHROPIC_API_KEY",
        bin: "ant",
        install: "brew install anthropics/tap/ant",
        docs: "https://github.com/anthropics/anthropic-cli",
        login: &["auth", "login"],
        device_login: Some(&["auth", "login", "--no-browser"]),
        logout: &["auth", "logout"],
    },
];

pub fn find(id: &str) -> Result<&'static Provider> {
    PROVIDERS.iter().find(|p| p.id == id).ok_or_else(|| {
        let ids: Vec<_> = PROVIDERS.iter().map(|p| p.id).collect();
        anyhow!("unknown AI provider `{id}` (one of: {})", ids.join(", "))
    })
}

// ---------- settings ----------

/// `auto` uses the first provider that is signed in, in [`PROVIDERS`] order,
/// except that the Claude API goes first when its credentials are present
/// (that was the only provider before, so existing setups keep working).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default = "auto")]
    pub provider: String,
}

fn auto() -> String {
    "auto".into()
}

impl Default for Settings {
    fn default() -> Self {
        Self { provider: auto() }
    }
}

fn settings_file() -> Result<PathBuf> {
    Ok(crate::paths::config_dir()?.join("ai.toml"))
}

pub fn load_settings() -> Settings {
    settings_file()
        .ok()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .and_then(|s| toml::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn set_provider(id: &str) -> Result<()> {
    if id != "auto" {
        find(id)?;
    }
    let file = settings_file()?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let s = Settings {
        provider: id.into(),
    };
    std::fs::write(&file, toml::to_string(&s)?)
        .with_context(|| format!("writing {}", file.display()))
}

// ---------- finding the tools ----------

/// PATH for the provider tools: ours, then the login shell's (an app started
/// from the Dock or a desktop menu gets a short PATH), then the usual install
/// folders of npm, Homebrew and the tools' own installers. Node-based tools
/// need the same PATH to find `node`.
pub fn tool_path() -> &'static OsString {
    static PATH: OnceLock<OsString> = OnceLock::new();
    PATH.get_or_init(|| {
        let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();
        if let Some(p) = login_shell_path() {
            dirs.extend(std::env::split_paths(&p));
        }
        if let Some(home) = crate::paths::home_dir() {
            for d in [
                ".local/bin",
                ".claude/local",
                ".npm-global/bin",
                ".bun/bin",
                ".volta/bin",
                "go/bin",
                "AppData/Roaming/npm",
            ] {
                dirs.push(home.join(d));
            }
        }
        for d in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
            dirs.push(PathBuf::from(d));
        }
        let mut seen = Vec::new();
        dirs.retain(|d| {
            let keep = !d.as_os_str().is_empty() && !seen.contains(d);
            seen.push(d.clone());
            keep
        });
        std::env::join_paths(dirs).unwrap_or_default()
    })
}

#[cfg(unix)]
fn login_shell_path() -> Option<OsString> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    let mut cmd = std::process::Command::new(shell);
    cmd.args(["-lc", "printf %s \"$PATH\""]);
    let out = run_blocking(cmd, Duration::from_secs(3))?;
    out.status
        .success()
        .then(|| OsString::from(String::from_utf8_lossy(&out.stdout).trim().to_string()))
}

#[cfg(not(unix))]
fn login_shell_path() -> Option<OsString> {
    None
}

/// The full path of a tool, as the shell would find it on [`tool_path`].
pub fn find_bin(bin: &str) -> Option<PathBuf> {
    let exts: Vec<String> = if cfg!(windows) {
        let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".into());
        pathext.split(';').map(|e| e.to_ascii_lowercase()).collect()
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(tool_path()) {
        for ext in &exts {
            let p = dir.join(format!("{bin}{ext}"));
            if is_executable(&p) {
                return Some(p);
            }
        }
    }
    None
}

fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        p.metadata()
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

fn base_command(path: &Path) -> std::process::Command {
    let mut cmd = std::process::Command::new(path);
    cmd.env("PATH", tool_path());
    // Claude Code refuses to start inside another Claude Code session unless
    // this is cleared; TermiRustin may itself run in one.
    cmd.env_remove("CLAUDECODE");
    cmd
}

fn tool(p: &Provider) -> Result<PathBuf> {
    find_bin(p.bin).ok_or_else(|| {
        anyhow!(
            "{} is not installed (`{}` not found). Install it with: {}",
            p.name,
            p.bin,
            p.install
        )
    })
}

/// Run a short command and capture its output, giving up after `limit`.
fn run_blocking(mut cmd: std::process::Command, limit: Duration) -> Option<std::process::Output> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return child.wait_with_output().ok(),
            Ok(None) if start.elapsed() < limit => std::thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

// ---------- status ----------

#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub id: &'static str,
    pub name: &'static str,
    pub vendor: &'static str,
    pub plan: &'static str,
    pub install: &'static str,
    pub docs: &'static str,
    pub device_login: bool,
    pub installed: bool,
    pub path: Option<String>,
    pub version: Option<String>,
    pub signed_in: bool,
    /// Who or what is signed in, as the tool says it (an email, "API key", ...).
    pub account: Option<String>,
}

/// Every provider's state. Runs each tool's status command, so it takes up to
/// a few seconds; call it off the UI thread.
pub fn status_all() -> Vec<Status> {
    std::thread::scope(|s| {
        let handles: Vec<_> = PROVIDERS
            .iter()
            .map(|p| s.spawn(move || status(p)))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("status thread"))
            .collect()
    })
}

pub fn status(p: &'static Provider) -> Status {
    let path = find_bin(p.bin);
    let mut st = Status {
        id: p.id,
        name: p.name,
        vendor: p.vendor,
        plan: p.plan,
        install: p.install,
        docs: p.docs,
        device_login: p.device_login.is_some(),
        installed: path.is_some(),
        path: path.as_ref().map(|p| p.display().to_string()),
        version: None,
        signed_in: false,
        account: None,
    };
    if p.id == "claude-api"
        && let Some(src) = api_key_env()
    {
        st.signed_in = true;
        st.account = Some(format!("{src} (environment)"));
    }
    let Some(path) = path else { return st };
    let limit = Duration::from_secs(10);
    let mut v = base_command(&path);
    v.arg("--version");
    st.version = run_blocking(v, limit)
        .filter(|o| o.status.success())
        .and_then(|o| first_line(&o.stdout));
    if st.signed_in {
        return st;
    }
    let mut cmd = base_command(&path);
    match p.id {
        "claude-code" => {
            cmd.args(["auth", "status", "--json"]);
            if let Some(out) = run_blocking(cmd, limit) {
                (st.signed_in, st.account) = parse_claude_status(&out.stdout);
            }
        }
        "codex" => {
            cmd.args(["login", "status"]);
            if let Some(out) = run_blocking(cmd, limit) {
                st.signed_in = out.status.success();
                if st.signed_in {
                    let mut text = out.stdout.clone();
                    text.extend_from_slice(&out.stderr);
                    st.account = String::from_utf8_lossy(&text)
                        .lines()
                        .map(str::trim)
                        .find(|l| !l.is_empty() && !l.starts_with("WARNING"))
                        .map(str::to_string);
                }
            }
        }
        _ => {
            cmd.args(["auth", "status"]);
            if let Some(out) = run_blocking(cmd, limit) {
                (st.signed_in, st.account) =
                    parse_ant_status(&String::from_utf8_lossy(&out.stdout));
            }
        }
    }
    st
}

fn first_line(b: &[u8]) -> Option<String> {
    String::from_utf8_lossy(b)
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_string)
}

fn api_key_env() -> Option<&'static str> {
    ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"]
        .into_iter()
        .find(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
}

/// `claude auth status --json`.
pub fn parse_claude_status(out: &[u8]) -> (bool, Option<String>) {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(out) else {
        return (false, None);
    };
    if v["loggedIn"].as_bool() != Some(true) {
        return (false, None);
    }
    let s = |k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(str::to_string);
    let account = s("email").or_else(|| s("emailAddress")).or_else(|| {
        s("authMethod").map(|m| match m.as_str() {
            "api_key" | "apiKey" => "API key".to_string(),
            "oauth_token" | "claude.ai" | "claudeai" => "Claude subscription".to_string(),
            other => other.to_string(),
        })
    });
    let plan = s("subscriptionType");
    let account = match (account, plan) {
        (Some(a), Some(p)) => Some(format!("{a} · {p}")),
        (a, _) => a,
    };
    (true, account)
}

/// `ant auth status`: signed in when its Credentials block has an active row.
pub fn parse_ant_status(out: &str) -> (bool, Option<String>) {
    let mut in_block = false;
    for line in out.lines() {
        let t = line.trim();
        if !line.starts_with(' ') && !t.is_empty() {
            in_block = t == "Credentials";
            continue;
        }
        if in_block && let Some(rest) = t.strip_prefix("(active)") {
            let rest = rest.trim_start_matches([' ', '*']).trim();
            let source = rest.split("  ").next().unwrap_or(rest).trim();
            return (true, Some(source.to_string()).filter(|s| !s.is_empty()));
        }
    }
    (false, None)
}

// ---------- sign in / out ----------

/// The provider tool's own sign-in, ready to spawn with piped stdio. It prints
/// a link to open in a browser and may ask for a code pasted back on stdin.
pub fn login_command(id: &str, device: bool) -> Result<tokio::process::Command> {
    let p = find(id)?;
    let path = tool(p)?;
    let args = match (device, p.device_login) {
        (true, Some(d)) => d,
        (true, None) => bail!("{} has no device sign-in", p.name),
        _ => p.login,
    };
    let mut cmd = tokio::process::Command::from(base_command(&path));
    cmd.args(args).kill_on_drop(true);
    Ok(cmd)
}

/// Same as [`login_command`], for a terminal: inherits stdio.
pub fn login_interactive(id: &str, device: bool) -> Result<std::process::ExitStatus> {
    let p = find(id)?;
    let path = tool(p)?;
    let args = match (device, p.device_login) {
        (true, Some(d)) => d,
        (true, None) => bail!("{} has no device sign-in", p.name),
        _ => p.login,
    };
    Ok(base_command(&path).args(args).status()?)
}

pub fn logout(id: &str) -> Result<String> {
    let p = find(id)?;
    let path = tool(p)?;
    let mut cmd = base_command(&path);
    cmd.args(p.logout);
    let out = run_blocking(cmd, Duration::from_secs(30))
        .ok_or_else(|| anyhow!("{} did not answer", p.name))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if !out.status.success() {
        bail!("{} sign-out failed: {}", p.name, text.trim());
    }
    Ok(text.trim().to_string())
}

// ---------- choosing and asking ----------

/// Which provider the assistant uses now.
pub fn resolve() -> Result<&'static Provider> {
    let settings = load_settings();
    if settings.provider != "auto" {
        return find(&settings.provider);
    }
    if api_key_env().is_some() || has_ant_credentials() {
        return find("claude-api");
    }
    for p in PROVIDERS.iter().filter(|p| p.id != "claude-api") {
        if find_bin(p.bin).is_some() && status(p).signed_in {
            return Ok(p);
        }
    }
    bail!(
        "no AI provider is signed in: open AI Agents → AI providers in the desktop app, or run \
         `termirustin ai login claude-code` (or codex, claude-api)"
    )
}

fn has_ant_credentials() -> bool {
    let dir = std::env::var_os("ANTHROPIC_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            if cfg!(windows) {
                std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("Anthropic"))
            } else {
                crate::paths::home_dir().map(|h| h.join(".config/anthropic"))
            }
        });
    dir.and_then(|d| std::fs::read_dir(d.join("credentials")).ok())
        .is_some_and(|mut it| it.any(|e| e.is_ok()))
}

/// Ask a signed-in command-line tool one question, without tools, in an empty
/// folder, and return its answer.
pub async fn ask_tool(p: &'static Provider, system: &str, user: &str) -> Result<String> {
    let path = tool(p)?;
    let work = std::env::temp_dir().join("termirustin-ai");
    std::fs::create_dir_all(&work)?;
    let mut cmd = tokio::process::Command::from(base_command(&path));
    cmd.current_dir(&work).kill_on_drop(true);
    let answer_file = work.join(format!("answer-{}.txt", std::process::id()));
    let input = match p.id {
        "claude-code" => {
            cmd.args([
                "-p",
                "--tools",
                "",
                "--strict-mcp-config",
                "--no-session-persistence",
                "--setting-sources",
                "",
                "--output-format",
                "text",
                "--system-prompt",
                system,
            ]);
            user.to_string()
        }
        "codex" => {
            cmd.args([
                "exec",
                "--skip-git-repo-check",
                "--sandbox",
                "read-only",
                "--ephemeral",
                "--color",
                "never",
                "-o",
            ])
            .arg(&answer_file)
            .arg("-");
            format!(
                "{system}\n\nAnswer from what you know. Do not run commands or read files.\n\n{user}"
            )
        }
        _ => bail!("{} is reached through the API, not a tool", p.name),
    };
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .with_context(|| format!("starting {}", p.name))?;
    if let Some(mut stdin) = child.stdin.take() {
        use tokio::io::AsyncWriteExt;
        stdin.write_all(input.as_bytes()).await?;
    }
    let out = tokio::time::timeout(Duration::from_secs(300), child.wait_with_output())
        .await
        .map_err(|_| anyhow!("{} took longer than 5 minutes", p.name))??;
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let file = std::fs::read_to_string(&answer_file).ok();
    let _ = std::fs::remove_file(&answer_file);
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let msg = err
            .lines()
            .chain(stdout.lines())
            .map(str::trim)
            .rfind(|l| !l.is_empty() && !l.starts_with("WARNING"))
            .unwrap_or("no output")
            .to_string();
        bail!("{} failed: {msg}", p.name);
    }
    let text = file.unwrap_or(stdout);
    Ok(text.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_claude_status() {
        let (on, who) = parse_claude_status(
            br#"{"loggedIn":true,"authMethod":"claude.ai","email":"a@b.c","subscriptionType":"max"}"#,
        );
        assert!(on);
        assert_eq!(who.as_deref(), Some("a@b.c · max"));
        let (on, who) = parse_claude_status(br#"{"loggedIn":true,"authMethod":"oauth_token"}"#);
        assert!(on);
        assert_eq!(who.as_deref(), Some("Claude subscription"));
        assert!(!parse_claude_status(br#"{"loggedIn":false}"#).0);
        assert!(!parse_claude_status(b"not json").0);
    }

    #[test]
    fn reads_ant_status() {
        let signed_out = "Active profile:  default\n\nCredentials\n  (profile \"default\" not configured — run `ant auth login` to set it up)\n\nBase URL\n  (active) * SDK default    https://api.anthropic.com\n";
        assert_eq!(parse_ant_status(signed_out), (false, None));
        let key = "Credentials\n  (active) * ANTHROPIC_API_KEY                              (set, 4 chars)\n\nBase URL\n  (active) * SDK default  x\n";
        assert_eq!(
            parse_ant_status(key),
            (true, Some("ANTHROPIC_API_KEY".into()))
        );
    }

    #[test]
    fn knows_providers() {
        assert!(find("claude-code").is_ok());
        assert!(find("nope").is_err());
        assert!(find("codex").unwrap().device_login.is_some());
    }
}
