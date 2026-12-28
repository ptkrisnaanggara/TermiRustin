//! The workspace: several remote shells in tabs inside one window, with a
//! terminal emulator per tab (vt100), command history and snippet pickers, and
//! the AI assistant.
//!
//! Shortcuts use Alt so that every Ctrl key still reaches the remote shell:
//! Alt+1..9 switch tab, Alt+n / Alt+p next / previous, Alt+t new tab,
//! Alt+d duplicate, Alt+w close, Alt+j history, Alt+s snippets, Alt+k AI
//! command, Alt+l AI explain, Alt+f files, Alt+m monitor, Alt+r record,
//! Alt+v split view, Alt+o other pane, Alt+/ search, Alt+u tunnels,
//! Shift+PgUp/PgDn scroll back, Alt+h help, Alt+q quit.
//!
//! When a connection is lost, its tabs get a new shell once the server can be
//! reached again.
//!
//! The mouse is captured: the wheel scrolls back, dragging selects text and
//! copies it (OSC 52), a right click pastes it. Programs that ask for the
//! mouse get it, unless Shift is held.

use std::collections::{HashMap, VecDeque};
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use crossterm::event::{
    Event, EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use futures_util::StreamExt;
use ratatui::DefaultTerminal;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use russh::ChannelMsg;
use tokio::sync::mpsc;

use termirustin_core::access::{self, AgentAccess};
use termirustin_core::forward::{self, Forward, Tunnel};
use termirustin_core::recording::Recorder;
use termirustin_core::snippets::{self, History, LineCapture, Snippets};
use termirustin_core::ssh::refused;
use termirustin_core::{Connection, SshSession, Store, ai, keys};

const SCROLLBACK: usize = 5000;
/// How long to try to get a lost connection back.
const RECONNECT_FOR: Duration = Duration::from_secs(3600);
/// What a full-screen program may have left switched on when its connection
/// was lost, and a line between the old shell and the new one.
const RESET_MODES: &[u8] = b"\x1b[?1049l\x1b[?1l\x1b>\x1b[?9l\x1b[?1000l\x1b[?1002l\x1b[?1003l\
\x1b[?1005l\x1b[?1006l\x1b[?2004l\x1b[?25h\x1b[r\x1b[0m\x1b[999;1H\r\n\
\x1b[2m-- connected again, in a new shell --\x1b[0m\r\n";

/// Commands from the UI to a tab's channel task.
enum TabCmd {
    Data(Vec<u8>),
    Resize(u16, u16),
    Close,
}

/// Everything that arrives asynchronously.
pub enum AppEvent {
    Output(u64, Vec<u8>),
    Closed(u64, Option<u32>),
    Ai(u64, AiKind, Result<String, String>),
    Zmodem(u64, crate::zmodem::Event),
    /// A command from an AI agent (via the Agent Bridge) to run in a tab
    /// labelled with the agent's name.
    Agent(crate::agent_link::Request),
    /// News about a connection that was lost.
    Link(String, Link),
    /// A tunnel (connection and rule) is up, or could not be started.
    Tunnel((String, String), Result<Tunnel, String>),
}

pub enum Link {
    Lost,
    Back(Arc<SshSession>),
    GivenUp(String),
}

#[derive(Clone, Copy, PartialEq)]
pub enum AiKind {
    Suggest,
    Explain,
}

/// Window title set by the remote side (OSC 0/2).
#[derive(Default)]
struct Callbacks {
    title: Option<String>,
}

impl vt100::Callbacks for Callbacks {
    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        self.title = Some(String::from_utf8_lossy(title).into_owned());
    }
}

struct Tab {
    id: u64,
    conn: Connection,
    /// Set for tabs an AI agent runs commands in.
    agent: Option<String>,
    parser: vt100::Parser<Callbacks>,
    tx: mpsc::UnboundedSender<TabCmd>,
    recorder: Option<Recorder>,
    history: Option<History>,
    capture: LineCapture,
    /// `Some(exit status)` once the shell has ended.
    ended: Option<Option<u32>>,
    scroll: usize,
    /// Runs the agent's commands in this tab.
    agent_shell: crate::agent_link::AgentShell,
    /// A running rz/sz transfer: output goes to it instead of the screen.
    zmodem: Option<crate::zmodem::Transfer>,
    /// Output held back while asking which file to send, or whether to
    /// receive what the server offers.
    zmodem_wait: Option<(crate::zmodem::Direction, Vec<u8>)>,
    /// Text selected with the mouse.
    sel: Option<Selection>,
    /// Columns and rows, those of the pane it was last shown in.
    size: (u16, u16),
    /// The connection was lost and is being tried again.
    waiting: bool,
}

/// A mouse selection. Lines are counted so that they stay put while the
/// view scrolls: line = screen row − scrollback offset.
#[derive(Clone, Copy)]
struct Selection {
    anchor: (i64, u16),
    head: (i64, u16),
    dragging: bool,
}

impl Selection {
    fn ordered(&self) -> ((i64, u16), (i64, u16)) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    fn contains(&self, line: i64, col: u16) -> bool {
        let (a, b) = self.ordered();
        (line, col) >= a && (line, col) <= b
    }
}

impl Tab {
    fn label(&self, index: usize) -> String {
        let mut s = format!("{}:{}", index + 1, self.conn.name);
        if let Some(a) = &self.agent {
            s.push_str(&format!(" [{a}]"));
        }
        if self.recorder.is_some() {
            s.push_str(" ●");
        }
        if self.waiting {
            s.push_str(" (reconnecting)");
        } else if self.ended.is_some() {
            s.push_str(" (ended)");
        }
        s
    }

    fn send(&self, data: Vec<u8>) {
        let _ = self.tx.send(TabCmd::Data(data));
    }

    /// Type text at the prompt without running it. False when that is not
    /// possible: several lines, and a shell without bracketed paste.
    fn insert(&mut self, text: &str) -> bool {
        let bracketed = self.parser.screen().bracketed_paste();
        let Some(text) = snippets::insertable(text, bracketed) else {
            return false;
        };
        self.capture.inserted();
        self.send(text.into_bytes());
        true
    }

    fn feed_input(&mut self, data: &[u8]) {
        if let Some(h) = &self.history {
            for line in self.capture.feed(data) {
                let _ = h.push(&line);
            }
        }
        self.send(data.to_vec());
    }
}

enum Overlay {
    Help,
    Picker {
        kind: PickKind,
        title: String,
        items: Vec<(String, String)>,
        query: String,
        state: ListState,
    },
    Input {
        kind: InputKind,
        title: String,
        text: String,
    },
    Busy(String),
    Text {
        title: String,
        body: String,
        scroll: u16,
        /// For a suggested command: what Enter inserts at the prompt.
        insert: Option<String>,
        danger: bool,
    },
    ConfirmQuit,
    /// The server of this tab wants to send files (sz).
    ConfirmReceive(u64),
    /// An agent wants to run a command that looks destructive.
    ConfirmAgent {
        request: Box<crate::agent_link::Request>,
        why: &'static str,
        scroll: u16,
    },
    /// Looking for text in the active tab.
    Search {
        query: String,
        /// Line (as in [`Selection`]) and column of the match shown.
        at: Option<(i64, u16)>,
        count: usize,
    },
}

#[derive(Clone, Copy, PartialEq)]
enum PickKind {
    NewTab,
    History,
    Snippet,
    Tunnel,
}

enum InputKind {
    Ai,
    /// A port forwarding rule for this connection.
    Forward(String),
    ZmodemSend(u64),
    SnippetVar {
        command: String,
        names: Vec<String>,
        values: Vec<(String, String)>,
    },
}

/// What the main loop must do outside the key handler (it may need to leave
/// the TUI, e.g. to ask for a password).
enum Action {
    None,
    Quit,
    Open(Box<Connection>, Option<String>),
    Reconnect(usize),
    Monitor,
    Files,
    /// Run an agent's command the user has just approved.
    Agent(Box<crate::agent_link::Request>),
}

pub struct Workspace {
    store: Store,
    tabs: Vec<Tab>,
    active: usize,
    sessions: HashMap<String, Arc<SshSession>>,
    overlay: Option<Overlay>,
    status: String,
    tx: mpsc::UnboundedSender<AppEvent>,
    rx: mpsc::UnboundedReceiver<AppEvent>,
    next_id: u64,
    size: (u16, u16),
    /// Where the terminal is drawn, for mapping mouse positions.
    body: Rect,
    /// The last text copied with the mouse; a right click pastes it.
    clip: String,
    /// Two tabs shown side by side, by id, and which one has the focus.
    split: Option<([u64; 2], usize)>,
    /// Tabs on screen: index and place.
    panes: Vec<(usize, Rect)>,
    /// Agents' commands waiting for the user's approval.
    approvals: VecDeque<crate::agent_link::Request>,
    /// Connections being tried again, by name.
    lost: HashMap<String, tokio::task::JoinHandle<()>>,
    /// Running tunnels by connection and rule; None: starting.
    tunnels: HashMap<(String, String), Option<Tunnel>>,
    /// Where to remember the open tabs, and what was written last.
    remember: Option<(PathBuf, Vec<String>)>,
}

impl Drop for Workspace {
    fn drop(&mut self) {
        for task in self.lost.values() {
            task.abort();
        }
    }
}

impl Workspace {
    pub fn new(store: Store) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            store,
            tabs: Vec::new(),
            active: 0,
            sessions: HashMap::new(),
            overlay: None,
            status: String::new(),
            tx,
            rx,
            next_id: 1,
            size: (80, 24),
            body: Rect::default(),
            clip: String::new(),
            split: None,
            panes: Vec::new(),
            approvals: VecDeque::new(),
            lost: HashMap::new(),
            tunnels: HashMap::new(),
            remember: None,
        }
    }

    /// Write down which tabs are open, when that changed.
    fn remember_tabs(&mut self) {
        let Some((path, last)) = &mut self.remember else {
            return;
        };
        let now: Vec<String> = self
            .tabs
            .iter()
            .filter(|t| t.agent.is_none())
            .map(|t| t.conn.name.clone())
            .collect();
        if now != *last {
            if let Ok(json) = serde_json::to_vec(&now) {
                let _ = std::fs::write(path, json);
            }
            *last = now;
        }
    }

    /// Keep the split view in step with the tabs: the active one is always
    /// in it, and it ends when one of its tabs is closed.
    fn update_split(&mut self) {
        let Some((mut ids, mut focus)) = self.split.take() else {
            return;
        };
        let Some(active) = self.tabs.get(self.active).map(|t| t.id) else {
            return;
        };
        if !ids.iter().all(|id| self.tab_index(*id).is_some()) {
            return;
        }
        match ids.iter().position(|id| *id == active) {
            Some(i) => focus = i,
            None => ids[focus] = active,
        }
        self.split = Some((ids, focus));
    }

    /// Show a second tab next to the active one, or go back to one.
    fn toggle_split(&mut self) {
        if self.split.take().is_some() {
            return;
        }
        if self.tabs.len() < 2 {
            self.status = "Split view needs two tabs: Alt+t opens one, Alt+d duplicates.".into();
            return;
        }
        let next = (self.active + 1) % self.tabs.len();
        self.split = Some(([self.tabs[self.active].id, self.tabs[next].id], 0));
    }

    /// Show the next question from an agent once no other dialog is open.
    fn ask_approval(&mut self) {
        if let Some(Overlay::ConfirmAgent { request, .. }) = &self.overlay
            && request.abandoned()
        {
            self.overlay = None;
            self.status = "The agent gave up waiting for your approval.".into();
        }
        self.approvals.retain(|r| !r.abandoned());
        if self.overlay.is_none()
            && let Some(request) = self.approvals.pop_front()
        {
            let why = access::dangerous(&request.command).unwrap_or("needs your approval");
            self.overlay = Some(Overlay::ConfirmAgent {
                request: Box::new(request),
                why,
                scroll: 0,
            });
        }
    }

    pub fn sender(&self) -> mpsc::UnboundedSender<AppEvent> {
        self.tx.clone()
    }

    /// Run until the user quits. `initial` connections open as tabs first.
    pub async fn run(
        &mut self,
        terminal: &mut DefaultTerminal,
        initial: Vec<Connection>,
    ) -> Result<()> {
        crate::tui::capture_mouse(true);
        let result = self.run_inner(terminal, initial).await;
        crate::tui::capture_mouse(false);
        for tab in &self.tabs {
            let _ = tab.tx.send(TabCmd::Close);
        }
        for tab in &mut self.tabs {
            if let Some(rec) = tab.recorder.take() {
                let _ = rec.finish();
            }
        }
        result
    }

    async fn run_inner(
        &mut self,
        terminal: &mut DefaultTerminal,
        initial: Vec<Connection>,
    ) -> Result<()> {
        for conn in initial {
            self.open_tab(terminal, conn, None).await;
        }
        if self.tabs.is_empty() {
            self.open_picker_new_tab();
        }
        let mut events = EventStream::new();
        let mut redraw = tokio::time::interval(Duration::from_millis(500));
        loop {
            self.remember_tabs();
            self.ask_approval();
            terminal.draw(|f| self.draw(f))?;
            let action = tokio::select! {
                ev = events.next() => match ev {
                    Some(Ok(ev)) => self.on_event(ev),
                    Some(Err(e)) => return Err(e.into()),
                    None => Action::Quit,
                },
                Some(ev) = self.rx.recv() => {
                    self.on_app_event(ev, terminal).await;
                    // Coalesce bursts of output into one redraw.
                    while let Ok(ev) = self.rx.try_recv() {
                        self.on_app_event(ev, terminal).await;
                    }
                    Action::None
                }
                _ = redraw.tick() => Action::None,
            };
            match action {
                Action::None => {}
                Action::Quit => return Ok(()),
                Action::Open(conn, agent) => {
                    drop(events);
                    self.open_tab(terminal, *conn, agent).await;
                    events = EventStream::new();
                }
                Action::Reconnect(index) => {
                    drop(events);
                    let (conn, agent, old_id) = {
                        let old = &self.tabs[index];
                        (old.conn.clone(), old.agent.clone(), old.id)
                    };
                    // Put the new tab where the old one was. If connecting
                    // fails, the old one stays, to try again.
                    if self.open_tab(terminal, conn, agent).await.is_some()
                        && let Some(new) = self.tabs.pop()
                    {
                        if let Some((ids, _)) = &mut self.split {
                            for id in ids.iter_mut().filter(|id| **id == old_id) {
                                *id = new.id;
                            }
                        }
                        self.tabs[index] = new;
                    }
                    self.active = index;
                    events = EventStream::new();
                }
                Action::Monitor => {
                    drop(events);
                    self.monitor(terminal).await;
                    events = EventStream::new();
                }
                Action::Agent(request) => {
                    drop(events);
                    self.on_agent_request(*request, true, terminal).await;
                    events = EventStream::new();
                }
                Action::Files => {
                    drop(events);
                    self.files(terminal).await;
                    events = EventStream::new();
                }
            }
        }
    }

    /// The shared connection for `conn`, connecting (outside the TUI, so
    /// password and host-key prompts work) when there is none.
    async fn session(
        &mut self,
        terminal: &mut DefaultTerminal,
        conn: &Connection,
    ) -> Result<Arc<SshSession>> {
        // The profile may have been edited elsewhere in the meantime.
        let _ = self.store.reload();
        let conn = &self.store.get(&conn.name).unwrap_or(conn).clone();
        if let Some(s) = self.sessions.get(&conn.name)
            && s.serves(conn, &self.store)
        {
            return Ok(s.clone());
        }
        crate::tui::restore();
        eprintln!("Connecting to {} ({})…", conn.name, conn.destination());
        let result = crate::connect(&self.store, conn).await;
        if let Err(e) = &result {
            eprintln!("{}: {e:#}", conn.name);
            crate::tui::pause();
        }
        *terminal = crate::tui::reinit();
        let session = Arc::new(result?);
        self.sessions.insert(conn.name.clone(), session.clone());
        Ok(session)
    }

    async fn open_tab(
        &mut self,
        terminal: &mut DefaultTerminal,
        conn: Connection,
        agent: Option<String>,
    ) -> Option<u64> {
        match self.try_open_tab(terminal, conn.clone(), agent).await {
            Ok(id) => Some(id),
            Err(e) => {
                self.status = format!("{}: {e:#}", conn.name);
                None
            }
        }
    }

    async fn try_open_tab(
        &mut self,
        terminal: &mut DefaultTerminal,
        conn: Connection,
        agent: Option<String>,
    ) -> Result<u64> {
        let session = self.session(terminal, &conn).await?;
        let (cols, rows) = self.size;
        let channel = match session
            .open_shell("xterm-256color", cols as u32, rows as u32)
            .await
        {
            Ok(c) => c,
            Err(_) => {
                // The shared connection may have died: reconnect once.
                self.sessions.remove(&conn.name);
                self.session(terminal, &conn)
                    .await?
                    .open_shell("xterm-256color", cols as u32, rows as u32)
                    .await?
            }
        };
        let id = self.next_id;
        self.next_id += 1;
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        tokio::spawn(pump(id, channel, cmd_rx, self.tx.clone()));
        let parser =
            vt100::Parser::new_with_callbacks(nz(rows), nz(cols), SCROLLBACK, Callbacks::default());
        self.tabs.push(Tab {
            id,
            history: History::for_connection(&conn.name).ok(),
            conn,
            agent,
            parser,
            tx: cmd_tx,
            recorder: None,
            capture: LineCapture::default(),
            ended: None,
            scroll: 0,
            agent_shell: Default::default(),
            zmodem: None,
            zmodem_wait: None,
            sel: None,
            size: (cols, rows),
            waiting: false,
        });
        self.active = self.tabs.len() - 1;
        self.status.clear();
        Ok(id)
    }

    fn tab_index(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    /// A shell ended without saying how. If its connection is gone, try to
    /// get it back, without asking anything: the user may not be there.
    fn reconnect_later(&mut self, conn: &Connection) {
        let name = conn.name.clone();
        let Some(session) = self.sessions.get(&name).cloned() else {
            return;
        };
        if self.lost.get(&name).is_some_and(|t| !t.is_finished()) {
            return;
        }
        let tx = self.tx.clone();
        let conn = conn.clone();
        let task = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let say = |state| tx.send(AppEvent::Link(conn.name.clone(), state)).is_ok();
            if !session.is_closed() || !say(Link::Lost) {
                return;
            }
            let connect = forward::connector(conn.clone(), crate::options(), None);
            let started = std::time::Instant::now();
            let mut wait = 1;
            loop {
                match connect().await {
                    Ok(s) => {
                        say(Link::Back(s));
                        return;
                    }
                    Err(e) if refused(&e) || started.elapsed() > RECONNECT_FOR => {
                        say(Link::GivenUp(format!("{e:#}")));
                        return;
                    }
                    Err(_) => {}
                }
                tokio::time::sleep(Duration::from_secs(wait)).await;
                wait = (wait * 2).min(30);
            }
        });
        self.lost.insert(name, task);
    }

    async fn on_link(&mut self, name: String, state: Link) {
        let mine = |t: &Tab| t.conn.name == name && t.ended == Some(None);
        match state {
            Link::Lost => {
                self.tabs
                    .iter_mut()
                    .filter(|t| mine(t))
                    .for_each(|t| t.waiting = true);
                self.status = format!("Lost the connection to {name}; trying again…");
            }
            Link::GivenUp(e) => {
                self.tabs
                    .iter_mut()
                    .filter(|t| mine(t))
                    .for_each(|t| t.waiting = false);
                self.status = format!("{name}: {e}");
            }
            Link::Back(session) => {
                let _ = self.store.reload();
                self.sessions.insert(name.clone(), session.clone());
                for tab in self.tabs.iter_mut().filter(|t| mine(t)) {
                    tab.waiting = false;
                    let (cols, rows) = tab.size;
                    let open = session.open_shell("xterm-256color", cols as u32, rows as u32);
                    match tokio::time::timeout(Duration::from_secs(15), open).await {
                        Ok(Ok(channel)) => {
                            let (tx, rx) = mpsc::unbounded_channel();
                            tokio::spawn(pump(tab.id, channel, rx, self.tx.clone()));
                            if let Some(c) = self.store.get(&name) {
                                tab.conn = c.clone();
                            }
                            tab.tx = tx;
                            tab.ended = None;
                            tab.capture = LineCapture::default();
                            tab.agent_shell = Default::default();
                            tab.zmodem = None;
                            tab.zmodem_wait = None;
                            tab.parser.process(RESET_MODES);
                            self.status = format!("Connected to {name} again, in a new shell.");
                        }
                        Ok(Err(e)) => self.status = format!("{name}: {e:#}"),
                        Err(_) => self.status = format!("{name}: no shell within 15 seconds"),
                    }
                }
            }
        }
    }

    /// The rules of the active tab's connection, to switch on and off.
    fn open_tunnels(&mut self) {
        let _ = self.store.reload();
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let name = &tab.conn.name;
        let mut items = Vec::new();
        for rule in self.store.get(name).map_or(&[][..], |c| &c.forwards) {
            let id = rule.to_string();
            let state = match self.tunnels.get(&(name.clone(), id.clone())) {
                None => "off".into(),
                Some(None) => "starting…".into(),
                Some(Some(t)) => crate::tunnel::describe(&t.status()),
            };
            let mark = if state == "off" { "○" } else { "●" };
            let public = if rule.is_public() {
                "  (open to other computers)"
            } else {
                ""
            };
            items.push((format!("{mark} {id}{public}\n{state}"), id));
        }
        items.push(("+ Add a rule…".into(), String::new()));
        self.picker(
            PickKind::Tunnel,
            "Tunnels — Enter switches on or off",
            items,
        );
    }

    fn toggle_tunnel(&mut self, name: String, rule: Forward) {
        let key = (name.clone(), rule.to_string());
        if self.tunnels.remove(&key).is_some() {
            self.status = format!("Tunnel {rule} is off.");
            return;
        }
        let Some(conn) = self.store.get(&name).cloned() else {
            return;
        };
        let first = self
            .sessions
            .get(&name)
            .filter(|s| s.serves(&conn, &self.store))
            .cloned();
        let connector = forward::connector(conn, crate::options(), first);
        self.status = format!("Starting {rule}…");
        self.tunnels.insert(key.clone(), None);
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let started = Tunnel::start(rule, connector).await;
            let _ = tx.send(AppEvent::Tunnel(key, started.map_err(|e| format!("{e:#}"))));
        });
    }

    async fn on_app_event(&mut self, ev: AppEvent, terminal: &mut DefaultTerminal) {
        match ev {
            AppEvent::Output(id, data) => {
                let Some(i) = self.tab_index(id) else { return };
                let tab = &mut self.tabs[i];
                let data = match &tab.zmodem {
                    Some(t) if !t.finished() => {
                        t.feed(&data);
                        return;
                    }
                    // The transfer is over: this is the shell again.
                    Some(_) => crate::zmodem::after_transfer(&data).to_vec(),
                    None => data,
                };
                if let Some((_, held)) = tab.zmodem_wait.as_mut() {
                    held.extend_from_slice(&data);
                    return;
                }
                let (data, zmodem) = match crate::zmodem::detect(&data) {
                    Some((dir, at)) => (data[..at].to_vec(), Some((dir, data[at..].to_vec()))),
                    None => (data, None),
                };
                tab.parser.process(&data);
                if let Some(h) = &tab.history {
                    for line in tab.capture.output(&data) {
                        let _ = h.push(&line);
                    }
                }
                if let Some(rec) = tab.recorder.as_mut()
                    && let Err(e) = rec.output(&data)
                {
                    self.status = format!("recording stopped: {e:#}");
                    tab.recorder = None;
                }
                let typed = tab.agent_shell.output(&data);
                if !typed.is_empty() {
                    tab.send(typed);
                }
                match zmodem {
                    Some((direction, rest)) if self.overlay.is_some() => {
                        // Another question is open: this one cannot be asked.
                        tab.zmodem_wait = Some((direction, rest));
                        self.cancel_zmodem_wait(id);
                        self.status = "rz/sz was turned down while another dialog was open; \
                                       run it again."
                            .into();
                    }
                    Some((crate::zmodem::Direction::Receive, rest)) => {
                        tab.zmodem_wait = Some((crate::zmodem::Direction::Receive, rest));
                        self.overlay = Some(Overlay::ConfirmReceive(id));
                    }
                    Some((crate::zmodem::Direction::Send, rest)) => {
                        tab.zmodem_wait = Some((crate::zmodem::Direction::Send, rest));
                        self.overlay = Some(Overlay::Input {
                            kind: InputKind::ZmodemSend(id),
                            title: "rz on the server: local file to send (Esc cancels)".into(),
                            text: String::new(),
                        });
                    }
                    None => {}
                }
            }
            AppEvent::Zmodem(id, ev) => {
                let Some(i) = self.tab_index(id) else { return };
                match ev {
                    crate::zmodem::Event::Progress(line) => {
                        if self.tabs[i].zmodem.is_some() {
                            self.status = format!("rz/sz: {line}");
                        }
                    }
                    crate::zmodem::Event::Done(result) => {
                        let dir = self.tabs[i].zmodem.take().map(|t| (t.direction, t.dir));
                        self.status = match (result, dir) {
                            (Ok(()), Some((crate::zmodem::Direction::Receive, d))) => {
                                format!("Download finished, saved in {}", d.display())
                            }
                            (Ok(()), _) => "Upload finished.".into(),
                            (Err(e), _) => format!("Transfer failed: {e}"),
                        };
                    }
                }
            }
            AppEvent::Link(name, state) => self.on_link(name, state).await,
            AppEvent::Tunnel(key, result) => {
                // Switched off again before it was up: dropped here.
                if !matches!(self.tunnels.get(&key), Some(None)) {
                    return;
                }
                match result {
                    Ok(t) => {
                        self.status =
                            format!("Tunnel {}: {}", key.1, crate::tunnel::describe(&t.status()));
                        self.tunnels.insert(key, Some(t));
                    }
                    Err(e) => {
                        self.status = format!("Tunnel {}: {e}", key.1);
                        self.tunnels.remove(&key);
                    }
                }
            }
            AppEvent::Closed(id, code) => {
                let Some(i) = self.tab_index(id) else { return };
                let tab = &mut self.tabs[i];
                tab.ended = Some(code);
                if let Some(rec) = tab.recorder.take() {
                    match rec.finish() {
                        Ok(p) => self.status = format!("Recording saved to {}", p.display()),
                        Err(e) => self.status = format!("recording: {e:#}"),
                    }
                }
                tab.agent_shell.closed();
                if code.is_none() {
                    let conn = tab.conn.clone();
                    self.reconnect_later(&conn);
                }
            }
            AppEvent::Ai(id, kind, result) => {
                if !matches!(self.overlay, Some(Overlay::Busy(_))) {
                    return; // cancelled with Esc
                }
                if self.tab_index(id).is_none() {
                    self.overlay = None;
                    return;
                }
                self.overlay = Some(match (kind, result) {
                    (_, Err(e)) => Overlay::Text {
                        title: "AI".into(),
                        body: e,
                        scroll: 0,
                        insert: None,
                        danger: false,
                    },
                    (AiKind::Explain, Ok(text)) => Overlay::Text {
                        title: "Explanation".into(),
                        body: text,
                        scroll: 0,
                        insert: None,
                        danger: false,
                    },
                    (AiKind::Suggest, Ok(cmd)) => {
                        let danger = ai::is_dangerous(&cmd);
                        Overlay::Text {
                            title: "Suggested command — Enter inserts it (not run), Esc cancels"
                                .into(),
                            body: cmd.clone(),
                            scroll: 0,
                            insert: Some(ai::insert_text(&cmd)),
                            danger,
                        }
                    }
                });
            }
            AppEvent::Agent(req) => self.on_agent_request(req, false, terminal).await,
        }
    }

    async fn on_agent_request(
        &mut self,
        req: crate::agent_link::Request,
        approved: bool,
        terminal: &mut DefaultTerminal,
    ) {
        // `agent allow` and `agent revoke` apply while the workspace is open.
        let _ = self.store.reload();
        let Some(conn) = self.store.get(&req.connection).cloned() else {
            let msg = format!("no saved connection named '{}'", req.connection);
            req.fail(msg);
            return;
        };
        if !conn.agent_allowed {
            let msg = format!("agent access to '{}' is not allowed", req.connection);
            req.fail(msg);
            return;
        }
        if conn.agent_access == AgentAccess::ReadOnly {
            let msg = format!("agents may only read on '{}'", req.connection);
            req.fail(msg);
            return;
        }
        if !approved && access::needs_approval(&conn, &req.command).is_some() {
            crate::tui::bell();
            self.approvals.push_back(req);
            return;
        }
        // Reuse the agent's tab for this connection, or open one. Not a tab
        // whose last command is still running: it would read this one as input.
        let existing = self.tabs.iter().position(|t| {
            t.conn.name == req.connection
                // Not a tab still on the server the profile used to name.
                && t.conn.destination() == conn.destination()
                && t.agent.as_deref() == Some(req.agent.as_str())
                && t.ended.is_none()
                && !t.agent_shell.busy()
        });
        let index = match existing {
            Some(i) => i,
            None => {
                let current = self.active;
                match self.open_tab(terminal, conn, Some(req.agent.clone())).await {
                    Some(id) => {
                        // Keep the user's tab in front.
                        self.active = current.min(self.tabs.len() - 1);
                        self.tab_index(id).expect("just opened")
                    }
                    None => {
                        req.fail(format!("could not open a tab: {}", self.status));
                        return;
                    }
                }
            }
        };
        let tab = &mut self.tabs[index];
        self.status = format!(
            "Agent {} runs in tab {}: {}",
            req.agent,
            index + 1,
            req.command
        );
        let typed = tab.agent_shell.run(req);
        tab.send(typed);
    }

    fn on_event(&mut self, ev: Event) -> Action {
        match ev {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                if self.overlay.is_some() {
                    return self.on_overlay_key(key);
                }
                self.on_key(key)
            }
            Event::Paste(text) => {
                if let Some(Overlay::Input { text: t, .. }) = &mut self.overlay {
                    t.push_str(text.lines().next().unwrap_or(""));
                } else if self.overlay.is_none()
                    && let Some(tab) = self.tabs.get_mut(self.active)
                    && tab.ended.is_none()
                {
                    let text = text.replace("\r\n", "\r").replace('\n', "\r");
                    let data = if tab.parser.screen().bracketed_paste() {
                        format!("\x1b[200~{text}\x1b[201~")
                    } else {
                        text
                    };
                    tab.scroll = 0;
                    tab.feed_input(data.as_bytes());
                }
                Action::None
            }
            Event::Mouse(m) => {
                if self.overlay.is_none() {
                    self.on_mouse(m);
                }
                Action::None
            }
            _ => Action::None,
        }
    }

    /// Mouse: the wheel scrolls back, dragging selects and copies, a right
    /// click pastes. Programs that ask for the mouse (vim, htop, tmux…) get
    /// it instead, unless Shift is held.
    fn on_mouse(&mut self, m: MouseEvent) {
        if matches!(m.kind, MouseEventKind::Down(_))
            && let Some((index, area)) = self
                .panes
                .iter()
                .find(|(_, a)| a.contains((m.column, m.row).into()))
            && *index != self.active
        {
            (self.active, self.body) = (*index, *area);
        }
        let body = self.body;
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let inside = body.width > 0
            && m.column >= body.x
            && m.column < body.right()
            && m.row >= body.y
            && m.row < body.bottom();
        let row = m.row.clamp(body.y, body.bottom().max(body.y + 1) - 1) - body.y;
        let col = m.column.clamp(body.x, body.right().max(body.x + 1) - 1) - body.x;
        let shift = m.modifiers.contains(KeyModifiers::SHIFT);
        let live = tab.ended.is_none() && tab.zmodem.is_none();
        let screen = tab.parser.screen();
        if live && !shift && tab.scroll == 0 && inside {
            let mode = screen.mouse_protocol_mode();
            if let Some(bytes) = encode_mouse(&m, row, col, mode, screen.mouse_protocol_encoding())
            {
                tab.sel = None;
                tab.send(bytes);
                return;
            }
            if mode != vt100::MouseProtocolMode::None {
                return;
            }
        }
        let wheel = |tab: &mut Tab, up: bool| {
            if tab.parser.screen().alternate_screen() {
                // Full-screen programs without mouse support (less, man):
                // the wheel moves like the arrow keys, as in most terminals.
                if live {
                    let app = tab.parser.screen().application_cursor();
                    let key = if app { "\x1bO" } else { "\x1b[" };
                    let arrow = format!("{key}{}", if up { 'A' } else { 'B' }).repeat(3);
                    tab.send(arrow.into_bytes());
                }
                return;
            }
            let n = if up {
                tab.scroll + 3
            } else {
                tab.scroll.saturating_sub(3)
            };
            tab.parser.screen_mut().set_scrollback(n);
            tab.scroll = tab.parser.screen().scrollback();
        };
        match m.kind {
            MouseEventKind::ScrollUp if inside => wheel(tab, true),
            MouseEventKind::ScrollDown if inside => wheel(tab, false),
            MouseEventKind::Down(MouseButton::Left) if inside => {
                let at = (row as i64 - tab.scroll as i64, col);
                tab.sel = Some(Selection {
                    anchor: at,
                    head: at,
                    dragging: true,
                });
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let Some(sel) = tab.sel.filter(|s| s.dragging) else {
                    return;
                };
                // Dragging past the top or bottom edge scrolls the view.
                if m.row < body.y && !tab.parser.screen().alternate_screen() {
                    tab.parser.screen_mut().set_scrollback(tab.scroll + 1);
                    tab.scroll = tab.parser.screen().scrollback();
                } else if m.row >= body.bottom() && tab.scroll > 0 {
                    tab.parser.screen_mut().set_scrollback(tab.scroll - 1);
                    tab.scroll = tab.parser.screen().scrollback();
                }
                tab.sel = Some(Selection {
                    head: (row as i64 - tab.scroll as i64, col),
                    ..sel
                });
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let Some(mut sel) = tab.sel.filter(|s| s.dragging) else {
                    return;
                };
                if sel.anchor == sel.head {
                    tab.sel = None;
                    return;
                }
                sel.dragging = false;
                tab.sel = Some(sel);
                let text = selected_text(tab, &sel);
                if text.is_empty() {
                    return;
                }
                copy_to_clipboard(&text);
                self.status = format!(
                    "Copied {} characters. Right click pastes them.",
                    text.chars().count()
                );
                self.clip = text;
            }
            MouseEventKind::Down(MouseButton::Right | MouseButton::Middle) if inside && live => {
                if self.clip.is_empty() {
                    self.status = "Nothing copied yet: drag over text to copy it.".into();
                    return;
                }
                let text = self.clip.replace("\r\n", "\r").replace('\n', "\r");
                let data = if tab.parser.screen().bracketed_paste() {
                    format!("\x1b[200~{text}\x1b[201~")
                } else {
                    text
                };
                tab.sel = None;
                if tab.scroll != 0 {
                    tab.scroll = 0;
                    tab.parser.screen_mut().set_scrollback(0);
                }
                tab.feed_input(data.as_bytes());
            }
            _ => {}
        }
    }

    fn on_key(&mut self, key: KeyEvent) -> Action {
        let alt = key.modifiers.contains(KeyModifiers::ALT)
            && !key.modifiers.contains(KeyModifiers::CONTROL);
        if alt && let KeyCode::Char(c) = key.code {
            match c {
                '1'..='9' => {
                    let i = c as usize - '1' as usize;
                    if i < self.tabs.len() {
                        self.active = i;
                    }
                    return Action::None;
                }
                'n' | 'p' if !self.tabs.is_empty() => {
                    let n = self.tabs.len();
                    self.active = if c == 'n' {
                        (self.active + 1) % n
                    } else {
                        (self.active + n - 1) % n
                    };
                    return Action::None;
                }
                't' => {
                    self.open_picker_new_tab();
                    return Action::None;
                }
                'd' => {
                    return match self.tabs.get(self.active) {
                        Some(t) => Action::Open(Box::new(t.conn.clone()), None),
                        None => Action::None,
                    };
                }
                'w' => {
                    self.close_active();
                    return Action::None;
                }
                'q' => {
                    if self.tabs.iter().any(|t| t.ended.is_none()) {
                        self.overlay = Some(Overlay::ConfirmQuit);
                        return Action::None;
                    }
                    return Action::Quit;
                }
                'h' => {
                    self.overlay = Some(Overlay::Help);
                    return Action::None;
                }
                'v' => {
                    self.toggle_split();
                    return Action::None;
                }
                'o' => {
                    if let Some((ids, focus)) = self.split
                        && let Some(i) = self.tab_index(ids[1 - focus])
                    {
                        self.active = i;
                    }
                    return Action::None;
                }
                'u' => {
                    self.open_tunnels();
                    return Action::None;
                }
                '/' if !self.tabs.is_empty() => {
                    self.overlay = Some(Overlay::Search {
                        query: String::new(),
                        at: None,
                        count: 0,
                    });
                    return Action::None;
                }
                _ => {}
            }
            // The rest need a live tab.
            let Some(tab) = self.tabs.get_mut(self.active) else {
                return Action::None;
            };
            if tab.ended.is_some() {
                return Action::None;
            }
            match c {
                'j' => {
                    let mut items: Vec<(String, String)> = tab
                        .history
                        .as_ref()
                        .map(|h| h.search(""))
                        .unwrap_or_default()
                        .into_iter()
                        .map(|c| (c.clone(), c))
                        .collect();
                    items.truncate(500);
                    self.picker(PickKind::History, "History — Enter inserts", items);
                    return Action::None;
                }
                's' => {
                    let items = Snippets::load_default()
                        .map(|s| {
                            s.items
                                .into_iter()
                                .map(|s| {
                                    let label = match &s.description {
                                        Some(d) => format!("{}  —  {d}", s.name),
                                        None => s.name.clone(),
                                    };
                                    (format!("{label}\n{}", s.command), s.command)
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    self.picker(PickKind::Snippet, "Snippets — Enter inserts", items);
                    return Action::None;
                }
                'k' => {
                    self.overlay = Some(Overlay::Input {
                        kind: InputKind::Ai,
                        title: "Describe the command you need".into(),
                        text: String::new(),
                    });
                    return Action::None;
                }
                'l' => {
                    self.explain_screen();
                    return Action::None;
                }
                'r' => {
                    self.toggle_recording();
                    return Action::None;
                }
                'f' => return Action::Files,
                'm' => return Action::Monitor,
                _ => {}
            }
        }

        let Some(tab) = self.tabs.get_mut(self.active) else {
            if key.code == KeyCode::Enter {
                self.open_picker_new_tab();
            }
            return Action::None;
        };
        if tab.zmodem.is_some() {
            if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
                if let Some(t) = tab.zmodem.as_mut() {
                    t.cancel();
                }
                tab.send(crate::zmodem::CANCEL.to_vec());
            }
            return Action::None;
        }
        if tab.ended.is_some() {
            return if key.code == KeyCode::Enter {
                Action::Reconnect(self.active)
            } else {
                Action::None
            };
        }
        // Scrollback.
        if key.modifiers.contains(KeyModifiers::SHIFT)
            && matches!(key.code, KeyCode::PageUp | KeyCode::PageDown)
        {
            let page = tab.size.1.max(2) as usize / 2;
            tab.scroll = if key.code == KeyCode::PageUp {
                tab.scroll + page
            } else {
                tab.scroll.saturating_sub(page)
            };
            tab.parser.screen_mut().set_scrollback(tab.scroll);
            tab.scroll = tab.parser.screen().scrollback();
            return Action::None;
        }
        let app_cursor = tab.parser.screen().application_cursor();
        if let Some(bytes) = encode_key(&key, app_cursor) {
            tab.sel = None;
            if tab.scroll != 0 {
                tab.scroll = 0;
                tab.parser.screen_mut().set_scrollback(0);
            }
            tab.feed_input(&bytes);
        }
        Action::None
    }

    fn picker(&mut self, kind: PickKind, title: &str, items: Vec<(String, String)>) {
        let mut state = ListState::default();
        state.select(Some(0));
        self.overlay = Some(Overlay::Picker {
            kind,
            title: title.into(),
            items,
            query: String::new(),
            state,
        });
    }

    fn open_picker_new_tab(&mut self) {
        let items = self
            .store
            .search("")
            .into_iter()
            .map(|c| (format!("{}  ({})", c.name, c.destination()), c.name.clone()))
            .collect();
        self.picker(PickKind::NewTab, "New tab — pick a connection", items);
    }

    fn close_active(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let mut tab = self.tabs.remove(self.active);
        let _ = tab.tx.send(TabCmd::Close);
        if let Some(rec) = tab.recorder.take() {
            let _ = rec.finish();
        }
        tab.agent_shell.closed();
        // Drop connections no tab uses any more.
        let name = tab.conn.name.clone();
        if !self.tabs.iter().any(|t| t.conn.name == name) {
            self.sessions.remove(&name);
            if let Some(task) = self.lost.remove(&name) {
                task.abort();
            }
        }
        if self.active >= self.tabs.len() && self.active > 0 {
            self.active -= 1;
        }
    }

    fn toggle_recording(&mut self) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let size = tab.size;
        if let Some(rec) = tab.recorder.take() {
            self.status = match rec.finish() {
                Ok(p) => format!("Recording saved to {}", p.display()),
                Err(e) => format!("recording: {e:#}"),
            };
            return;
        }
        match crate::start_recording(&tab.conn.name, size.0, size.1) {
            Ok((rec, encrypted)) => {
                self.status = format!(
                    "Recording to {}{}",
                    rec.path.display(),
                    if encrypted {
                        " (encrypted)"
                    } else {
                        " (not encrypted: `rec vault init` to encrypt)"
                    }
                );
                tab.recorder = Some(rec);
            }
            Err(e) => self.status = format!("recording: {e:#}"),
        }
    }

    fn explain_screen(&mut self) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let text = tab.parser.screen().contents();
        let text = text.trim_end();
        if text.is_empty() {
            self.status = "Nothing on screen to explain.".into();
            return;
        }
        let prompt = format!(
            "Explain what is on this terminal screen (from {}), focusing on the last command and any error, and how to fix it:\n\n{text}",
            tab.conn.destination()
        );
        self.spawn_ai(AiKind::Explain, prompt);
    }

    fn spawn_ai(&mut self, kind: AiKind, input: String) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let id = tab.id;
        let session = self.sessions.get(&tab.conn.name).cloned();
        let tx = self.tx.clone();
        self.overlay = Some(Overlay::Busy(match kind {
            AiKind::Suggest => "Asking the AI for a command…".into(),
            AiKind::Explain => "Asking the AI to explain…".into(),
        }));
        tokio::spawn(async move {
            // Choosing the provider may run its status command: keep it off this thread.
            let assistant = match tokio::task::spawn_blocking(ai::Assistant::configured).await {
                Ok(Ok(a)) => a,
                Ok(Err(e)) => {
                    let _ = tx.send(AppEvent::Ai(id, kind, Err(format!("{e:#}"))));
                    return;
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Ai(id, kind, Err(e.to_string())));
                    return;
                }
            };
            let mut ctx = ai::AiContext::default();
            if let Some(s) = session
                && let Ok(out) = s
                    .exec_timeout(
                        &keys::posix(
                            "uname -srm; (. /etc/os-release 2>/dev/null && echo \"$PRETTY_NAME\")",
                        ),
                        Duration::from_secs(5),
                    )
                    .await
            {
                let info = String::from_utf8_lossy(&out.stdout).replace('\n', " ");
                ctx.system = Some(info.trim().to_string()).filter(|s| !s.is_empty());
            }
            let result = match kind {
                AiKind::Suggest => assistant.suggest_command(&input, &ctx).await,
                AiKind::Explain => assistant.explain(&input, &ctx).await,
            };
            let _ = tx.send(AppEvent::Ai(id, kind, result.map_err(|e| format!("{e:#}"))));
        });
    }

    fn on_overlay_key(&mut self, key: KeyEvent) -> Action {
        if matches!(self.overlay, Some(Overlay::ConfirmAgent { .. })) {
            return self.on_approval_key(key);
        }
        if matches!(self.overlay, Some(Overlay::Search { .. })) {
            self.on_search_key(key);
            return Action::None;
        }
        let Some(overlay) = self.overlay.as_mut() else {
            return Action::None;
        };
        if key.code == KeyCode::Esc {
            if let Some(
                Overlay::Input {
                    kind: InputKind::ZmodemSend(id),
                    ..
                }
                | Overlay::ConfirmReceive(id),
            ) = self.overlay.take()
            {
                self.cancel_zmodem_wait(id);
            }
            self.overlay = None;
            return Action::None;
        }
        match overlay {
            Overlay::ConfirmAgent { .. } | Overlay::Search { .. } => {}
            Overlay::Help | Overlay::Busy(_) => {
                if matches!(key.code, KeyCode::Enter | KeyCode::Char('q')) {
                    self.overlay = None;
                }
            }
            Overlay::ConfirmQuit => {
                if matches!(key.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
                    return Action::Quit;
                }
                self.overlay = None;
            }
            Overlay::ConfirmReceive(id) => {
                let id = *id;
                self.overlay = None;
                if !matches!(key.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
                    self.cancel_zmodem_wait(id);
                } else if let Some(i) = self.tab_index(id)
                    && let Some((direction, held)) = self.tabs[i].zmodem_wait.take()
                {
                    self.start_transfer(i, direction, Vec::new(), held);
                }
            }
            Overlay::Text { scroll, insert, .. } => match key.code {
                KeyCode::Down | KeyCode::Char('j') => *scroll = scroll.saturating_add(1),
                KeyCode::Up | KeyCode::Char('k') => *scroll = scroll.saturating_sub(1),
                KeyCode::PageDown => *scroll = scroll.saturating_add(10),
                KeyCode::PageUp => *scroll = scroll.saturating_sub(10),
                KeyCode::Enter => {
                    let text = insert.take();
                    self.overlay = None;
                    if let Some(text) = text {
                        self.insert(&text);
                    }
                }
                _ => {}
            },
            Overlay::Input { text, .. } => match key.code {
                KeyCode::Enter => {
                    let Some(Overlay::Input { kind, text, .. }) = self.overlay.take() else {
                        unreachable!()
                    };
                    self.submit_input(kind, text);
                }
                KeyCode::Backspace => {
                    text.pop();
                }
                KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => text.clear(),
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => text.push(c),
                _ => {}
            },
            Overlay::Picker {
                items,
                query,
                state,
                ..
            } => {
                let visible = filter_items(items, query).len();
                match key.code {
                    KeyCode::Down => state.select(Some(
                        (state.selected().unwrap_or(0) + 1).min(visible.saturating_sub(1)),
                    )),
                    KeyCode::Up => {
                        state.select(Some(state.selected().unwrap_or(0).saturating_sub(1)))
                    }
                    KeyCode::Backspace => {
                        query.pop();
                        state.select(Some(0));
                    }
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        query.push(c);
                        state.select(Some(0));
                    }
                    KeyCode::Enter => {
                        let Some(Overlay::Picker {
                            kind,
                            items,
                            query,
                            state,
                            ..
                        }) = self.overlay.take()
                        else {
                            unreachable!()
                        };
                        let chosen = filter_items(&items, &query)
                            .get(state.selected().unwrap_or(0))
                            .map(|(_, v)| v.clone());
                        if let Some(value) = chosen {
                            return self.picked(kind, value);
                        }
                    }
                    _ => {}
                }
            }
        }
        Action::None
    }

    /// Not a plain letter: the question can appear while the user types.
    fn on_approval_key(&mut self, key: KeyEvent) -> Action {
        let Some(Overlay::ConfirmAgent { scroll, .. }) = &mut self.overlay else {
            return Action::None;
        };
        match key.code {
            KeyCode::Down => *scroll = scroll.saturating_add(1),
            KeyCode::Up => *scroll = scroll.saturating_sub(1),
            KeyCode::Char('y') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(Overlay::ConfirmAgent { request, .. }) = self.overlay.take() {
                    return Action::Agent(request);
                }
            }
            KeyCode::Esc => {
                if let Some(Overlay::ConfirmAgent { request, .. }) = self.overlay.take() {
                    request.fail("the user refused this command".into());
                }
            }
            _ => {}
        }
        Action::None
    }

    fn on_search_key(&mut self, key: KeyEvent) {
        let (Some(Overlay::Search { query, at, count }), Some(tab)) =
            (&mut self.overlay, self.tabs.get_mut(self.active))
        else {
            self.overlay = None;
            return;
        };
        let mut older = true;
        match key.code {
            KeyCode::Esc => {
                self.overlay = None;
                return;
            }
            KeyCode::Enter | KeyCode::Up => {}
            KeyCode::Down => older = false,
            KeyCode::Backspace => {
                query.pop();
                *at = None;
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                query.clear();
                *at = None;
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                query.push(c);
                *at = None;
            }
            _ => return,
        }
        let hits = find_all(tab, &needle(query));
        *count = hits.len();
        let next = match *at {
            None => hits.last(),
            Some(now) if older => hits.iter().rev().find(|h| **h < now).or(hits.last()),
            Some(now) => hits.iter().find(|h| **h > now).or(hits.first()),
        };
        *at = next.copied();
        if let Some((line, _)) = *at {
            show_line(tab, line);
        }
    }

    /// Put text at the active tab's prompt.
    fn insert(&mut self, text: &str) {
        if let Some(tab) = self.tabs.get_mut(self.active)
            && !tab.insert(text)
        {
            self.status = "Not inserted: it has several lines, and this shell would run them \
                           right away (no bracketed paste)."
                .into();
        }
    }

    fn picked(&mut self, kind: PickKind, value: String) -> Action {
        match kind {
            PickKind::NewTab => match self.store.get(&value) {
                Some(c) => return Action::Open(Box::new(c.clone()), None),
                None => self.status = format!("no connection named {value}"),
            },
            PickKind::History => {
                self.insert(&value);
            }
            PickKind::Tunnel => {
                let Some(name) = self.tabs.get(self.active).map(|t| t.conn.name.clone()) else {
                    return Action::None;
                };
                if value.is_empty() {
                    self.overlay = Some(Overlay::Input {
                        kind: InputKind::Forward(name),
                        title: "L port:host:port, R port:host:port, or D port (SOCKS)".into(),
                        text: "L ".into(),
                    });
                } else if let Ok(rule) = value.parse() {
                    self.toggle_tunnel(name, rule);
                }
            }
            PickKind::Snippet => {
                let names = snippets::placeholders(&value);
                if names.is_empty() {
                    self.insert(&value);
                } else {
                    self.overlay = Some(Overlay::Input {
                        title: format!("Value for {{{{{}}}}}", names[0]),
                        kind: InputKind::SnippetVar {
                            command: value,
                            names,
                            values: Vec::new(),
                        },
                        text: String::new(),
                    });
                }
            }
        }
        Action::None
    }

    fn submit_input(&mut self, kind: InputKind, text: String) {
        match kind {
            InputKind::Ai => {
                if !text.trim().is_empty() {
                    self.spawn_ai(AiKind::Suggest, text);
                }
            }
            InputKind::Forward(name) => {
                let rule: Forward = match text.parse() {
                    Ok(r) => r,
                    Err(e) => {
                        self.status = format!("{e:#}");
                        return;
                    }
                };
                let _ = self.store.reload();
                let Some(conn) = self.store.get_mut(&name) else {
                    self.status = format!("{name} is not a saved connection.");
                    return;
                };
                if !conn.forwards.contains(&rule) {
                    conn.forwards.push(rule.clone());
                    if let Err(e) = self.store.save() {
                        self.status = format!("{e:#}");
                        return;
                    }
                }
                if !self.tunnels.contains_key(&(name.clone(), rule.to_string())) {
                    self.toggle_tunnel(name, rule);
                }
            }
            InputKind::ZmodemSend(id) => {
                let path = termirustin_core::paths::expand_tilde(text.trim());
                let Some(i) = self.tab_index(id) else { return };
                if text.trim().is_empty() || !path.is_file() {
                    self.cancel_zmodem_wait(id);
                    self.status = format!("Not sent: {} is not a file.", path.display());
                    return;
                }
                let (_, held) = match self.tabs[i].zmodem_wait.take() {
                    Some(w) => w,
                    None => return,
                };
                self.start_transfer(i, crate::zmodem::Direction::Send, vec![path], held);
            }
            InputKind::SnippetVar {
                command,
                names,
                mut values,
            } => {
                values.push((names[values.len()].clone(), text));
                if values.len() < names.len() {
                    self.overlay = Some(Overlay::Input {
                        title: format!("Value for {{{{{}}}}}", names[values.len()]),
                        kind: InputKind::SnippetVar {
                            command,
                            names,
                            values,
                        },
                        text: String::new(),
                    });
                    return;
                }
                match snippets::render(&command, &values) {
                    Ok(cmd) => {
                        self.insert(&cmd);
                    }
                    Err(e) => self.status = format!("{e:#}"),
                }
            }
        }
    }

    fn cancel_zmodem_wait(&mut self, id: u64) {
        if let Some(i) = self.tab_index(id) {
            let tab = &mut self.tabs[i];
            tab.send(crate::zmodem::CANCEL.to_vec());
            // What looked like a transfer may just be text: show it.
            if let Some((crate::zmodem::Direction::Receive, held)) = tab.zmodem_wait.take() {
                tab.parser.process(&held);
            }
        }
    }

    fn start_transfer(
        &mut self,
        index: usize,
        direction: crate::zmodem::Direction,
        files: Vec<std::path::PathBuf>,
        initial: Vec<u8>,
    ) {
        let tab = &mut self.tabs[index];
        let id = tab.id;
        let to_remote = tab.tx.clone();
        let events = self.tx.clone();
        let dir = termirustin_core::paths::download_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        match crate::zmodem::start(
            direction,
            &files,
            &dir,
            move |d| {
                let _ = to_remote.send(TabCmd::Data(d));
            },
            move |ev| {
                let _ = events.send(AppEvent::Zmodem(id, ev));
            },
        ) {
            Ok(t) => {
                t.feed(&initial);
                self.status = match direction {
                    crate::zmodem::Direction::Receive => {
                        format!("Receiving into {} — Ctrl+C cancels", dir.display())
                    }
                    crate::zmodem::Direction::Send => "Sending — Ctrl+C cancels".into(),
                };
                tab.zmodem = Some(t);
            }
            Err(e) => {
                tab.send(crate::zmodem::CANCEL.to_vec());
                self.status = format!("{e:#}");
            }
        }
    }

    async fn monitor(&mut self, terminal: &mut DefaultTerminal) {
        let Some(conn) = self.tabs.get(self.active).map(|t| t.conn.clone()) else {
            return;
        };
        let session = match self.session(terminal, &conn).await {
            Ok(s) => s,
            Err(e) => {
                self.status = format!("{e:#}");
                return;
            }
        };
        if let Err(e) = crate::monitor_ui::run(
            terminal,
            session,
            &conn.name,
            Duration::from_secs(2),
            self.store.get(&conn.name).unwrap_or(&conn),
        )
        .await
        {
            self.status = format!("monitor: {e:#}");
        }
        let _ = terminal.clear();
    }

    async fn files(&mut self, terminal: &mut DefaultTerminal) {
        let Some(conn) = self.tabs.get(self.active).map(|t| t.conn.clone()) else {
            return;
        };
        let session = match self.session(terminal, &conn).await {
            Ok(s) => s,
            Err(e) => {
                self.status = format!("{e:#}");
                return;
            }
        };
        if let Err(e) = crate::sftp_ui::run(terminal, session, &conn.name).await {
            self.status = format!("files: {e:#}");
        }
        let _ = terminal.clear();
    }

    fn draw(&mut self, f: &mut ratatui::Frame) {
        let [bar, body, status] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .areas(f.area());
        // What each tab on screen gets.
        self.update_split();
        self.size = (body.width.max(2), body.height.max(2));
        self.panes = match self.split {
            Some((ids, _)) if body.width >= 20 => {
                let [left, line, right] = Layout::horizontal([
                    Constraint::Fill(1),
                    Constraint::Length(1),
                    Constraint::Fill(1),
                ])
                .areas(body);
                f.render_widget(
                    Block::default()
                        .borders(Borders::LEFT)
                        .border_style(Style::new().fg(Color::DarkGray)),
                    line,
                );
                let index = |id| self.tab_index(id).expect("checked by update_split");
                vec![(index(ids[0]), left), (index(ids[1]), right)]
            }
            _ => vec![(self.active, body)],
        };
        self.body = body;
        for (index, area) in self.panes.clone() {
            if index == self.active {
                self.body = area;
            }
            // Follow the size of the window or pane.
            let size = (area.width.max(2), area.height.max(2));
            if let Some(tab) = self.tabs.get_mut(index)
                && tab.size != size
            {
                tab.size = size;
                tab.parser.screen_mut().set_size(nz(size.1), nz(size.0));
                let _ = tab.tx.send(TabCmd::Resize(size.0, size.1));
                if let Some(rec) = tab.recorder.as_mut() {
                    let _ = rec.resize(size.0, size.1);
                }
            }
        }

        // Tab bar.
        let mut spans = Vec::new();
        for (i, tab) in self.tabs.iter().enumerate() {
            let mut style = if i == self.active {
                Style::new()
                    .bg(Color::Blue)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(Color::Gray)
            };
            if tab.agent.is_some() {
                style = style.fg(Color::Magenta);
            }
            if tab.ended.is_some() {
                style = style.add_modifier(Modifier::DIM);
            }
            spans.push(Span::styled(format!(" {} ", tab.label(i)), style));
            spans.push(Span::raw("│"));
        }
        spans.push(Span::styled(
            " Alt+t new  Alt+h help",
            Style::new().fg(Color::DarkGray),
        ));
        f.render_widget(Line::from(spans), bar);

        // Terminals.
        let query = match &self.overlay {
            Some(Overlay::Search { query, at, .. }) => Some((needle(query), *at)),
            _ => None,
        };
        for (index, area) in self.panes.clone() {
            let Some(tab) = self.tabs.get(index) else {
                continue;
            };
            let focused = index == self.active;
            render_screen(tab.parser.screen(), area, f.buffer_mut());
            if let Some(sel) = &tab.sel {
                highlight(sel, tab.scroll, tab.parser.screen(), area, f.buffer_mut());
            }
            if focused && let Some((needle, at)) = &query {
                mark_matches(tab, needle, *at, area, f.buffer_mut());
            }
            let screen = tab.parser.screen();
            let note = |f: &mut ratatui::Frame, msg: &str, style: Style| {
                let w = (msg.chars().count() as u16).min(area.width);
                let line = Rect::new(area.x, area.bottom().saturating_sub(1), w, 1);
                f.render_widget(Clear, line);
                f.render_widget(Paragraph::new(msg).style(style), line);
            };
            if tab.waiting {
                note(
                    f,
                    " Connection lost, trying again. Enter tries now, Alt+w closes. ",
                    Style::new().bg(Color::Yellow).fg(Color::Black),
                );
            } else if tab.ended.is_some() {
                let msg = format!(
                    " Session ended (exit {}). Enter reconnects, Alt+w closes. ",
                    tab.ended.flatten().map_or("?".into(), |c| c.to_string())
                );
                note(f, &msg, Style::new().bg(Color::Red).fg(Color::White));
            } else if tab.zmodem.is_some() {
                note(
                    f,
                    " File transfer in progress (rz/sz). Ctrl+C cancels. ",
                    Style::new().bg(Color::Cyan).fg(Color::Black),
                );
            } else if focused && tab.scroll == 0 && !screen.hide_cursor() && self.overlay.is_none()
            {
                let (row, col) = screen.cursor_position();
                f.set_cursor_position((area.x + col, area.y + row));
            }
            if tab.scroll > 0 {
                let msg = format!(" scrolled back {} lines (Shift+PgDn) ", tab.scroll);
                let w = (msg.len() as u16).min(area.width);
                f.render_widget(
                    Paragraph::new(msg).style(Style::new().bg(Color::Yellow).fg(Color::Black)),
                    Rect::new(area.right().saturating_sub(w), area.y, w, 1),
                );
            }
        }
        if self.tabs.is_empty() {
            let text = vec![
                Line::from(""),
                Line::from(Span::styled(
                    "  TermiRustin workspace",
                    Style::new().add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                Line::from(
                    "  No open tabs. Press Alt+t (or Enter) to open a connection, Alt+q to quit.",
                ),
            ];
            f.render_widget(Paragraph::new(text), body);
        }

        // Status line.
        let right = self
            .tabs
            .get(self.active)
            .map(|t| {
                let title = t.parser.callbacks().title.clone().unwrap_or_default();
                if title.is_empty() {
                    t.conn.destination()
                } else {
                    format!("{title} — {}", t.conn.destination())
                }
            })
            .unwrap_or_default();
        let running = self.tunnels.values().flatten().count();
        let right = match running {
            0 => right,
            n => format!("⇄ {n}  {right}"),
        };
        let left = match &self.overlay {
            Some(Overlay::Search { query, at, count }) => {
                let found = match (query.is_empty(), at) {
                    (true, _) => String::new(),
                    (false, None) => "not found  ".into(),
                    (false, Some(_)) => format!("{count} found  "),
                };
                format!("Search: {query}▏ {found}(↑ older, ↓ newer, Esc closes)")
            }
            _ => self.status.clone(),
        };
        let [left_area, right_area] = Layout::horizontal([
            Constraint::Min(1),
            Constraint::Length(right.chars().count().min(60) as u16 + 1),
        ])
        .areas(status);
        f.render_widget(
            Paragraph::new(left).style(Style::new().fg(Color::Yellow)),
            left_area,
        );
        f.render_widget(
            Paragraph::new(right).style(Style::new().fg(Color::DarkGray)),
            right_area,
        );

        if let Some(overlay) = &mut self.overlay {
            draw_overlay(f, overlay);
        }
    }
}

fn nz(v: u16) -> NonZeroU16 {
    NonZeroU16::new(v.max(1)).expect("non-zero")
}

fn filter_items<'a>(items: &'a [(String, String)], query: &str) -> Vec<&'a (String, String)> {
    let q = query.to_lowercase();
    items
        .iter()
        .filter(|(label, _)| q.is_empty() || label.to_lowercase().contains(&q))
        .collect()
}

/// Copy the emulated screen into the frame buffer.
fn render_screen(screen: &vt100::Screen, area: Rect, buf: &mut ratatui::buffer::Buffer) {
    let (rows, cols) = screen.size();
    for row in 0..rows.get().min(area.height) {
        for col in 0..cols.get().min(area.width) {
            let Some(cell) = screen.cell(row, col) else {
                continue;
            };
            let Some(target) = buf.cell_mut((area.x + col, area.y + row)) else {
                continue;
            };
            if cell.is_wide_continuation() {
                target.set_symbol("");
                continue;
            }
            let mut style = Style::new()
                .fg(color(cell.fgcolor()))
                .bg(color(cell.bgcolor()));
            if cell.bold() {
                style = style.add_modifier(Modifier::BOLD);
            }
            if cell.dim() {
                style = style.add_modifier(Modifier::DIM);
            }
            if cell.italic() {
                style = style.add_modifier(Modifier::ITALIC);
            }
            if cell.underline() {
                style = style.add_modifier(Modifier::UNDERLINED);
            }
            if cell.inverse() {
                style = style.add_modifier(Modifier::REVERSED);
            }
            let text = cell.contents();
            target.set_symbol(if text.is_empty() { " " } else { text });
            target.set_style(style);
        }
    }
}

fn color(c: vt100::Color) -> Color {
    match c {
        vt100::Color::Default => Color::Reset,
        vt100::Color::Idx(i) => Color::Indexed(i),
        vt100::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

const HELP: &[(&str, &str)] = &[
    ("Alt+1..9", "switch to tab"),
    ("Alt+n / Alt+p", "next / previous tab"),
    ("Alt+t", "new tab"),
    ("Alt+d", "duplicate tab (same connection)"),
    ("Alt+w", "close tab"),
    (
        "Alt+v / Alt+o",
        "two tabs side by side / go to the other one",
    ),
    ("Alt+/", "search the text of this tab"),
    ("Alt+u", "tunnels: port forwarding on and off"),
    ("Alt+j", "command history (inserts, does not run)"),
    ("Alt+s", "snippets, with {{placeholders}}"),
    ("Alt+k", "AI: describe a command, insert it"),
    ("Alt+l", "AI: explain what is on screen"),
    ("Alt+f", "file browser (SFTP, two panes)"),
    ("Alt+m", "server monitor"),
    ("Alt+r", "start / stop recording this tab"),
    ("Shift+PgUp/PgDn", "scroll back (or the mouse wheel)"),
    (
        "Mouse drag",
        "select and copy text (Shift: even in vim/htop)",
    ),
    ("Right click", "paste the copied text"),
    (
        "rz / sz",
        "on the server: upload / download via local lrzsz",
    ),
    ("Alt+q", "quit"),
];

fn draw_overlay(f: &mut ratatui::Frame, overlay: &mut Overlay) {
    let screen = f.area();
    match overlay {
        Overlay::Help => {
            let area = centered(screen, 62, HELP.len() as u16 + 4);
            let lines: Vec<Line> = HELP
                .iter()
                .map(|(k, v)| {
                    Line::from(vec![
                        Span::styled(format!(" {k:<18}"), Style::new().fg(Color::Cyan)),
                        Span::raw(*v),
                    ])
                })
                .collect();
            f.render_widget(Clear, area);
            f.render_widget(
                Paragraph::new(lines).block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(" Workspace keys (Esc closes) "),
                ),
                area,
            );
        }
        Overlay::Busy(msg) => {
            let area = centered(screen, msg.chars().count() as u16 + 6, 3);
            f.render_widget(Clear, area);
            f.render_widget(
                Paragraph::new(msg.as_str()).block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(" Esc cancels "),
                ),
                area,
            );
        }
        Overlay::ConfirmQuit => {
            let area = centered(screen, 44, 3);
            f.render_widget(Clear, area);
            f.render_widget(
                Paragraph::new(" Close all tabs and quit? (y/n)")
                    .block(Block::default().borders(Borders::ALL)),
                area,
            );
        }
        Overlay::Search { .. } => {} // in the status line
        Overlay::ConfirmAgent {
            request,
            why,
            scroll,
        } => {
            let red = Style::new().fg(Color::Red).add_modifier(Modifier::BOLD);
            let mut lines = vec![
                Line::from(Span::styled(
                    format!(
                        "{} wants to run this on {}. It {why}.",
                        request.agent, request.connection
                    ),
                    red,
                )),
                Line::from(""),
            ];
            // Nothing in the command may change how it looks here.
            let shown: String = request
                .command
                .chars()
                .map(|c| {
                    if c.is_control() && c != '\n' {
                        '␛'
                    } else {
                        c
                    }
                })
                .collect();
            lines.extend(shown.lines().map(|l| Line::from(l.to_string())));
            let width = screen.width.saturating_sub(8).clamp(20, 100);
            let rows: usize = lines
                .iter()
                .map(|l| l.width() / (width as usize - 2).max(1) + 1)
                .sum();
            let area = centered(
                screen,
                width,
                (rows as u16 + 2).min(screen.height.saturating_sub(2)),
            );
            let hidden = (rows as u16).saturating_sub(area.height.saturating_sub(2));
            *scroll = (*scroll).min(hidden);
            let more = if hidden > 0 { "↑↓ shows all, " } else { "" };
            f.render_widget(Clear, area);
            f.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: false })
                    .scroll((*scroll, 0))
                    .block(
                        Block::default()
                            .borders(Borders::ALL)
                            .border_style(red)
                            .title(format!(" {more}Ctrl+Y allows, Esc refuses ")),
                    ),
                area,
            );
        }
        Overlay::ConfirmReceive(_) => {
            let area = centered(screen, 64, 4);
            f.render_widget(Clear, area);
            f.render_widget(
                Paragraph::new(
                    " The server wants to send you files (sz). Receive? (y/n)\n \
                     Say no if you did not start this.",
                )
                .block(Block::default().borders(Borders::ALL)),
                area,
            );
        }
        Overlay::Input { title, text, .. } => {
            let area = centered(screen, 70, 3);
            f.render_widget(Clear, area);
            f.render_widget(
                Paragraph::new(text.as_str()).block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(format!(" {title} ")),
                ),
                area,
            );
            f.set_cursor_position((
                area.x + 1 + (text.chars().count() as u16).min(area.width.saturating_sub(3)),
                area.y + 1,
            ));
        }
        Overlay::Text {
            title,
            body,
            scroll,
            danger,
            ..
        } => {
            let area = centered(
                screen,
                screen.width.saturating_sub(8).max(40),
                screen.height.saturating_sub(4).max(8),
            );
            let mut lines: Vec<Line> = Vec::new();
            if *danger {
                lines.push(Line::from(Span::styled(
                    "⚠ This command can destroy data. Read it before running it.",
                    Style::new().fg(Color::Red).add_modifier(Modifier::BOLD),
                )));
                lines.push(Line::from(""));
            }
            lines.extend(body.lines().map(|l| Line::from(l.to_string())));
            f.render_widget(Clear, area);
            f.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: false })
                    .scroll((*scroll, 0))
                    .block(
                        Block::default()
                            .borders(Borders::ALL)
                            .title(format!(" {title} ")),
                    ),
                area,
            );
        }
        Overlay::Picker {
            title,
            items,
            query,
            state,
            ..
        } => {
            let area = centered(screen, 80, screen.height.saturating_sub(4).max(8));
            let [q, list] =
                Layout::vertical([Constraint::Length(3), Constraint::Min(1)]).areas(area);
            f.render_widget(Clear, area);
            f.render_widget(
                Paragraph::new(query.as_str()).block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(format!(" {title} — type to filter ")),
                ),
                q,
            );
            let shown = filter_items(items, query);
            let list_items: Vec<ListItem> = if shown.is_empty() {
                vec![ListItem::new(Span::styled(
                    "  (nothing here)",
                    Style::new().fg(Color::DarkGray),
                ))]
            } else {
                shown
                    .iter()
                    .map(|(label, _)| {
                        let mut parts = label.splitn(2, '\n');
                        let first = parts.next().unwrap_or_default().to_string();
                        let mut lines = vec![Line::from(first)];
                        if let Some(second) = parts.next() {
                            lines.push(Line::from(Span::styled(
                                format!("    {second}"),
                                Style::new().fg(Color::DarkGray),
                            )));
                        }
                        ListItem::new(lines)
                    })
                    .collect()
            };
            f.render_stateful_widget(
                List::new(list_items)
                    .block(Block::default().borders(Borders::ALL))
                    .highlight_style(Style::new().bg(Color::Blue).fg(Color::White)),
                list,
                state,
            );
            f.set_cursor_position((
                q.x + 1 + (query.chars().count() as u16).min(q.width.saturating_sub(3)),
                q.y + 1,
            ));
        }
    }
}

/// Moves bytes between one shell channel and the UI.
async fn pump(
    id: u64,
    mut channel: russh::Channel<russh::client::Msg>,
    mut rx: mpsc::UnboundedReceiver<TabCmd>,
    tx: mpsc::UnboundedSender<AppEvent>,
) {
    let mut exit = None;
    loop {
        tokio::select! {
            cmd = rx.recv() => match cmd {
                Some(TabCmd::Data(d)) => {
                    if channel.data(&d[..]).await.is_err() {
                        break;
                    }
                }
                Some(TabCmd::Resize(c, r)) => {
                    let _ = channel.window_change(c as u32, r as u32, 0, 0).await;
                }
                Some(TabCmd::Close) | None => {
                    let _ = channel.close().await;
                    break;
                }
            },
            msg = channel.wait() => match msg {
                Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                    if tx.send(AppEvent::Output(id, data.to_vec())).is_err() {
                        break;
                    }
                }
                Some(ChannelMsg::ExitStatus { exit_status }) => exit = Some(exit_status),
                Some(ChannelMsg::Close) | None => break,
                _ => {}
            },
        }
    }
    let _ = tx.send(AppEvent::Closed(id, exit));
}

/// Text to look for, for a search that ignores case.
fn needle(query: &str) -> Vec<char> {
    query.chars().map(lower).collect()
}

fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// Where `needle` is in a row on screen: first and last column.
fn matches(screen: &vt100::Screen, row: u16, needle: &[char]) -> Vec<(u16, u16)> {
    let mut chars = Vec::new();
    for col in 0..screen.size().1.get() {
        let Some(cell) = screen.cell(row, col) else {
            break;
        };
        if cell.is_wide_continuation() {
            continue;
        }
        let text = cell.contents();
        chars.push((col, text.chars().next().map_or(' ', lower)));
    }
    if needle.is_empty() || needle.len() > chars.len() {
        return Vec::new();
    }
    chars
        .windows(needle.len())
        .filter(|w| w.iter().map(|c| &c.1).eq(needle))
        .map(|w| (w[0].0, w[w.len() - 1].0))
        .collect()
}

/// Every match in a tab, scrollback included, oldest first.
fn find_all(tab: &mut Tab, needle: &[char]) -> Vec<(i64, u16)> {
    let mut hits = Vec::new();
    if needle.is_empty() {
        return hits;
    }
    let screen = tab.parser.screen_mut();
    let rows = screen.size().0.get();
    screen.set_scrollback(usize::MAX);
    let mut back = screen.scrollback();
    let mut next = i64::MIN;
    loop {
        screen.set_scrollback(back);
        for row in 0..rows {
            let line = row as i64 - back as i64;
            if line >= next {
                hits.extend(matches(screen, row, needle).iter().map(|m| (line, m.0)));
                next = line + 1;
            }
        }
        if back == 0 {
            break;
        }
        back = back.saturating_sub(rows as usize);
    }
    screen.set_scrollback(tab.scroll);
    hits
}

/// Scroll so that a line is in view.
fn show_line(tab: &mut Tab, line: i64) {
    let rows = tab.parser.screen().size().0.get() as i64;
    let row = line + tab.scroll as i64;
    if (0..rows).contains(&row) {
        return;
    }
    let screen = tab.parser.screen_mut();
    screen.set_scrollback((rows / 2 - line).max(0) as usize);
    tab.scroll = screen.scrollback();
}

fn mark_matches(
    tab: &Tab,
    needle: &[char],
    at: Option<(i64, u16)>,
    area: Rect,
    buf: &mut ratatui::buffer::Buffer,
) {
    let screen = tab.parser.screen();
    for row in 0..screen.size().0.get().min(area.height) {
        for (from, to) in matches(screen, row, needle) {
            let current = at == Some((row as i64 - tab.scroll as i64, from));
            let color = if current { Color::Yellow } else { Color::Cyan };
            for col in from..=to.min(area.width.saturating_sub(1)) {
                if let Some(cell) = buf.cell_mut((area.x + col, area.y + row)) {
                    cell.set_style(Style::new().bg(color).fg(Color::Black));
                }
            }
        }
    }
}

/// Show the selection in reverse video.
fn highlight(
    sel: &Selection,
    scroll: usize,
    screen: &vt100::Screen,
    area: Rect,
    buf: &mut ratatui::buffer::Buffer,
) {
    let (rows, cols) = screen.size();
    for row in 0..rows.get().min(area.height) {
        let line = row as i64 - scroll as i64;
        for col in 0..cols.get().min(area.width) {
            if sel.contains(line, col)
                && let Some(cell) = buf.cell_mut((area.x + col, area.y + row))
            {
                cell.modifier ^= Modifier::REVERSED;
            }
        }
    }
}

/// The selected text, including lines scrolled out of view. Wrapped rows
/// join without a line break; trailing blanks are dropped.
fn selected_text(tab: &mut Tab, sel: &Selection) -> String {
    let ((l0, c0), (l1, c1)) = sel.ordered();
    let keep = tab.scroll;
    let mut out = String::new();
    for line in l0..=l1 {
        // Scroll so that this line is on screen.
        let want = if line < 0 { (-line) as usize } else { 0 };
        let screen = tab.parser.screen_mut();
        screen.set_scrollback(want);
        let row = line + screen.scrollback() as i64;
        let (rows, cols) = screen.size();
        if row < 0 || row >= rows.get() as i64 {
            continue;
        }
        let row = row as u16;
        let from = if line == l0 { c0 } else { 0 };
        let to = if line == l1 {
            c1.saturating_add(1).min(cols.get())
        } else {
            cols.get()
        };
        let text: String = screen
            .rows(from, to.saturating_sub(from))
            .nth(row as usize)
            .unwrap_or_default();
        out.push_str(text.trim_end());
        if line != l1 && !screen.row_wrapped(row) {
            out.push('\n');
        }
    }
    tab.parser.screen_mut().set_scrollback(keep);
    out
}

/// Put text on the clipboard of the terminal the user is sitting at (OSC 52;
/// works across SSH as well, where the terminal supports it).
fn copy_to_clipboard(text: &str) {
    use base64::Engine;
    use std::io::Write;
    let b64 = base64::engine::general_purpose::STANDARD.encode(text);
    let mut out = std::io::stdout();
    let _ = write!(out, "\x1b]52;c;{b64}\x07");
    let _ = out.flush();
}

/// The bytes an xterm sends for a mouse event, for a program that asked for
/// the mouse with the given mode; `None` when the mode does not report it.
fn encode_mouse(
    m: &MouseEvent,
    row: u16,
    col: u16,
    mode: vt100::MouseProtocolMode,
    encoding: vt100::MouseProtocolEncoding,
) -> Option<Vec<u8>> {
    use vt100::MouseProtocolMode as Mode;
    if mode == Mode::None {
        return None;
    }
    let button = |b: MouseButton| match b {
        MouseButton::Left => 0u8,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    };
    let (mut code, release) = match m.kind {
        MouseEventKind::Down(b) => (button(b), false),
        MouseEventKind::Up(b) if mode != Mode::Press => (button(b), true),
        MouseEventKind::Drag(b) if matches!(mode, Mode::ButtonMotion | Mode::AnyMotion) => {
            (button(b) + 32, false)
        }
        MouseEventKind::Moved if mode == Mode::AnyMotion => (3 + 32, false),
        MouseEventKind::ScrollUp => (64, false),
        MouseEventKind::ScrollDown => (65, false),
        _ => return None,
    };
    if m.modifiers.contains(KeyModifiers::SHIFT) {
        code += 4;
    }
    if m.modifiers.contains(KeyModifiers::ALT) {
        code += 8;
    }
    if m.modifiers.contains(KeyModifiers::CONTROL) {
        code += 16;
    }
    let (x, y) = (col as u32 + 1, row as u32 + 1);
    match encoding {
        vt100::MouseProtocolEncoding::Sgr => {
            Some(format!("\x1b[<{code};{x};{y}{}", if release { 'm' } else { 'M' }).into_bytes())
        }
        _ => {
            // The old encoding has no button for a release: it says "3".
            let code = if release { 3 + (code & !3) } else { code };
            let mut out = b"\x1b[M".to_vec();
            out.push(32 + code);
            for v in [x, y] {
                let v = 32 + v;
                if encoding == vt100::MouseProtocolEncoding::Utf8 {
                    let ch = char::from_u32(v.min(2047))?;
                    let mut b = [0; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut b).as_bytes());
                } else {
                    out.push(u8::try_from(v.min(255)).ok()?);
                }
            }
            Some(out)
        }
    }
}

/// The bytes an xterm sends for a key.
pub fn encode_key(key: &KeyEvent, app_cursor: bool) -> Option<Vec<u8>> {
    let m = key.modifiers;
    let ctrl = m.contains(KeyModifiers::CONTROL);
    let alt = m.contains(KeyModifiers::ALT);
    let shift = m.contains(KeyModifiers::SHIFT);
    let param = 1 + shift as u8 + 2 * alt as u8 + 4 * ctrl as u8;
    let cursor = |c: char| -> Vec<u8> {
        if param > 1 {
            format!("\x1b[1;{param}{c}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{c}").into_bytes()
        } else {
            format!("\x1b[{c}").into_bytes()
        }
    };
    let tilde = |n: u8| -> Vec<u8> {
        if param > 1 {
            format!("\x1b[{n};{param}~").into_bytes()
        } else {
            format!("\x1b[{n}~").into_bytes()
        }
    };
    let mut prefix_esc = alt;
    let bytes = match key.code {
        KeyCode::Char(c) if ctrl => vec![ctrl_byte(c)?],
        KeyCode::Char(c) => c.to_string().into_bytes(),
        KeyCode::Enter => b"\r".to_vec(),
        KeyCode::Tab => b"\t".to_vec(),
        KeyCode::BackTab => {
            prefix_esc = false;
            b"\x1b[Z".to_vec()
        }
        KeyCode::Backspace if ctrl => vec![0x08],
        KeyCode::Backspace => vec![0x7f],
        KeyCode::Esc => vec![0x1b],
        other => {
            prefix_esc = false;
            match other {
                KeyCode::Up => cursor('A'),
                KeyCode::Down => cursor('B'),
                KeyCode::Right => cursor('C'),
                KeyCode::Left => cursor('D'),
                KeyCode::Home => cursor('H'),
                KeyCode::End => cursor('F'),
                KeyCode::Insert => tilde(2),
                KeyCode::Delete => tilde(3),
                KeyCode::PageUp => tilde(5),
                KeyCode::PageDown => tilde(6),
                KeyCode::F(n @ 1..=4) => {
                    let c = (b'P' + n - 1) as char;
                    if param > 1 {
                        format!("\x1b[1;{param}{c}").into_bytes()
                    } else {
                        format!("\x1bO{c}").into_bytes()
                    }
                }
                KeyCode::F(n @ 5..=12) => tilde([15, 17, 18, 19, 20, 21, 23, 24][(n - 5) as usize]),
                _ => return None,
            }
        }
    };
    if prefix_esc {
        let mut out = vec![0x1b];
        out.extend(bytes);
        Some(out)
    } else {
        Some(bytes)
    }
}

fn ctrl_byte(c: char) -> Option<u8> {
    let c = c.to_ascii_lowercase();
    Some(match c {
        'a'..='z' => c as u8 - b'a' + 1,
        '@' | ' ' | '2' => 0,
        '[' | '3' => 27,
        '\\' | '4' => 28,
        ']' | '5' => 29,
        '^' | '6' => 30,
        '_' | '7' | '/' => 31,
        '8' => 127,
        _ => return None,
    })
}

/// Receive agent commands from the bridge while this workspace runs.
pub async fn link(tx: mpsc::UnboundedSender<AppEvent>) -> Option<crate::agent_link::imp::Guard> {
    let (req_tx, mut req_rx) = mpsc::unbounded_channel();
    let guard = crate::agent_link::listen(req_tx).await?;
    tokio::spawn(async move {
        while let Some(req) = req_rx.recv().await {
            if tx.send(AppEvent::Agent(req)).is_err() {
                break;
            }
        }
    });
    Some(guard)
}

/// Open the workspace from the command line. Without targets, the tabs that
/// were open last time come back, if `restore` is set.
pub async fn open(store: Store, targets: Vec<String>, restore: bool) -> Result<()> {
    let mut initial = Vec::new();
    let path = termirustin_core::paths::data_dir()?.join("workspace-tabs.json");
    let mut last: Vec<String> = std::fs::read(&path)
        .ok()
        .and_then(|t| serde_json::from_slice(&t).ok())
        .unwrap_or_default();
    if targets.is_empty() && restore {
        // One that was deleted in the meantime is no reason to stop.
        initial.extend(last.iter().filter_map(|t| store.resolve(t).ok()));
    } else {
        last.clear();
    }
    for t in &targets {
        initial.push(store.resolve(t).with_context(|| format!("resolving {t}"))?);
    }
    let mut ws = Workspace::new(store);
    ws.remember = Some((path, last));
    let _link = link(ws.sender()).await;
    let mut terminal = ratatui::init();
    let result = ws.run(&mut terminal, initial).await;
    crate::tui::restore();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mouse(kind: MouseEventKind, modifiers: KeyModifiers) -> MouseEvent {
        MouseEvent {
            kind,
            column: 0,
            row: 0,
            modifiers,
        }
    }

    #[test]
    fn encodes_mouse_like_xterm() {
        use vt100::{MouseProtocolEncoding as E, MouseProtocolMode as M};
        let down = mouse(MouseEventKind::Down(MouseButton::Left), KeyModifiers::NONE);
        let up = mouse(MouseEventKind::Up(MouseButton::Left), KeyModifiers::NONE);
        let drag = mouse(
            MouseEventKind::Drag(MouseButton::Left),
            KeyModifiers::CONTROL,
        );
        let wheel = mouse(MouseEventKind::ScrollDown, KeyModifiers::NONE);
        assert_eq!(encode_mouse(&down, 4, 9, M::None, E::Sgr), None);
        assert_eq!(
            encode_mouse(&down, 4, 9, M::PressRelease, E::Sgr).unwrap(),
            b"\x1b[<0;10;5M"
        );
        assert_eq!(
            encode_mouse(&up, 4, 9, M::PressRelease, E::Sgr).unwrap(),
            b"\x1b[<0;10;5m"
        );
        assert_eq!(encode_mouse(&up, 4, 9, M::Press, E::Sgr), None);
        assert_eq!(encode_mouse(&drag, 0, 0, M::PressRelease, E::Sgr), None);
        assert_eq!(
            encode_mouse(&drag, 0, 0, M::ButtonMotion, E::Sgr).unwrap(),
            b"\x1b[<48;1;1M"
        );
        assert_eq!(
            encode_mouse(&up, 0, 0, M::PressRelease, E::Default).unwrap(),
            b"\x1b[M#!!"
        );
        assert_eq!(
            encode_mouse(&wheel, 1, 2, M::Press, E::Default).unwrap(),
            b"\x1b[Ma#\""
        );
    }

    #[test]
    fn selection_orders_and_contains() {
        let sel = Selection {
            anchor: (3, 5),
            head: (1, 2),
            dragging: false,
        };
        assert_eq!(sel.ordered(), ((1, 2), (3, 5)));
        assert!(sel.contains(1, 2));
        assert!(sel.contains(2, 0));
        assert!(sel.contains(3, 5));
        assert!(!sel.contains(3, 6));
        assert!(!sel.contains(1, 1));
    }

    fn k(code: KeyCode, m: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, m)
    }

    #[test]
    fn keys() {
        let none = KeyModifiers::NONE;
        assert_eq!(
            encode_key(&k(KeyCode::Char('a'), none), false).unwrap(),
            b"a"
        );
        assert_eq!(
            encode_key(&k(KeyCode::Char('c'), KeyModifiers::CONTROL), false).unwrap(),
            [3]
        );
        assert_eq!(
            encode_key(&k(KeyCode::Char('b'), KeyModifiers::ALT), false).unwrap(),
            b"\x1bb"
        );
        assert_eq!(encode_key(&k(KeyCode::Up, none), false).unwrap(), b"\x1b[A");
        assert_eq!(encode_key(&k(KeyCode::Up, none), true).unwrap(), b"\x1bOA");
        assert_eq!(
            encode_key(&k(KeyCode::Right, KeyModifiers::CONTROL), true).unwrap(),
            b"\x1b[1;5C"
        );
        assert_eq!(
            encode_key(&k(KeyCode::Delete, none), false).unwrap(),
            b"\x1b[3~"
        );
        assert_eq!(
            encode_key(&k(KeyCode::F(5), none), false).unwrap(),
            b"\x1b[15~"
        );
        assert_eq!(
            encode_key(&k(KeyCode::F(1), none), false).unwrap(),
            b"\x1bOP"
        );
        assert_eq!(
            encode_key(&k(KeyCode::Backspace, none), false).unwrap(),
            [0x7f]
        );
        assert_eq!(encode_key(&k(KeyCode::Enter, none), false).unwrap(), b"\r");
        assert_eq!(
            encode_key(&k(KeyCode::Char('é'), none), false).unwrap(),
            "é".as_bytes()
        );
    }

    fn tab(id: u64, rows: u16, cols: u16) -> Tab {
        Tab {
            id,
            conn: Connection::new(format!("c{id}"), "h", "u"),
            agent: None,
            parser: vt100::Parser::new_with_callbacks(
                nz(rows),
                nz(cols),
                SCROLLBACK,
                Callbacks::default(),
            ),
            tx: mpsc::unbounded_channel().0,
            recorder: None,
            history: None,
            capture: LineCapture::default(),
            ended: None,
            scroll: 0,
            agent_shell: Default::default(),
            zmodem: None,
            zmodem_wait: None,
            sel: None,
            size: (cols, rows),
            waiting: false,
        }
    }

    #[test]
    fn searches_scrollback() {
        let mut t = tab(1, 4, 20);
        for i in 0..50 {
            let word = if i % 20 == 5 { "日 Error" } else { "fine" };
            t.parser.process(format!("{i} {word}\r\n").as_bytes());
        }
        // Lines 47..49 and the prompt line are on screen: line n is n - 47.
        let hits = find_all(&mut t, &needle("error"));
        assert_eq!(hits, [(5 - 47, 5), (25 - 47, 6), (45 - 47, 6)]);
        assert_eq!(t.parser.screen().scrollback(), 0, "the view stays");
        show_line(&mut t, hits[0].0);
        let row = (hits[0].0 + t.scroll as i64) as u16;
        assert_eq!(matches(t.parser.screen(), row, &needle("ERROR")), [(5, 9)]);
        assert!(find_all(&mut t, &needle("nothing")).is_empty());
        assert!(find_all(&mut t, &[]).is_empty());
    }

    #[tokio::test]
    async fn split_view_follows_tabs() {
        let mut ws = Workspace::new(Store::default());
        ws.tabs = vec![tab(1, 24, 80), tab(2, 24, 80), tab(3, 24, 80)];
        ws.toggle_split();
        assert_eq!(ws.split, Some(([1, 2], 0)));
        let backend = ratatui::backend::TestBackend::new(81, 12);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal.draw(|f| ws.draw(f)).unwrap();
        assert_eq!((ws.tabs[0].size, ws.tabs[1].size), ((40, 10), (40, 10)));
        assert_eq!(ws.tabs[2].size, (80, 24), "not shown, not resized");
        // The other pane gets the focus, then shows another tab.
        ws.active = 1;
        ws.update_split();
        assert_eq!(ws.split, Some(([1, 2], 1)));
        ws.active = 2;
        ws.update_split();
        assert_eq!(ws.split, Some(([1, 3], 1)));
        // A click goes to the pane it is in.
        terminal.draw(|f| ws.draw(f)).unwrap();
        ws.on_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 3,
            row: 3,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(ws.active, 0);
        ws.close_active();
        ws.update_split();
        assert_eq!(ws.split, None);
        terminal.draw(|f| ws.draw(f)).unwrap();
        assert_eq!(ws.tabs[ws.active].size, (81, 10));
    }

    #[test]
    fn screen_render() {
        let mut p = vt100::Parser::new(nz(3), nz(10), 0);
        p.process(b"\x1b[31mred\x1b[0m ok");
        let area = Rect::new(0, 0, 10, 3);
        let mut buf = ratatui::buffer::Buffer::empty(area);
        render_screen(p.screen(), area, &mut buf);
        assert_eq!(buf[(0, 0)].symbol(), "r");
        assert_eq!(buf[(0, 0)].fg, Color::Indexed(1));
        assert_eq!(buf[(4, 0)].symbol(), "o");
        assert_eq!(buf[(4, 0)].fg, Color::Reset);
    }
}
