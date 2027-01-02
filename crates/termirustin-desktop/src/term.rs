//! Connections, prompts, terminal tabs and the Agent Bridge link.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use russh::ChannelMsg;
use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::{mpsc, oneshot};

use termirustin_core::access::{self, AgentAccess};
use termirustin_core::agent_link::{self, AgentShell, Request};
use termirustin_core::alerts::Watch;
use termirustin_core::forward::Tunnel;
use termirustin_core::recording::{self, Recorder};
use termirustin_core::snippets::{self, History, LineCapture};
use termirustin_core::ssh::{ConnectOptions, Prompter, Unattended};
use termirustin_core::zmodem::{self, Direction};
use termirustin_core::{Connection, SshSession, Store, crypto, paths};

pub type R<T> = Result<T, String>;

pub fn err(e: anyhow::Error) -> String {
    format!("{e:#}")
}

pub enum TermCmd {
    Data(Vec<u8>),
    Resize(u16, u16),
    Close,
    StartRec(Recorder),
    StopRec(oneshot::Sender<Option<PathBuf>>),
    Agent(Request),
    /// Files picked for a server-side `rz`, or any list to accept what `sz`
    /// sends (None: declined).
    ZmodemSend(Option<Vec<PathBuf>>),
    ZmodemCancel,
}

#[derive(Clone, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum TermEvent {
    Data {
        data: String,
    },
    Exit {
        code: Option<u32>,
    },
    /// rz/sz: `stage` is "pick" (choose files to send), "offer" (the server
    /// wants to send files: ask), "start",
    /// "progress" or "done" (`ok` says whether it worked).
    Transfer {
        stage: &'static str,
        text: String,
        ok: bool,
    },
}

pub struct Term {
    pub conn: String,
    /// Where it was opened: the profile may name another server by now.
    destination: String,
    pub agent: Option<String>,
    /// An agent's command is running here.
    agent_busy: Arc<AtomicBool>,
    tx: mpsc::UnboundedSender<TermCmd>,
    history: Option<History>,
    capture: LineCapture,
    recording: bool,
    alive: bool,
}

impl Term {
    /// Record entered commands once the server has echoed them.
    fn output(&mut self, data: &[u8]) {
        if let Some(h) = &self.history {
            for line in self.capture.output(data) {
                let _ = h.push(&line);
            }
        }
    }
}

#[derive(Default)]
pub struct AppState {
    /// The question whether to quit is on screen.
    pub asking_to_quit: AtomicBool,
    pub sessions: tokio::sync::Mutex<HashMap<String, Arc<SshSession>>>,
    /// Held per server while connecting, so two views of it never ask twice
    /// and a server that does not answer holds up nobody else.
    connect_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Held while a question is on screen: one at a time.
    prompt_lock: Mutex<()>,
    pub terms: Mutex<HashMap<u64, Term>>,
    next_id: AtomicU64,
    prompts: Mutex<HashMap<u64, std::sync::mpsc::Sender<Option<String>>>>,
    /// Agent commands waiting for the UI to open their tab.
    agent_queue: Mutex<Vec<Request>>,
    /// Agent commands waiting for the user's approval.
    approvals: Mutex<HashMap<u64, Request>>,
    /// Running tunnels by connection and rule; None: starting.
    pub tunnels: Mutex<HashMap<(String, String), Option<Tunnel>>>,
    /// What was already warned about, per server.
    pub watches: Mutex<HashMap<String, Watch>>,
    /// Limits or settings changed: the background checks look again.
    pub alerts_changed: tokio::sync::Notify,
    /// Service logs being followed and commands running on many servers, by
    /// the window's number for them.
    pub followed: Mutex<HashMap<u64, tauri::async_runtime::JoinHandle<()>>>,
    pub monitor_prev:
        Mutex<HashMap<String, (termirustin_core::monitor::Snapshot, std::time::Instant)>>,
}

impl AppState {
    fn id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed) + 1
    }
}

#[derive(Clone, Serialize)]
struct PromptRequest {
    id: u64,
    kind: &'static str,
    message: String,
}

/// Asks questions (passwords, 2FA codes, unknown host keys) in the window.
struct GuiPrompter {
    app: AppHandle,
}

impl GuiPrompter {
    fn ask(&self, kind: &'static str, message: String) -> Option<String> {
        let state = self.app.state::<AppState>();
        // The SSH handshake calls this synchronously from async code; let
        // the runtime move other tasks off this thread while we wait.
        tokio::task::block_in_place(|| {
            let _one_at_a_time = state.prompt_lock.lock().unwrap_or_else(|e| e.into_inner());
            let id = state.id();
            let (tx, rx) = std::sync::mpsc::channel();
            state.prompts.lock().unwrap().insert(id, tx);
            let _ = self.app.emit("prompt", PromptRequest { id, kind, message });
            let answer = rx.recv_timeout(Duration::from_secs(300));
            state.prompts.lock().unwrap().remove(&id);
            answer.ok().flatten()
        })
    }
}

impl Prompter for GuiPrompter {
    fn secret(&self, prompt: &str) -> Option<String> {
        self.ask(
            "secret",
            prompt.trim_end().trim_end_matches(':').to_string(),
        )
    }

    fn text(&self, prompt: &str) -> Option<String> {
        self.ask("text", prompt.trim_end().trim_end_matches(':').to_string())
    }

    fn message(&self, text: &str) {
        let _ = self.app.emit("notice", text.to_string());
    }

    fn confirm_host_key(&self, host: &str, port: u16, algorithm: &str, fingerprint: &str) -> bool {
        let target = if port == 22 {
            host.to_string()
        } else {
            format!("[{host}]:{port}")
        };
        self.ask(
            "hostkey",
            format!(
                "The authenticity of host {target} can't be established.\n{algorithm} key fingerprint:\n{fingerprint}\n\nTrust this host and remember its key?"
            ),
        )
        .is_some_and(|a| a == "yes")
    }
}

#[tauri::command]
pub fn answer_prompt(state: State<'_, AppState>, id: u64, value: Option<String>) {
    if let Some(tx) = state.prompts.lock().unwrap().remove(&id) {
        let _ = tx.send(value);
    }
}

pub fn load_store() -> R<Store> {
    Store::load_default().map_err(err)
}

pub fn find(name: &str) -> R<Connection> {
    load_store()?
        .get(name)
        .cloned()
        .ok_or_else(|| format!("no saved connection named '{name}'"))
}

/// The open connection to a saved server, unless it dropped or the profile
/// now names another server.
pub async fn open_session(state: &AppState, name: &str) -> R<Option<Arc<SshSession>>> {
    let store = load_store()?;
    let conn = store
        .get(name)
        .ok_or_else(|| format!("no saved connection named '{name}'"))?;
    Ok(state
        .sessions
        .lock()
        .await
        .get(name)
        .filter(|s| s.serves(conn, &store))
        .cloned())
}

/// The shared connection to a saved server, connecting when needed.
pub async fn session(app: &AppHandle, name: &str) -> R<Arc<SshSession>> {
    session_with(app, name, Arc::new(GuiPrompter { app: app.clone() })).await
}

/// The same, but None if it would have to ask the user something.
pub async fn session_unasked(app: &AppHandle, name: &str) -> R<Option<Arc<SshSession>>> {
    let prompter = Arc::new(Unattended::default());
    match session_with(app, name, prompter.clone()).await {
        Ok(s) => Ok(Some(s)),
        Err(_) if prompter.was_asked() => Ok(None),
        Err(e) => Err(e),
    }
}

async fn session_with(
    app: &AppHandle,
    name: &str,
    prompter: Arc<dyn Prompter>,
) -> R<Arc<SshSession>> {
    let state = app.state::<AppState>();
    if let Some(s) = open_session(&state, name).await? {
        return Ok(s);
    }
    let lock = state
        .connect_locks
        .lock()
        .unwrap()
        .entry(name.to_string())
        .or_default()
        .clone();
    let _guard = lock.lock().await;
    if let Some(s) = open_session(&state, name).await? {
        return Ok(s);
    }
    let store = load_store()?;
    let conn = store
        .get(name)
        .cloned()
        .ok_or_else(|| format!("no saved connection named '{name}'"))?;
    let session = Arc::new(
        SshSession::connect(&conn, &store, &ConnectOptions::default(), prompter)
            .await
            .map_err(err)?,
    );
    state
        .sessions
        .lock()
        .await
        .insert(name.to_string(), session.clone());
    Ok(session)
}

#[tauri::command]
pub async fn open_terminal(
    app: AppHandle,
    name: String,
    cols: u16,
    rows: u16,
    agent: Option<String>,
    on_event: Channel<TermEvent>,
) -> R<u64> {
    let mut s = session(&app, &name).await?;
    let channel = match s
        .open_shell("xterm-256color", cols as u32, rows as u32)
        .await
    {
        Ok(c) => c,
        Err(_) => {
            // The shared connection went away: reconnect once.
            app.state::<AppState>().sessions.lock().await.remove(&name);
            s = session(&app, &name).await?;
            s.open_shell("xterm-256color", cols as u32, rows as u32)
                .await
                .map_err(err)?
        }
    };
    let state = app.state::<AppState>();
    let id = state.id();
    let (tx, rx) = mpsc::unbounded_channel();
    let agent_busy = Arc::new(AtomicBool::new(false));
    state.terms.lock().unwrap().insert(
        id,
        Term {
            conn: name.clone(),
            destination: s.label.clone(),
            agent: agent.clone(),
            agent_busy: agent_busy.clone(),
            tx: tx.clone(),
            history: History::for_connection(&name).ok(),
            capture: LineCapture::default(),
            recording: false,
            alive: true,
        },
    );
    tauri::async_runtime::spawn(pump(
        app.clone(),
        id,
        channel,
        rx,
        on_event,
        agent_busy.clone(),
    ));
    // Run agent commands that were waiting for this tab.
    if let Some(agent) = agent {
        let waiting: Vec<Request> = {
            let mut q = state.agent_queue.lock().unwrap();
            let (mine, rest) = q
                .drain(..)
                .partition(|r| r.connection == name && r.agent == agent);
            *q = rest;
            mine
        };
        for req in waiting {
            agent_busy.store(true, Ordering::SeqCst);
            let _ = tx.send(TermCmd::Agent(req));
        }
    }
    Ok(id)
}

async fn pump(
    app: AppHandle,
    id: u64,
    mut channel: russh::Channel<russh::client::Msg>,
    mut rx: mpsc::UnboundedReceiver<TermCmd>,
    out: Channel<TermEvent>,
    agent_busy: Arc<AtomicBool>,
) {
    let b64 = base64::engine::general_purpose::STANDARD;
    let mut recorder: Option<Recorder> = None;
    let mut agent_shell = AgentShell::default();
    let mut exit = None;
    // rz/sz: bytes the local tool sends to the server, and its progress.
    let (zout_tx, mut zout_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let (zev_tx, mut zev_rx) = mpsc::unbounded_channel::<zmodem::Event>();
    let mut transfer: Option<zmodem::Transfer> = None;
    // Server output held while the user picks files for the server's `rz`, or
    // decides about files its `sz` wants to send.
    let mut held: Option<(Direction, Vec<u8>)> = None;
    let download_dir = paths::download_dir().unwrap_or_else(|| PathBuf::from("."));
    let start = |direction: Direction, files: &[PathBuf]| {
        let zout = zout_tx.clone();
        let zev = zev_tx.clone();
        zmodem::start(
            direction,
            files,
            &download_dir,
            move |d| {
                let _ = zout.send(d);
            },
            move |ev| {
                let _ = zev.send(ev);
            },
        )
    };
    let notice = |stage: &'static str, text: String, ok: bool| {
        let _ = out.send(TermEvent::Transfer { stage, text, ok });
    };
    loop {
        tokio::select! {
            cmd = rx.recv() => match cmd {
                Some(TermCmd::Data(d)) => {
                    if transfer.is_some() {
                        // Keys go nowhere during a transfer; Ctrl+C cancels it.
                        if d.contains(&0x03) {
                            if let Some(t) = transfer.as_mut() {
                                t.cancel();
                            }
                            let _ = channel.data(zmodem::CANCEL).await;
                        }
                        continue;
                    }
                    if held.is_some() {
                        continue;
                    }
                    if channel.data(&d[..]).await.is_err() {
                        break;
                    }
                }
                Some(TermCmd::ZmodemSend(files)) => {
                    let Some((direction, rest)) = held.take() else { continue };
                    let receive = direction == Direction::Receive;
                    match files {
                        Some(files) if receive || !files.is_empty() => match start(direction, &files) {
                            Ok(t) => {
                                t.feed(&rest);
                                transfer = Some(t);
                                let text = if receive {
                                    format!("Receiving into {} — Ctrl+C cancels", download_dir.display())
                                } else {
                                    format!("Sending {} file(s)…", files.len())
                                };
                                notice("start", text, true);
                            }
                            Err(e) => {
                                let _ = channel.data(zmodem::CANCEL).await;
                                notice("done", err(e), false);
                            }
                        },
                        _ => {
                            let _ = channel.data(zmodem::CANCEL).await;
                            if receive {
                                // What looked like a transfer may just be text: show it.
                                let _ = out.send(TermEvent::Data { data: b64.encode(&rest) });
                                notice("done", "Files from the server declined.".into(), false);
                            } else {
                                notice("done", "Upload cancelled.".into(), false);
                            }
                        }
                    }
                }
                Some(TermCmd::ZmodemCancel) => {
                    if let Some(t) = transfer.as_mut() {
                        t.cancel();
                    }
                    if held.take().is_some() || transfer.is_some() {
                        let _ = channel.data(zmodem::CANCEL).await;
                    }
                }
                Some(TermCmd::Resize(c, r)) => {
                    let _ = channel.window_change(c as u32, r as u32, 0, 0).await;
                    if let Some(rec) = recorder.as_mut() {
                        let _ = rec.resize(c, r);
                    }
                }
                Some(TermCmd::StartRec(rec)) => recorder = Some(rec),
                Some(TermCmd::StopRec(reply)) => {
                    let _ = reply.send(recorder.take().and_then(|r| r.finish().ok()));
                }
                Some(TermCmd::Agent(req)) => {
                    let typed = agent_shell.run(req);
                    agent_busy.store(agent_shell.busy(), Ordering::SeqCst);
                    if !typed.is_empty() && channel.data(&typed[..]).await.is_err() {
                        break;
                    }
                }
                Some(TermCmd::Close) | None => {
                    let _ = channel.close().await;
                    break;
                }
            },
            Some(bytes) = zout_rx.recv() => {
                if channel.data(&bytes[..]).await.is_err() {
                    break;
                }
            }
            Some(ev) = zev_rx.recv() => match ev {
                zmodem::Event::Progress(line) => {
                    if transfer.is_some() {
                        notice("progress", line, true);
                    }
                }
                zmodem::Event::Done(result) => {
                    let direction = transfer.take().map(|t| t.direction);
                    match (result, direction) {
                        (Ok(()), Some(Direction::Receive)) => notice(
                            "done",
                            format!("Download finished, saved in {}", download_dir.display()),
                            true,
                        ),
                        (Ok(()), _) => notice("done", "Upload finished.".into(), true),
                        (Err(e), _) => notice("done", format!("Transfer failed: {e}"), false),
                    }
                }
            },
            msg = channel.wait() => match msg {
                Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                    let data: &[u8] = match &transfer {
                        Some(t) if !t.finished() => {
                            t.feed(&data);
                            continue;
                        }
                        // The transfer is over: this is the shell again.
                        Some(_) => zmodem::after_transfer(&data),
                        None => &data,
                    };
                    if let Some((_, h)) = held.as_mut() {
                        h.extend_from_slice(data);
                        continue;
                    }
                    let (shown, found) = match zmodem::detect(data) {
                        Some((dir, at)) => (&data[..at], Some((dir, data[at..].to_vec()))),
                        None => (data, None),
                    };
                    if !shown.is_empty() {
                        let _ = with_term(&app.state::<AppState>(), id, |t| t.output(shown));
                        if let Some(rec) = recorder.as_mut() && rec.output(shown).is_err() {
                            recorder = None;
                        }
                        if agent_shell.busy() {
                            let typed = agent_shell.output(shown);
                            agent_busy.store(agent_shell.busy(), Ordering::SeqCst);
                            if !typed.is_empty() && channel.data(&typed[..]).await.is_err() {
                                break;
                            }
                        }
                        if out.send(TermEvent::Data { data: b64.encode(shown) }).is_err() {
                            break;
                        }
                    }
                    match found {
                        Some((Direction::Receive, rest)) => {
                            held = Some((Direction::Receive, rest));
                            notice("offer", download_dir.display().to_string(), true);
                        }
                        Some((Direction::Send, rest)) => {
                            held = Some((Direction::Send, rest));
                            notice("pick", "The server is waiting for files (rz).".into(), true);
                        }
                        None => {}
                    }
                }
                Some(ChannelMsg::ExitStatus { exit_status }) => exit = Some(exit_status),
                Some(ChannelMsg::Close) | None => break,
                _ => {}
            },
        }
    }
    agent_shell.closed();
    if let Some(rec) = recorder {
        let _ = rec.finish();
    }
    let _ = out.send(TermEvent::Exit { code: exit });
    if let Some(t) = app.state::<AppState>().terms.lock().unwrap().get_mut(&id) {
        t.alive = false;
    }
}

fn with_term<T>(state: &AppState, id: u64, f: impl FnOnce(&mut Term) -> T) -> R<T> {
    state
        .terms
        .lock()
        .unwrap()
        .get_mut(&id)
        .map(f)
        .ok_or_else(|| "this terminal is closed".to_string())
}

#[tauri::command]
pub fn term_write(state: State<'_, AppState>, id: u64, data: String) -> R<()> {
    with_term(&state, id, |t| {
        if let Some(h) = &t.history {
            for line in t.capture.feed(data.as_bytes()) {
                let _ = h.push(&line);
            }
        }
        let _ = t.tx.send(TermCmd::Data(data.into_bytes()));
    })
}

/// Type text at the prompt without running it (and without recording it as
/// history). `bracketed`: the shell has bracketed paste on.
#[tauri::command]
pub fn term_insert(state: State<'_, AppState>, id: u64, text: String, bracketed: bool) -> R<()> {
    let text = snippets::insertable(&text, bracketed).ok_or(
        "Not inserted: it has several lines, and this shell would run them right away (no bracketed paste).",
    )?;
    with_term(&state, id, |t| {
        t.capture.inserted();
        let _ = t.tx.send(TermCmd::Data(text.into_bytes()));
    })
}

/// Answer a server-side `rz` (the files to send) or `sz` (any list accepts
/// its files), or None to decline. With
/// `cancel`, stop a running rz/sz instead.
#[tauri::command]
pub fn term_zmodem(
    state: State<'_, AppState>,
    id: u64,
    files: Option<Vec<String>>,
    cancel: bool,
) -> R<()> {
    with_term(&state, id, |t| {
        let cmd = if cancel {
            TermCmd::ZmodemCancel
        } else {
            TermCmd::ZmodemSend(files.map(|f| f.into_iter().map(PathBuf::from).collect()))
        };
        let _ = t.tx.send(cmd);
    })
}

#[tauri::command]
pub fn term_resize(state: State<'_, AppState>, id: u64, cols: u16, rows: u16) -> R<()> {
    with_term(&state, id, |t| {
        let _ = t.tx.send(TermCmd::Resize(cols.max(2), rows.max(2)));
    })
}

#[tauri::command]
pub fn term_close(state: State<'_, AppState>, id: u64) {
    if let Some(t) = state.terms.lock().unwrap().remove(&id) {
        let _ = t.tx.send(TermCmd::Close);
    }
}

#[derive(Serialize)]
pub struct RecordState {
    recording: bool,
    message: String,
}

/// Start or stop recording a terminal. Recordings are encrypted when a
/// vault exists.
#[tauri::command]
pub async fn term_record(
    state: State<'_, AppState>,
    id: u64,
    cols: u16,
    rows: u16,
) -> R<RecordState> {
    let (tx, recording, conn) =
        with_term(&state, id, |t| (t.tx.clone(), t.recording, t.conn.clone()))?;
    if recording {
        let (reply, wait) = oneshot::channel();
        let _ = tx.send(TermCmd::StopRec(reply));
        let path = wait.await.ok().flatten();
        with_term(&state, id, |t| t.recording = false)?;
        return Ok(RecordState {
            recording: false,
            message: match path {
                Some(p) => format!("Recording saved to {}", p.display()),
                None => "Recording stopped.".into(),
            },
        });
    }
    let vault = crypto::Vault::load(&crypto::Vault::default_path().map_err(err)?).map_err(err)?;
    let public = vault
        .as_ref()
        .map(|v| v.public_key())
        .transpose()
        .map_err(err)?;
    let path = recording::new_recording_path(
        &paths::recordings_dir().map_err(err)?,
        &conn,
        public.is_some(),
    );
    let rec = Recorder::create(&path, cols, rows, &conn, public.as_ref()).map_err(err)?;
    let _ = tx.send(TermCmd::StartRec(rec));
    with_term(&state, id, |t| t.recording = true)?;
    Ok(RecordState {
        recording: true,
        message: format!(
            "Recording to {}{}",
            path.display(),
            if public.is_some() {
                " (encrypted)"
            } else {
                " — not encrypted; create a vault under Recordings to encrypt"
            }
        ),
    })
}

/// Terminals that would end if the app quit now.
pub fn live_terminals(app: &AppHandle) -> usize {
    let state = app.state::<AppState>();
    let terms = state.terms.lock().unwrap();
    terms.values().filter(|t| t.alive).count()
}

/// The app is quitting: write recordings out to the end.
pub fn finish_recordings(app: &AppHandle) {
    let recording: Vec<_> = {
        let state = app.state::<AppState>();
        let terms = state.terms.lock().unwrap();
        terms
            .values()
            .filter(|t| t.alive && t.recording)
            .map(|t| t.tx.clone())
            .collect()
    };
    if recording.is_empty() {
        return;
    }
    tauri::async_runtime::block_on(async {
        let all = async {
            for tx in recording {
                let (reply, done) = oneshot::channel();
                let _ = tx.send(TermCmd::StopRec(reply));
                let _ = done.await;
            }
        };
        let _ = tokio::time::timeout(Duration::from_secs(2), all).await;
    });
}

/// A connection was renamed: its open terminals and session follow.
pub async fn renamed(state: &AppState, old: &str, new: &str) {
    for t in state.terms.lock().unwrap().values_mut() {
        if t.conn == old {
            t.conn = new.to_string();
            t.history = History::for_connection(new).ok();
        }
    }
    {
        let mut tunnels = state.tunnels.lock().unwrap();
        let mine: Vec<_> = tunnels.keys().filter(|k| k.0 == old).cloned().collect();
        for key in mine {
            // One that is still starting finds its entry gone and stops.
            if let Some(Some(t)) = tunnels.remove(&key) {
                tunnels.insert((new.to_string(), key.1), Some(t));
            }
        }
    }
    let mut sessions = state.sessions.lock().await;
    if let Some(s) = sessions.remove(old) {
        sessions.insert(new.to_string(), s);
    }
}

#[derive(Clone, Serialize)]
struct AgentOpen {
    connection: String,
    agent: String,
    command: String,
}

/// Listen for the Agent Bridge (`termirustin agent serve`). Its commands
/// run in a visible tab labelled with the agent's name.
pub fn start_agent_link(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let Some(_guard) = agent_link::listen(tx).await else {
            let _ = app.emit(
                "notice",
                "Another TermiRustin workspace is receiving agent commands; agent commands will not appear here.".to_string(),
            );
            return;
        };
        while let Some(req) = rx.recv().await {
            on_agent_request(&app, req, false);
        }
    });
}

#[derive(Clone, Serialize)]
struct AgentApproval {
    id: u64,
    connection: String,
    agent: String,
    command: String,
    why: &'static str,
}

/// Show the command to the user and hold it until they answer or the agent
/// gives up.
fn ask_approval(app: &AppHandle, req: Request, why: &'static str) {
    let state = app.state::<AppState>();
    let id = state.id();
    let question = AgentApproval {
        id,
        connection: req.connection.clone(),
        agent: req.agent.clone(),
        command: req.command.clone(),
        why,
    };
    state.approvals.lock().unwrap().insert(id, req);
    let _ = app.emit("agent-approval", question);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let state = app.state::<AppState>();
            let mut waiting = state.approvals.lock().unwrap();
            match waiting.get(&id) {
                None => return,
                Some(req) if req.abandoned() => {
                    waiting.remove(&id);
                    break;
                }
                Some(_) => {}
            }
        }
        let _ = app.emit("agent-approval-gone", id);
    });
}

/// The user's answer to an "agent-approval" question.
#[tauri::command]
pub fn answer_agent(app: AppHandle, id: u64, approve: bool) {
    let req = app
        .state::<AppState>()
        .approvals
        .lock()
        .unwrap()
        .remove(&id);
    match req {
        // Nobody would see the result of a command the agent gave up on.
        Some(req) if approve && req.abandoned() => {
            let _ = app.emit("agent-approval-gone", id);
        }
        Some(req) if approve => on_agent_request(&app, req, true),
        Some(req) => req.fail("the user refused this command".into()),
        None => {}
    }
}

fn on_agent_request(app: &AppHandle, req: Request, approved: bool) {
    let destination = match find(&req.connection) {
        Ok(c) if c.agent_allowed => {
            if c.agent_access == AgentAccess::ReadOnly {
                let msg = format!("agents may only read on '{}'", req.connection);
                req.fail(msg);
                return;
            }
            if !approved && let Some(why) = access::needs_approval(&c, &req.command) {
                ask_approval(app, req, why);
                return;
            }
            c.destination()
        }
        Ok(_) => {
            let msg = format!("agent access to '{}' is not allowed", req.connection);
            req.fail(msg);
            return;
        }
        Err(e) => {
            req.fail(e);
            return;
        }
    };
    let state = app.state::<AppState>();
    let existing = state
        .terms
        .lock()
        .unwrap()
        .values()
        .find(|t| {
            t.alive
                && t.conn == req.connection
                && t.destination == destination
                && t.agent.as_deref() == Some(&req.agent)
                // A program still running there would read this as input.
                && !t.agent_busy.swap(true, Ordering::SeqCst)
        })
        .map(|t| t.tx.clone());
    let _ = app.emit(
        "agent-command",
        AgentOpen {
            connection: req.connection.clone(),
            agent: req.agent.clone(),
            command: req.command.clone(),
        },
    );
    match existing {
        Some(tx) => {
            let _ = tx.send(TermCmd::Agent(req));
        }
        None => {
            let open = AgentOpen {
                connection: req.connection.clone(),
                agent: req.agent.clone(),
                command: req.command.clone(),
            };
            state.agent_queue.lock().unwrap().push(req);
            let _ = app.emit("agent-open", open);
        }
    }
}

/// The window could not open an agent's tab: fail its waiting commands.
#[tauri::command]
pub fn agent_open_failed(
    state: State<'_, AppState>,
    connection: String,
    agent: String,
    error: String,
) {
    let failed: Vec<Request> = {
        let mut q = state.agent_queue.lock().unwrap();
        let (mine, rest) = q
            .drain(..)
            .partition(|r| r.connection == connection && r.agent == agent);
        *q = rest;
        mine
    };
    for r in failed {
        r.fail(error.clone());
    }
}
