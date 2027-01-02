//! Everything besides terminals: connections, monitoring, files, Docker,
//! security, network checks, snippets, AI, recordings, sync and agents.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, Manager, State};

use termirustin_core::access::{self, AgentAccess};
use termirustin_core::alerts::Alerts;
use termirustin_core::forward::{self, Forward, Tunnel};
use termirustin_core::snippets::{self, History, Snippet, Snippets};
use termirustin_core::{
    Connection, agents, ai, audit, authlog, crypto, docker, keys, many, metrics, monitor, netcheck,
    paths, recording, secrets, services, sftp, sshconfig, sync, traffic,
};

use crate::term::{AppState, R, err, find, load_store, session, session_unasked};

// ---------- connections ----------

#[derive(Serialize)]
pub struct ConnView {
    name: String,
    destination: String,
    host: String,
    port: u16,
    user: String,
    group: Option<String>,
    favorite: bool,
    tags: Vec<String>,
    agent_allowed: bool,
    notes: Option<String>,
    identity_file: Option<String>,
    proxy_jump: Option<String>,
    quota: Option<traffic::QuotaConfig>,
    netcheck: bool,
    agent_access: AgentAccess,
    alerts: Option<Alerts>,
    save_password: bool,
}

fn view(c: &Connection) -> ConnView {
    ConnView {
        name: c.name.clone(),
        destination: c.destination(),
        host: c.host.clone(),
        port: c.port,
        user: c.user.clone(),
        group: c.group.clone(),
        favorite: c.favorite,
        tags: c.tags.clone(),
        agent_allowed: c.agent_allowed,
        notes: c.notes.clone(),
        identity_file: c
            .identity_file
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned()),
        proxy_jump: c.proxy_jump.clone(),
        quota: c.traffic_quota.clone(),
        netcheck: c.netcheck,
        agent_access: c.agent_access,
        alerts: c.alerts.clone(),
        save_password: c.save_password,
    }
}

#[tauri::command]
pub fn list_connections() -> R<Vec<ConnView>> {
    Ok(load_store()?.search("").into_iter().map(view).collect())
}

#[derive(Deserialize)]
pub struct ConnForm {
    name: String,
    /// `user@host:port`
    destination: String,
    group: Option<String>,
    identity_file: Option<String>,
    proxy_jump: Option<String>,
    tags: Option<String>,
    notes: Option<String>,
}

fn blank(s: Option<String>) -> Option<String> {
    s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// Add a connection, or update `original` (which may be renamed).
#[tauri::command]
pub async fn save_connection(
    app: AppHandle,
    state: State<'_, AppState>,
    form: ConnForm,
    original: Option<String>,
) -> R<()> {
    let name = form.name.trim().to_string();
    if let Some(before) = store_connection(form, original.as_deref())? {
        if find(&name).is_ok_and(|c| c.destination() != before.destination()) {
            stop_tunnels(&state, &before.name);
        }
        forget_password(&app, before);
    }
    if let Some(old) = original.filter(|old| *old != name) {
        // The rest is kept under the connection's name.
        let _ = History::rename(&old, &name);
        let _ = netcheck::Store::default_location().and_then(|s| s.rename(&old, &name));
        let _ = metrics::Store::default_location().and_then(|s| s.rename(&old, &name));
        crate::term::renamed(&state, &old, &name).await;
    }
    Ok(())
}

/// Returns the connection as it was before, if it existed.
fn store_connection(form: ConnForm, original: Option<&str>) -> R<Option<Connection>> {
    let name = form.name.trim().to_string();
    if name.is_empty() || name.contains(char::is_whitespace) {
        return Err("the name must be one word, like web-1".into());
    }
    let mut store = load_store()?;
    let mut before = None;
    let mut conn = Connection::parse_destination(
        form.destination.trim(),
        &termirustin_core::profile::default_user(),
    )
    .map_err(err)?;
    conn.name = name.clone();
    conn.group = blank(form.group);
    conn.identity_file = blank(form.identity_file).map(|p| paths::expand_tilde(&p));
    conn.proxy_jump = blank(form.proxy_jump);
    conn.notes = blank(form.notes);
    conn.tags = form
        .tags
        .unwrap_or_default()
        .split(',')
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    match original {
        Some(old) => {
            let existing = store
                .get(old)
                .cloned()
                .ok_or_else(|| format!("no saved connection named '{old}'"))?;
            if old != name && store.get(&name).is_some() {
                return Err(format!("a connection named '{name}' already exists"));
            }
            // Keep settings the form does not show.
            conn.favorite = existing.favorite;
            conn.agent_allowed = existing.agent_allowed;
            conn.agent_access = existing.agent_access;
            conn.forwards = existing.forwards;
            conn.alerts = existing.alerts;
            conn.save_password = existing.save_password;
            conn.traffic_quota = existing.traffic_quota;
            conn.netcheck = existing.netcheck;
            before = store.remove(old);
            store.upsert(conn);
            if old != name {
                store.rename_jumps(old, &name);
            }
        }
        None => store.add(conn).map_err(err)?,
    }
    store.save().map_err(err)?;
    Ok(before)
}

/// Delete the saved password of a connection that was changed or deleted,
/// unless one that is still there logs in with it. The system's password
/// store may ask the user something, so nothing waits for it.
fn forget_password(app: &AppHandle, old: Connection) {
    if !old.save_password {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let done = load_store().and_then(|store| secrets::forget(&old, &store).map_err(err));
        if let Err(e) = done {
            let _ = app.emit(
                "notice",
                format!("The saved password could not be deleted: {e}"),
            );
        }
    });
}

#[tauri::command]
pub fn delete_connection(app: AppHandle, name: String) -> R<()> {
    let mut store = load_store()?;
    let old = store
        .remove(&name)
        .ok_or_else(|| format!("no saved connection named '{name}'"))?;
    store.save().map_err(err)?;
    let state = app.state::<AppState>();
    stop_tunnels(&state, &name);
    state.alerts_changed.notify_one();
    let _ = metrics::Store::default_location().and_then(|s| s.forget(&name));
    forget_password(&app, old);
    Ok(())
}

fn change(name: &str, f: impl FnOnce(&mut Connection)) -> R<Connection> {
    let mut store = load_store()?;
    let c = store
        .get_mut(name)
        .ok_or_else(|| format!("no saved connection named '{name}'"))?;
    f(c);
    let changed = c.clone();
    store.save().map_err(err)?;
    Ok(changed)
}

/// What AI agents may do on a server.
#[tauri::command]
pub fn set_agent_access(name: String, level: AgentAccess) -> R<()> {
    change(&name, |c| c.agent_access = level).map(drop)
}

/// Keep the login password in the system's password store, from the next
/// login on; or delete it.
#[tauri::command]
pub fn set_save_password(app: AppHandle, name: String, value: bool) -> R<()> {
    let mut old = change(&name, |c| c.save_password = value)?;
    if !value {
        old.save_password = true;
        forget_password(&app, old);
    }
    Ok(())
}

/// Percentages to warn from; None: no warnings.
#[tauri::command]
pub fn set_alerts(state: State<'_, AppState>, name: String, limits: Option<Alerts>) -> R<()> {
    let limits = limits.filter(|a| a.cpu.is_some() || a.memory.is_some() || a.disk.is_some());
    if let Some(a) = &limits
        && [a.cpu, a.memory, a.disk]
            .into_iter()
            .flatten()
            .any(|v| !(1..=100).contains(&v))
    {
        return Err("limits are percentages from 1 to 100".into());
    }
    change(&name, |c| c.alerts = limits)?;
    state.watches.lock().unwrap().remove(&name);
    state.alerts_changed.notify_one();
    Ok(())
}

// ---------- tunnels ----------

#[derive(Serialize)]
pub struct TunnelView {
    rule: String,
    kind: forward::Kind,
    listen: String,
    target: String,
    /// Other computers can use the port.
    public: bool,
    /// None: off.
    status: Option<forward::Status>,
}

/// The saved rules of a connection and whether they are running.
#[tauri::command]
pub fn tunnels_list(state: State<'_, AppState>, name: String) -> R<Vec<TunnelView>> {
    let conn = find(&name)?;
    let running = state.tunnels.lock().unwrap();
    Ok(conn
        .forwards
        .iter()
        .map(|f| {
            let rule = f.to_string();
            TunnelView {
                status: running.get(&(name.clone(), rule.clone())).map(|t| {
                    t.as_ref()
                        .map_or(forward::Status::Connecting, Tunnel::status)
                }),
                rule,
                kind: f.kind,
                listen: format!("{}:{}", f.bind, f.port),
                target: match f.kind {
                    forward::Kind::Dynamic => String::new(),
                    _ => format!("{}:{}", f.host, f.host_port),
                },
                public: f.is_public(),
            }
        })
        .collect())
}

/// Save a rule, written as for `ssh -L`, `-R` or `-D`.
#[tauri::command]
pub fn tunnel_add(name: String, kind: forward::Kind, spec: String) -> R<()> {
    let rule = Forward::parse(kind, &spec).map_err(err)?;
    if find(&name)?.forwards.contains(&rule) {
        return Err(format!("{rule} is already there"));
    }
    change(&name, |c| c.forwards.push(rule)).map(drop)
}

/// Stop a rule and delete it.
#[tauri::command]
pub fn tunnel_remove(state: State<'_, AppState>, name: String, rule: String) -> R<()> {
    change(&name, |c| c.forwards.retain(|f| f.to_string() != rule))?;
    state.tunnels.lock().unwrap().remove(&(name, rule));
    Ok(())
}

#[tauri::command]
pub async fn tunnel_start(app: AppHandle, name: String, rule: String) -> R<()> {
    let conn = find(&name)?;
    let forward = conn
        .forwards
        .iter()
        .find(|f| f.to_string() == rule)
        .cloned()
        .ok_or_else(|| format!("'{name}' has no rule {rule}"))?;
    let state = app.state::<AppState>();
    let key = (name.clone(), rule);
    {
        let mut tunnels = state.tunnels.lock().unwrap();
        match tunnels.get(&key) {
            // One that gave up may be started again.
            Some(Some(t)) if matches!(t.status(), forward::Status::Failed { .. }) => {}
            Some(_) => return Ok(()),
            None => {}
        }
        tunnels.insert(key.clone(), None);
    }
    let started = async {
        let session = session(&app, &name).await?;
        let connect = forward::connector(conn, Default::default(), Some(session));
        Tunnel::start(forward, connect).await.map_err(err)
    }
    .await;
    let mut tunnels = state.tunnels.lock().unwrap();
    // Stopped in the meantime: not wanted any more.
    if !matches!(tunnels.get(&key), Some(None)) {
        return Ok(());
    }
    match started {
        Ok(t) => {
            tunnels.insert(key, Some(t));
            Ok(())
        }
        Err(e) => {
            tunnels.remove(&key);
            Err(e)
        }
    }
}

#[tauri::command]
pub fn tunnel_stop(state: State<'_, AppState>, name: String, rule: String) {
    state.tunnels.lock().unwrap().remove(&(name, rule));
}

fn stop_tunnels(state: &AppState, name: &str) {
    state.tunnels.lock().unwrap().retain(|k, _| k.0 != name);
}

#[tauri::command]
pub fn set_flag(name: String, flag: String, value: bool) -> R<()> {
    let mut store = load_store()?;
    let c = store
        .get_mut(&name)
        .ok_or_else(|| format!("no saved connection named '{name}'"))?;
    match flag.as_str() {
        "favorite" => c.favorite = value,
        "agent_allowed" => c.agent_allowed = value,
        "netcheck" => c.netcheck = value,
        _ => return Err(format!("unknown setting {flag}")),
    }
    store.save().map_err(err)
}

#[tauri::command]
pub fn set_quota(name: String, limit_gb: Option<f64>, reset_day: Option<u8>) -> R<()> {
    let mut store = load_store()?;
    let c = store
        .get_mut(&name)
        .ok_or_else(|| format!("no saved connection named '{name}'"))?;
    c.traffic_quota = match limit_gb {
        Some(gb) if gb > 0.0 => Some(traffic::QuotaConfig {
            limit_gb: gb,
            reset_day: reset_day.unwrap_or(1).clamp(1, 31),
            // Not shown in the form: keep what `quota set` chose.
            counted: c
                .traffic_quota
                .as_ref()
                .map(|q| q.counted)
                .unwrap_or_default(),
        }),
        _ => None,
    };
    store.save().map_err(err)
}

#[derive(Serialize)]
pub struct ImportResult {
    added: usize,
    skipped: usize,
}

#[tauri::command]
pub fn import_ssh_config() -> R<ImportResult> {
    let mut store = load_store()?;
    let (mut added, mut skipped) = (0, 0);
    for c in sshconfig::load_default().map_err(err)? {
        if store.get(&c.name).is_some() {
            skipped += 1;
        } else {
            store.upsert(c);
            added += 1;
        }
    }
    store.save().map_err(err)?;
    Ok(ImportResult { added, skipped })
}

/// Generate a key if needed, install it on the server, and use it from
/// now on (moves a password login to key login).
#[tauri::command]
pub async fn install_key(app: AppHandle, name: String, key: Option<String>) -> R<String> {
    let key = match key {
        Some(k) => paths::expand_tilde(&k),
        None => paths::ssh_dir()
            .ok_or("no home directory")?
            .join("id_ed25519_termirustin"),
    };
    if !key.exists() {
        keys::generate_ed25519(
            &key,
            &format!("{}@termirustin", termirustin_core::profile::default_user()),
        )
        .map_err(err)?;
    }
    let public = keys::read_public(&keys::public_path(&key)).map_err(err)?;
    let s = session(&app, &name).await?;
    keys::install(&s, &public).await.map_err(err)?;
    let mut store = load_store()?;
    if let Some(c) = store.get_mut(&name) {
        c.identity_file = Some(key.clone());
    }
    store.save().map_err(err)?;
    Ok(format!(
        "Installed {} on {name}; the connection now uses this key.",
        keys::public_path(&key).display()
    ))
}

/// Keys in ~/.ssh, with the connections that use each.
#[derive(Serialize)]
pub struct KeyView {
    #[serde(flatten)]
    info: keys::KeyInfo,
    used_by: Vec<String>,
}

#[tauri::command]
pub fn keys_list() -> R<Vec<KeyView>> {
    let dir = paths::ssh_dir().ok_or("no home directory")?;
    let store = load_store()?;
    Ok(keys::list(&dir)
        .into_iter()
        .map(|info| {
            let used_by = store
                .connections
                .iter()
                .filter(|c| c.identity_file.as_deref() == Some(info.path.as_path()))
                .map(|c| c.name.clone())
                .collect();
            KeyView { info, used_by }
        })
        .collect())
}

/// Generate a new Ed25519 key in ~/.ssh.
#[tauri::command]
pub fn key_generate(name: String, comment: Option<String>) -> R<String> {
    let name = name.trim();
    if name.is_empty() || name.contains(['/', '\\']) || name.starts_with('.') {
        return Err("use a plain file name, such as id_ed25519_work".into());
    }
    let path = paths::ssh_dir().ok_or("no home directory")?.join(name);
    let comment = comment
        .filter(|c| !c.trim().is_empty())
        .unwrap_or_else(|| format!("{}@termirustin", termirustin_core::profile::default_user()));
    keys::generate_ed25519(&path, comment.trim()).map_err(err)?;
    Ok(path.to_string_lossy().into_owned())
}

/// The public half of a key, to copy somewhere.
#[tauri::command]
pub fn key_public(path: String) -> R<String> {
    keys::read_public(&keys::public_path(std::path::Path::new(&path))).map_err(err)
}

/// OS, kernel, CPU and memory of a server.
#[tauri::command]
pub async fn server_specs(app: AppHandle, name: String) -> R<monitor::Specs> {
    let s = session(&app, &name).await?;
    monitor::specs(&s).await.map_err(err)
}

/// Names of the servers with an open connection.
#[tauri::command]
pub async fn connected(state: State<'_, AppState>) -> R<Vec<String>> {
    let store = load_store()?;
    let map = state.sessions.lock().await;
    Ok(map
        .iter()
        .filter(|(n, s)| store.get(n).is_some_and(|c| s.serves(c, &store)))
        .map(|(n, _)| n.clone())
        .collect())
}

/// Disconnect from a server (its open terminals and tunnels end too).
#[tauri::command]
pub async fn disconnect(state: State<'_, AppState>, name: String) -> R<()> {
    // They would connect again.
    stop_tunnels(&state, &name);
    let session = state.sessions.lock().await.remove(&name);
    if let Some(s) = session {
        let _ = s.close().await;
    }
    Ok(())
}

// ---------- monitoring ----------

#[derive(Serialize)]
pub struct MonitorView {
    metrics: monitor::Metrics,
    /// What crossed a limit of the connection's alerts, or is back to normal.
    alerts: Vec<AlertView>,
}

#[derive(Serialize)]
pub struct AlertView {
    text: String,
    raised: bool,
}

#[tauri::command]
pub async fn monitor_sample(app: AppHandle, name: String) -> R<MonitorView> {
    let s = session(&app, &name).await?;
    let snap = monitor::sample(&s).await.map_err(err)?;
    let now = Instant::now();
    let state = app.state::<AppState>();
    let prev = state.monitor_prev.lock().unwrap().remove(&name);
    let metrics = match &prev {
        Some((p, t)) => {
            monitor::Metrics::between(Some(p), &snap, now.duration_since(*t).as_secs_f64())
        }
        None => monitor::Metrics::between(None, &snap, 1.0),
    };
    let mut alerts = Vec::new();
    // The first sample only has the average since boot. The background
    // checks do this when they are on.
    if prev.is_some()
        && !crate::background::enabled()
        && let Some(limits) = find(&name)?.alerts
    {
        let mut watches = state.watches.lock().unwrap();
        let watch = watches.entry(name.clone()).or_default();
        alerts.extend(watch.check(&limits, &metrics).iter().map(|a| AlertView {
            text: a.to_string(),
            raised: a.raised,
        }));
    }
    state.monitor_prev.lock().unwrap().insert(name, (snap, now));
    Ok(MonitorView { metrics, alerts })
}

#[derive(Serialize)]
pub struct MetricsView {
    #[serde(flatten)]
    series: metrics::Series,
    /// This app is adding to it.
    recording: bool,
}

/// CPU, memory and disk use of the last hour, day or week.
#[tauri::command(async)]
pub fn metrics_history(name: String, range: metrics::Range) -> R<MetricsView> {
    let recording = find(&name)?.alerts.is_some() && crate::background::enabled();
    let points = metrics::Store::default_location()
        .and_then(|s| s.load(&name))
        .map_err(err)?;
    let step = match range {
        metrics::Range::Hour => 60,
        metrics::Range::Day => 600,
        metrics::Range::Week => 3600,
    };
    let now = chrono::Utc::now().timestamp();
    Ok(MetricsView {
        series: metrics::series(&points, now, range, step),
        recording,
    })
}

#[tauri::command]
pub async fn quota_status(app: AppHandle, name: String) -> R<Option<traffic::QuotaStatus>> {
    let Some(cfg) = find(&name)?.traffic_quota else {
        return Ok(None);
    };
    let s = session(&app, &name).await?;
    traffic::fetch_status(&s, &cfg).await.map(Some).map_err(err)
}

// ---------- files ----------

#[derive(Serialize)]
pub struct Listing {
    path: String,
    entries: Vec<sftp::Entry>,
}

#[tauri::command]
pub async fn remote_list(app: AppHandle, name: String, path: Option<String>) -> R<Listing> {
    let s = session(&app, &name).await?;
    let client = s.sftp().await.map_err(err)?;
    let path = match path {
        Some(p) if !p.is_empty() => p,
        _ => client
            .canonicalize(".")
            .await
            .map(|p| p.to_string())
            .unwrap_or_else(|_| "/".into()),
    };
    let entries = sftp::list(&client, &path).await.map_err(err)?;
    Ok(Listing { path, entries })
}

#[tauri::command]
pub fn local_list(path: Option<String>) -> R<Listing> {
    let path = match path {
        Some(p) if !p.is_empty() => PathBuf::from(p),
        _ => paths::home_dir().ok_or("no home directory")?,
    };
    let entries = sftp::list_local(&path).map_err(err)?;
    Ok(Listing {
        path: path.to_string_lossy().into_owned(),
        entries,
    })
}

#[derive(Clone, Serialize)]
struct Progress {
    id: String,
    done: u64,
    total: u64,
}

fn progress(app: &AppHandle, id: &str, total: u64) -> impl FnMut(u64) {
    let app = app.clone();
    let id = id.to_string();
    let mut last = Instant::now();
    move |done| {
        if done >= total || last.elapsed() > Duration::from_millis(150) {
            last = Instant::now();
            let _ = app.emit(
                "transfer-progress",
                Progress {
                    id: id.clone(),
                    done,
                    total,
                },
            );
        }
    }
}

/// Copy a remote file into a local directory. Never overwrites.
#[tauri::command]
pub async fn download(
    app: AppHandle,
    name: String,
    remote: String,
    local_dir: String,
    total: u64,
    transfer_id: String,
) -> R<String> {
    let file_name = Path::new(&remote)
        .file_name()
        .ok_or("not a file")?
        .to_owned();
    let target = Path::new(&local_dir).join(file_name);
    if target.exists() {
        return Err(format!(
            "{} already exists; not overwritten",
            target.display()
        ));
    }
    let s = session(&app, &name).await?;
    let client = s.sftp().await.map_err(err)?;
    let is_dir = client
        .metadata(&remote)
        .await
        .map(|m| m.is_dir())
        .unwrap_or(false);
    if is_dir {
        let size = sftp::measure_remote(&client, &remote).await.map_err(err)?;
        let stats = sftp::download_tree(
            &client,
            &s.label,
            &remote,
            &target,
            progress(&app, &transfer_id, size.bytes),
        )
        .await
        .map_err(err)?;
        return Ok(tree_summary(
            "Downloaded",
            &target.display().to_string(),
            stats,
        ));
    }
    let n = sftp::download(
        &client,
        &s.label,
        &remote,
        &target,
        progress(&app, &transfer_id, total),
    )
    .await
    .map_err(err)?;
    Ok(format!(
        "Downloaded {} ({})",
        target.display(),
        monitor::human_bytes(n as f64)
    ))
}

fn tree_summary(verb: &str, target: &str, s: sftp::TreeStats) -> String {
    let mut msg = format!(
        "{verb} folder {target}: {} file{}, {} folder{}, {}",
        s.files,
        if s.files == 1 { "" } else { "s" },
        s.dirs,
        if s.dirs == 1 { "" } else { "s" },
        monitor::human_bytes(s.bytes as f64)
    );
    if s.skipped > 0 {
        msg.push_str(&format!(
            "; {} link(s) or special file(s) skipped",
            s.skipped
        ));
    }
    msg
}

/// Copy a local file into a remote directory. Never overwrites.
#[tauri::command]
pub async fn upload(
    app: AppHandle,
    name: String,
    local: String,
    remote_dir: String,
    transfer_id: String,
) -> R<String> {
    let local = PathBuf::from(local);
    let file_name = local
        .file_name()
        .ok_or("not a file")?
        .to_string_lossy()
        .into_owned();
    let target = sftp::join_remote(&remote_dir, &file_name);
    let meta = std::fs::metadata(&local).map_err(|e| e.to_string())?;
    let s = session(&app, &name).await?;
    let client = s.sftp().await.map_err(err)?;
    if meta.is_dir() {
        let size = sftp::measure_local(&local).map_err(err)?;
        let stats = sftp::upload_tree(
            &client,
            &local,
            &target,
            progress(&app, &transfer_id, size.bytes),
        )
        .await
        .map_err(err)?;
        return Ok(tree_summary("Uploaded", &target, stats));
    }
    let total = meta.len();
    if client.try_exists(&target).await.unwrap_or(false) {
        return Err(format!(
            "{target} already exists on the server; not overwritten"
        ));
    }
    let n = sftp::upload(
        &client,
        &local,
        &target,
        progress(&app, &transfer_id, total),
    )
    .await
    .map_err(err)?;
    Ok(format!(
        "Uploaded {target} ({})",
        monitor::human_bytes(n as f64)
    ))
}

#[tauri::command]
pub async fn remote_read_text(app: AppHandle, name: String, path: String) -> R<String> {
    let s = session(&app, &name).await?;
    let client = s.sftp().await.map_err(err)?;
    sftp::read_text(&client, &path, 2 * 1024 * 1024)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn remote_write_text(
    app: AppHandle,
    name: String,
    path: String,
    content: String,
) -> R<()> {
    let s = session(&app, &name).await?;
    let client = s.sftp().await.map_err(err)?;
    sftp::write_file(&client, &path, content.as_bytes())
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn remote_mkdir(app: AppHandle, name: String, path: String) -> R<()> {
    let s = session(&app, &name).await?;
    let client = s.sftp().await.map_err(err)?;
    client.create_dir(path).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn remote_delete(app: AppHandle, name: String, path: String, dir: bool) -> R<()> {
    let s = session(&app, &name).await?;
    let client = s.sftp().await.map_err(err)?;
    let r = if dir {
        client.remove_dir(path).await
    } else {
        client.remove_file(path).await
    };
    r.map_err(|e| {
        if dir {
            format!("{e} (only empty directories can be deleted)")
        } else {
            e.to_string()
        }
    })
}

// ---------- docker ----------

#[derive(Serialize)]
pub struct DockerView {
    containers: Vec<docker::Container>,
    stats: Vec<docker::ContainerStats>,
    compose: Vec<docker::ComposeProject>,
}

#[tauri::command]
pub async fn docker_overview(app: AppHandle, name: String) -> R<DockerView> {
    let s = session(&app, &name).await?;
    let containers = docker::parse_ps(&s.exec_checked(docker::PS_COMMAND).await.map_err(err)?);
    let stats = s
        .exec_checked(docker::STATS_COMMAND)
        .await
        .map(|o| docker::parse_stats(&o))
        .unwrap_or_default();
    let compose = s
        .exec_checked(docker::COMPOSE_LS_COMMAND)
        .await
        .map(|o| docker::parse_compose_ls(&o))
        .unwrap_or_default();
    Ok(DockerView {
        containers,
        stats,
        compose,
    })
}

fn docker_action(action: &str) -> R<docker::Action> {
    Ok(match action {
        "start" => docker::Action::Start,
        "stop" => docker::Action::Stop,
        "restart" => docker::Action::Restart,
        _ => return Err(format!("unknown action {action}")),
    })
}

#[tauri::command]
pub async fn docker_container(
    app: AppHandle,
    name: String,
    container: String,
    action: String,
) -> R<()> {
    let cmd = docker::container_action_command(docker_action(&action)?, &container).map_err(err)?;
    let s = session(&app, &name).await?;
    s.exec_checked(&cmd).await.map(|_| ()).map_err(err)
}

#[tauri::command]
pub async fn docker_compose(
    app: AppHandle,
    name: String,
    project: String,
    action: String,
) -> R<()> {
    let cmd = docker::compose_action_command(docker_action(&action)?, &project).map_err(err)?;
    let s = session(&app, &name).await?;
    s.exec_checked(&cmd).await.map(|_| ()).map_err(err)
}

#[tauri::command]
pub async fn docker_logs(app: AppHandle, name: String, container: String) -> R<String> {
    let cmd = docker::logs_command(&container, 300).map_err(err)?;
    let s = session(&app, &name).await?;
    let out = s.exec(&cmd).await.map_err(err)?;
    Ok(format!("{}{}", out.stdout_str(), out.stderr_str()))
}

// ---------- services ----------

#[tauri::command]
pub async fn services_list(app: AppHandle, name: String) -> R<Vec<services::Service>> {
    let s = session(&app, &name).await?;
    services::list(&s).await.map_err(err)
}

/// `sure`: the user was told that it may lock them out. The password is for
/// sudo and is not kept.
#[tauri::command]
pub async fn service_act(
    app: AppHandle,
    name: String,
    unit: String,
    action: services::Action,
    sure: bool,
    password: Option<String>,
) -> R<ServiceDone> {
    if !sure && let Some(why) = services::lockout(action, &unit) {
        return Ok(ServiceDone {
            outcome: None,
            warning: Some(why),
        });
    }
    let s = session(&app, &name).await?;
    let outcome = services::act(&s, action, &unit, password.as_deref())
        .await
        .map_err(err)?;
    Ok(ServiceDone {
        outcome: Some(outcome),
        warning: None,
    })
}

#[derive(Serialize)]
pub struct ServiceDone {
    /// None: nothing was done, see the warning.
    outcome: Option<services::Outcome>,
    warning: Option<&'static str>,
}

/// A service's log and what is added to it, until `stop_following` with
/// the same id, which the window chooses.
#[tauri::command]
pub async fn service_logs(
    app: AppHandle,
    name: String,
    unit: String,
    id: u64,
    on_text: Channel<String>,
) -> R<()> {
    let command = services::logs_command(&unit, 300, true).map_err(err)?;
    let s = session(&app, &name).await?;
    let task = tauri::async_runtime::spawn(async move {
        // Whole lines only: a character may arrive in two pieces.
        let mut rest = Vec::new();
        let done = s
            .exec_stream(&command, |data, _| {
                rest.extend_from_slice(data);
                if let Some(end) = rest.iter().rposition(|b| *b == b'\n') {
                    let lines: Vec<u8> = rest.drain(..=end).collect();
                    let _ = on_text.send(String::from_utf8_lossy(&lines).into_owned());
                }
                Ok(())
            })
            .await;
        let last = String::from_utf8_lossy(&rest);
        let why = match done {
            Ok(_) => "The log ended.".to_string(),
            Err(e) => err(e),
        };
        let _ = on_text.send(format!("{last}\n[{why}]\n"));
    });
    let state = app.state::<AppState>();
    if let Some(old) = state.followed.lock().unwrap().insert(id, task) {
        old.abort();
    }
    Ok(())
}

/// Also ends `run_many`.
#[tauri::command]
pub fn stop_following(state: State<'_, AppState>, id: u64) {
    if let Some(task) = state.followed.lock().unwrap().remove(&id) {
        task.abort();
    }
}

// ---------- one command on many servers ----------

#[derive(Serialize)]
pub struct ManyEvent {
    name: String,
    #[serde(flatten)]
    progress: many::Progress,
}

/// Starts `command` on all of `names`; `stop_following` with the same id, which
/// the window chooses, stops it. Returns why it was not started, unless the
/// user is `sure`.
#[tauri::command]
pub async fn run_many(
    app: AppHandle,
    names: Vec<String>,
    command: String,
    sure: bool,
    id: u64,
    on_event: Channel<ManyEvent>,
) -> R<Option<&'static str>> {
    if !sure && let Some(why) = access::dangerous(&command) {
        return Ok(Some(why));
    }
    let opener = app.clone();
    let open = move |name: String, ask: bool| {
        let app = opener.clone();
        async move {
            let session = if ask {
                session(&app, &name).await.map(Some)
            } else {
                session_unasked(&app, &name).await
            };
            session.map_err(anyhow::Error::msg)
        }
    };
    let task = tauri::async_runtime::spawn(async move {
        many::run(names, &command, open, move |name, progress| {
            let _ = on_event.send(ManyEvent {
                name: name.to_string(),
                progress,
            });
        })
        .await;
    });
    let state = app.state::<AppState>();
    if let Some(old) = state.followed.lock().unwrap().insert(id, task) {
        old.abort();
    }
    Ok(None)
}

// ---------- security & network ----------

#[tauri::command]
pub async fn security_audit(app: AppHandle, name: String) -> R<authlog::Report> {
    let s = session(&app, &name).await?;
    let out = s.exec(authlog::LOG_COMMAND).await.map_err(err)?;
    let log = out.stdout_str();
    if log.trim().is_empty() {
        return Err(
            "could not read the SSH auth log; the user needs read access (root, group adm or systemd-journal)".into(),
        );
    }
    Ok(authlog::analyze(&log, 5))
}

#[derive(Serialize)]
pub struct NetView {
    result: netcheck::CheckResult,
    comparisons: Vec<netcheck::Comparison>,
    /// Oldest first, `result` included.
    history: Vec<netcheck::CheckResult>,
}

#[tauri::command]
pub async fn net_check(app: AppHandle, name: String) -> R<NetView> {
    let conn = find(&name)?;
    let s = session(&app, &name).await?;
    let result = netcheck::run(&s, &conn.name, &conn.host, &netcheck::Options::default()).await;
    let store = netcheck::Store::default_location().map_err(err)?;
    let history = store.load(&name);
    let comparisons = netcheck::compare(&result, &history);
    store.append(&result).map_err(err)?;
    Ok(NetView {
        result,
        comparisons,
        history: store.load(&name),
    })
}

/// Oldest first.
#[tauri::command]
pub fn net_history(name: String) -> R<Vec<netcheck::CheckResult>> {
    Ok(netcheck::Store::default_location()
        .map_err(err)?
        .load(&name))
}

// ---------- history & snippets ----------

#[tauri::command]
pub fn history_list(name: String) -> R<Vec<String>> {
    let mut h = History::for_connection(&name).map_err(err)?.search("");
    h.truncate(1000);
    Ok(h)
}

#[tauri::command]
pub fn snippets_list() -> R<Vec<Snippet>> {
    Ok(Snippets::load_default().map_err(err)?.items)
}

#[tauri::command]
pub fn snippet_save(snippet: Snippet) -> R<()> {
    let mut s = Snippets::load_default().map_err(err)?;
    s.remove(&snippet.name);
    s.add(snippet).map_err(err)?;
    s.save().map_err(err)
}

#[tauri::command]
pub fn snippet_delete(name: String) -> R<()> {
    let mut s = Snippets::load_default().map_err(err)?;
    s.remove(&name);
    s.save().map_err(err)
}

#[tauri::command]
pub fn snippet_placeholders(command: String) -> Vec<String> {
    snippets::placeholders(&command)
}

#[tauri::command]
pub fn snippet_render(command: String, values: Vec<(String, String)>) -> R<String> {
    snippets::render(&command, &values).map_err(err)
}

// ---------- AI ----------

#[derive(Serialize)]
pub struct Suggestion {
    text: String,
    insert: String,
    dangerous: bool,
}

async fn ai_context(app: &AppHandle, name: Option<&str>) -> ai::AiContext {
    let mut ctx = ai::AiContext::default();
    if let Some(name) = name
        && let Some(s) = app
            .state::<AppState>()
            .sessions
            .lock()
            .await
            .get(name)
            .cloned()
        && let Ok(out) = s
            .exec_timeout(
                &keys::posix(
                    "uname -srm; (. /etc/os-release 2>/dev/null && echo \"$PRETTY_NAME\")",
                ),
                Duration::from_secs(5),
            )
            .await
    {
        let info = out.stdout_str().replace('\n', " ");
        ctx.system = Some(info.trim().to_string()).filter(|s| !s.is_empty());
    }
    ctx
}

async fn assistant() -> R<ai::Assistant> {
    tauri::async_runtime::spawn_blocking(ai::Assistant::configured)
        .await
        .map_err(|e| e.to_string())?
        .map_err(err)
}

#[tauri::command]
pub async fn ai_suggest(app: AppHandle, name: Option<String>, request: String) -> R<Suggestion> {
    let assistant = assistant().await?;
    let ctx = ai_context(&app, name.as_deref()).await;
    let text = assistant
        .suggest_command(&request, &ctx)
        .await
        .map_err(err)?;
    let insert = ai::insert_text(&text);
    Ok(Suggestion {
        dangerous: ai::is_dangerous(&text),
        text,
        insert,
    })
}

#[tauri::command]
pub async fn ai_explain(app: AppHandle, name: Option<String>, text: String) -> R<String> {
    let assistant = assistant().await?;
    let ctx = ai_context(&app, name.as_deref()).await;
    let prompt = format!(
        "Explain this terminal output, focusing on the last command and any error, and how to fix it:\n\n{text}"
    );
    assistant.explain(&prompt, &ctx).await.map_err(err)
}

// ---------- recordings ----------

#[derive(Serialize)]
pub struct RecordingView {
    path: String,
    name: String,
    size: u64,
    encrypted: bool,
}

#[derive(Serialize)]
pub struct VaultView {
    exists: bool,
    created: Option<String>,
    recordings: Vec<RecordingView>,
}

#[tauri::command(async)] // off the UI thread
pub fn recordings() -> R<VaultView> {
    let dir = paths::recordings_dir().map_err(err)?;
    let vault = crypto::Vault::load(&crypto::Vault::default_path().map_err(err)?).map_err(err)?;
    let mut list: Vec<RecordingView> = recording::list(&dir)
        .into_iter()
        .map(|p| RecordingView {
            name: p
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            size: std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0),
            encrypted: recording::is_encrypted(&p),
            path: p.to_string_lossy().into_owned(),
        })
        .collect();
    list.reverse();
    Ok(VaultView {
        exists: vault.is_some(),
        created: vault.map(|v| {
            v.created
                .with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        }),
        recordings: list,
    })
}

#[tauri::command(async)] // off the UI thread
pub fn vault_init(passphrase: String) -> R<()> {
    if passphrase.chars().count() < 8 {
        return Err("use a passphrase of at least 8 characters".into());
    }
    let path = crypto::Vault::default_path().map_err(err)?;
    crypto::Vault::create(&passphrase)
        .map_err(err)?
        .save(&path)
        .map_err(err)
}

fn unlock(passphrase: Option<&str>) -> R<Option<x25519_dalek::StaticSecret>> {
    let Some(p) = passphrase.filter(|p| !p.is_empty()) else {
        return Ok(None);
    };
    let vault = crypto::Vault::load(&crypto::Vault::default_path().map_err(err)?)
        .map_err(err)?
        .ok_or("no recording vault")?;
    vault.unlock(p).map(Some).map_err(err)
}

#[derive(Serialize)]
pub struct CastView {
    width: u64,
    height: u64,
    title: String,
    /// (seconds, output)
    events: Vec<(f64, String)>,
}

#[tauri::command(async)] // off the UI thread
pub fn recording_load(path: String, passphrase: Option<String>) -> R<CastView> {
    let secret = unlock(passphrase.as_deref())?;
    let cast = recording::load(Path::new(&path), secret.as_ref()).map_err(err)?;
    Ok(CastView {
        width: cast.header["width"].as_u64().unwrap_or(80),
        height: cast.header["height"].as_u64().unwrap_or(24),
        title: cast.header["title"].as_str().unwrap_or("").to_string(),
        events: cast
            .events
            .into_iter()
            .filter(|e| e.kind == "o")
            .map(|e| (e.time, e.data))
            .collect(),
    })
}

#[derive(Serialize)]
pub struct HitView {
    file: String,
    time: f64,
    line: String,
}

#[tauri::command(async)] // off the UI thread
pub fn recordings_search(query: String, passphrase: Option<String>) -> R<(Vec<HitView>, usize)> {
    let secret = unlock(passphrase.as_deref())?;
    let r = recording::search(
        &paths::recordings_dir().map_err(err)?,
        &query,
        secret.as_ref(),
    )
    .map_err(err)?;
    Ok((
        r.hits
            .into_iter()
            .map(|h| HitView {
                file: h.file.to_string_lossy().into_owned(),
                time: h.time,
                line: h.line,
            })
            .collect(),
        r.locked,
    ))
}

// ---------- sync ----------

#[tauri::command(async)] // off the UI thread
pub fn sync_export(folder: String, passphrase: String, include_keys: bool) -> R<String> {
    let path = sync::resolve_path(Path::new(&folder));
    if path.exists() {
        let data = std::fs::read(&path).map_err(|e| e.to_string())?;
        sync::open(&data, &passphrase).map_err(|_| {
            format!(
                "the passphrase does not open the existing {}; use the same passphrase, or delete that file to start over",
                path.display()
            )
        })?;
    } else if passphrase.chars().count() < 8 {
        return Err("use a passphrase of at least 8 characters".into());
    }
    let store = load_store()?;
    let snippets = Snippets::load_default().map_err(err)?;
    let bundle = sync::build(&store, &snippets, include_keys).map_err(err)?;
    sync::write(&path, &sync::seal(&bundle, &passphrase).map_err(err)?).map_err(err)?;
    Ok(format!(
        "Wrote {}: {} connections, {} snippets, {} keys.",
        path.display(),
        bundle.connections.len(),
        bundle.snippets.len(),
        bundle.keys.len()
    ))
}

#[tauri::command(async)] // off the UI thread
pub fn sync_import(folder: String, passphrase: String) -> R<String> {
    let path = sync::resolve_path(Path::new(&folder));
    let data = std::fs::read(&path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    let bundle = sync::open(&data, &passphrase).map_err(err)?;
    let from = format!(
        "{} at {}",
        bundle.device,
        bundle
            .created
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M")
    );
    let ssh_dir = paths::ssh_dir().ok_or("no home directory")?;
    std::fs::create_dir_all(&ssh_dir).map_err(|e| e.to_string())?;
    let mut store = load_store()?;
    let mut snippets = Snippets::load_default().map_err(err)?;
    let r = sync::merge(bundle, &mut store, &mut snippets, &ssh_dir).map_err(err)?;
    store.save().map_err(err)?;
    snippets.save().map_err(err)?;
    let mut msg = format!(
        "Imported from {from}: {} added, {} updated, {} unchanged connections; {} snippets; {} new keys.",
        r.added.len(),
        r.updated.len(),
        r.unchanged,
        r.snippets,
        r.keys_written.len()
    );
    for (name, p) in &r.keys_renamed {
        msg.push_str(&format!(
            "\nKey {name} differs from your local one; the synced key is at {}.",
            p.display()
        ));
    }
    Ok(msg)
}

// ---------- agents ----------

#[derive(Serialize)]
pub struct AgentsView {
    registry: agents::Registry,
    allowed: Vec<String>,
    log: Vec<audit::Entry>,
}

#[tauri::command]
pub fn agents_overview() -> R<AgentsView> {
    let mut log = audit::tail(&paths::agent_audit_log().map_err(err)?, 100).unwrap_or_default();
    log.reverse();
    Ok(AgentsView {
        registry: agents::Registry::load_default().map_err(err)?,
        allowed: load_store()?
            .connections
            .iter()
            .filter(|c| c.agent_allowed)
            .map(|c| c.name.clone())
            .collect(),
        log,
    })
}

#[derive(Serialize)]
pub struct SkillView {
    #[serde(flatten)]
    skill: termirustin_core::skills::Skill,
    files: usize,
    bytes: u64,
    status: Vec<termirustin_core::skills::Status>,
}

#[derive(Serialize)]
pub struct SkillsView {
    skills: Vec<SkillView>,
    tools: Vec<(&'static str, Option<String>)>,
}

/// Bundled agent skills and where each one is installed.
#[tauri::command]
pub async fn skills_overview() -> R<SkillsView> {
    use termirustin_core::skills;
    tauri::async_runtime::spawn_blocking(|| -> R<SkillsView> {
        let mut out = Vec::new();
        for skill in skills::catalog() {
            let (files, bytes) = skills::size(&skill);
            let status = skills::status(&skill).map_err(err)?;
            out.push(SkillView {
                skill,
                files,
                bytes,
                status,
            });
        }
        Ok(SkillsView {
            skills: out,
            tools: skills::tool_versions(),
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn skill_install(skill: String, harness: String, replace: bool) -> R<String> {
    use termirustin_core::skills;
    tauri::async_runtime::spawn_blocking(move || {
        let s = skills::find(&skill).map_err(err)?;
        let path = skills::install(&s, &harness, replace).map_err(err)?;
        Ok(path.display().to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn skill_remove(skill: String, harness: String) -> R<String> {
    use termirustin_core::skills;
    tauri::async_runtime::spawn_blocking(move || {
        let s = skills::find(&skill).map_err(err)?;
        let path = skills::uninstall(&s, &harness).map_err(err)?;
        Ok(path.display().to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn skill_license(skill: String) -> R<String> {
    Ok(termirustin_core::skills::find(&skill)
        .map_err(err)?
        .license_text
        .to_string())
}

#[tauri::command]
pub fn agent_set(name: String, approved: bool) -> R<()> {
    let mut reg = agents::Registry::load_default().map_err(err)?;
    if approved {
        reg.approve(&name);
    } else {
        reg.revoke(&name);
    }
    reg.save().map_err(err)
}
