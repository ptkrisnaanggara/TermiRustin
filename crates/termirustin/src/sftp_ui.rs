//! Two-pane file browser: this computer on the left, the server on the
//! right, copying between them over SFTP.
//!
//! Keys: Tab switches pane, Enter opens a directory, Backspace goes up,
//! c (or F5) copies the selected file to the other pane's directory,
//! e edits a remote file in the local editor, n makes a directory,
//! m renames, p changes permissions, d deletes (asks first), r refreshes,
//! . shows hidden files, q / Esc leaves. Esc also stops a copy; c continues
//! it later, x deletes what was copied so far.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{Event, EventStream, KeyCode, KeyEventKind};
use futures_util::StreamExt;
use ratatui::DefaultTerminal;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph};
use russh_sftp::client::SftpSession;
use termirustin_core::SshSession;
use termirustin_core::monitor::human_bytes;
use termirustin_core::sftp::{self, Entry, EntryKind};

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Local,
    Remote,
}

struct Pane {
    dir: String,
    entries: Vec<Entry>,
    state: ListState,
    error: Option<String>,
}

impl Pane {
    fn new(dir: String) -> Self {
        Self {
            dir,
            entries: Vec::new(),
            state: ListState::default(),
            error: None,
        }
    }

    fn selected(&self) -> Option<&Entry> {
        self.state.selected().and_then(|i| self.entries.get(i))
    }

    fn set_entries(&mut self, mut entries: Vec<Entry>, show_hidden: bool, keep: Option<&str>) {
        if !show_hidden {
            entries.retain(|e| !e.name.starts_with('.'));
        }
        entries.insert(
            0,
            Entry {
                name: "..".into(),
                kind: EntryKind::Dir,
                size: 0,
                modified: None,
                mode: None,
            },
        );
        let index = keep
            .and_then(|k| entries.iter().position(|e| e.name == k))
            .unwrap_or(0);
        self.entries = entries;
        self.state.select(Some(index));
    }

    fn move_by(&mut self, delta: isize) {
        if self.entries.is_empty() {
            return;
        }
        let i = self.state.selected().unwrap_or(0) as isize + delta;
        self.state
            .select(Some(i.clamp(0, self.entries.len() as isize - 1) as usize));
    }
}

enum Prompt {
    None,
    Mkdir(String),
    Delete(String),
    Rename(String, String),
    Chmod(String, String),
}

/// A copy that did not finish: from which side, source and target.
struct Partial {
    side: Side,
    src: String,
    dst: String,
}

struct Browser {
    sftp: SftpSession,
    local: Pane,
    remote: Pane,
    side: Side,
    show_hidden: bool,
    status: String,
    prompt: Prompt,
    title: String,
    /// Tells servers apart in the names of partial files.
    server: String,
    partial: Option<Partial>,
}

fn join_remote(dir: &str, name: &str) -> String {
    if name == ".." {
        return match dir.trim_end_matches('/').rsplit_once('/') {
            Some(("", _)) | None => "/".into(),
            Some((parent, _)) => parent.into(),
        };
    }
    if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

fn join_local(dir: &str, name: &str) -> String {
    let p = Path::new(dir);
    if name == ".." {
        p.parent().unwrap_or(p).to_string_lossy().into_owned()
    } else {
        p.join(name).to_string_lossy().into_owned()
    }
}

impl Browser {
    async fn refresh(&mut self, side: Side, keep: Option<String>) {
        match side {
            Side::Local => match sftp::list_local(std::path::Path::new(&self.local.dir)) {
                Ok(e) => {
                    self.local.error = None;
                    self.local.set_entries(e, self.show_hidden, keep.as_deref());
                }
                Err(e) => self.local.error = Some(format!("{e:#}")),
            },
            Side::Remote => match sftp::list(&self.sftp, &self.remote.dir).await {
                Ok(e) => {
                    self.remote.error = None;
                    self.remote
                        .set_entries(e, self.show_hidden, keep.as_deref());
                }
                Err(e) => self.remote.error = Some(format!("{e:#}")),
            },
        }
    }

    fn pane(&mut self, side: Side) -> &mut Pane {
        match side {
            Side::Local => &mut self.local,
            Side::Remote => &mut self.remote,
        }
    }

    async fn enter(&mut self) {
        let side = self.side;
        let Some(entry) = self.pane(side).selected().cloned() else {
            return;
        };
        if entry.kind != EntryKind::Dir && entry.kind != EntryKind::Symlink {
            return;
        }
        let pane = self.pane(side);
        let old = pane.dir.clone();
        let came_from = Path::new(&old)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned());
        let new = match side {
            Side::Local => join_local(&old, &entry.name),
            Side::Remote => join_remote(&old, &entry.name),
        };
        pane.dir = new;
        let keep = if entry.name == ".." { came_from } else { None };
        self.refresh(side, keep).await;
        if self.pane(side).error.is_some() {
            // A symlink to a file, or no permission: go back.
            let err = self.pane(side).error.take();
            self.pane(side).dir = old;
            self.refresh(side, Some(entry.name)).await;
            self.status = err.unwrap_or_default();
        }
    }

    async fn copy(&mut self, terminal: &mut DefaultTerminal, events: &mut EventStream) {
        let side = self.side;
        let Some(entry) = self.pane(side).selected().cloned() else {
            return;
        };
        let is_dir = entry.kind == EntryKind::Dir && entry.name != "..";
        if entry.kind != EntryKind::File && !is_dir {
            self.status = "Only files and folders can be copied.".into();
            return;
        }
        let started = Instant::now();
        let name = entry.name.clone();
        let total = if is_dir {
            self.status = format!("Measuring {name}/…");
            let size = match side {
                Side::Remote => {
                    sftp::measure_remote(&self.sftp, &join_remote(&self.remote.dir, &name)).await
                }
                Side::Local => {
                    sftp::measure_local(&PathBuf::from(join_local(&self.local.dir, &name)))
                }
            };
            match size {
                Ok(s) => s.bytes,
                Err(e) => {
                    self.status = format!("{e:#}");
                    return;
                }
            }
        } else {
            entry.size
        };
        let mut last_draw = Instant::now();
        let mut draw_progress = |done: u64, terminal: &mut DefaultTerminal, status: &str| {
            if last_draw.elapsed() < Duration::from_millis(100) && done < total {
                return;
            }
            last_draw = Instant::now();
            let msg = format!(
                "{status} {name}: {} / {}  (Esc stops)",
                human_bytes(done as f64),
                human_bytes(total as f64)
            );
            let _ = terminal.draw(|f| {
                let a = f.area();
                let area = Rect::new(a.x, a.bottom().saturating_sub(1), a.width, 1);
                f.render_widget(Clear, area);
                f.render_widget(
                    Paragraph::new(msg).style(Style::new().fg(Color::Yellow)),
                    area,
                );
            });
        };
        let (src, dst) = match side {
            Side::Remote => (
                join_remote(&self.remote.dir, &name),
                join_local(&self.local.dir, &name),
            ),
            Side::Local => (
                join_local(&self.local.dir, &name),
                join_remote(&self.remote.dir, &name),
            ),
        };
        let taken = match side {
            Side::Remote => Path::new(&dst).exists(),
            Side::Local => self.sftp.try_exists(&dst).await.unwrap_or(false),
        };
        if taken {
            self.status = format!("{dst} already exists; not overwritten.");
            return;
        }
        let result = {
            let (sftp, server) = (&self.sftp, self.server.as_str());
            let mut work = std::pin::pin!(async {
                let copied = match (side, is_dir) {
                    (Side::Remote, true) => Copied::Tree(
                        sftp::download_tree(sftp, server, &src, Path::new(&dst), |n| {
                            draw_progress(n, terminal, "Downloading")
                        })
                        .await?,
                    ),
                    (Side::Remote, false) => Copied::File(
                        sftp::download(sftp, server, &src, Path::new(&dst), |n| {
                            draw_progress(n, terminal, "Downloading")
                        })
                        .await?,
                    ),
                    (Side::Local, true) => Copied::Tree(
                        sftp::upload_tree(sftp, Path::new(&src), &dst, |n| {
                            draw_progress(n, terminal, "Uploading")
                        })
                        .await?,
                    ),
                    (Side::Local, false) => Copied::File(
                        sftp::upload(sftp, Path::new(&src), &dst, |n| {
                            draw_progress(n, terminal, "Uploading")
                        })
                        .await?,
                    ),
                };
                anyhow::Ok(copied)
            });
            loop {
                tokio::select! {
                    r = &mut work => break r,
                    ev = events.next() => match ev {
                        Some(Ok(Event::Key(k)))
                            if k.kind == KeyEventKind::Press && k.code == KeyCode::Esc =>
                        {
                            break Err(anyhow::anyhow!("stopped"));
                        }
                        Some(Ok(_)) => {}
                        _ => break Err(anyhow::anyhow!("stopped")),
                    },
                }
            }
        };
        self.partial = result.is_err().then_some(Partial { side, src, dst });
        self.status = match result {
            Ok(copied) => {
                let secs = started.elapsed().as_secs_f64().max(0.001);
                match copied {
                    Copied::File(n) => format!(
                        "Copied {name} ({}, {}/s).",
                        human_bytes(n as f64),
                        human_bytes(n as f64 / secs)
                    ),
                    Copied::Tree(t) => {
                        let mut msg = format!(
                            "Copied folder {name}/: {} files, {} folders, {} ({}/s).",
                            t.files,
                            t.dirs,
                            human_bytes(t.bytes as f64),
                            human_bytes(t.bytes as f64 / secs)
                        );
                        if t.skipped > 0 {
                            msg.push_str(&format!(
                                " {} link(s)/special file(s) skipped.",
                                t.skipped
                            ));
                        }
                        msg
                    }
                }
            }
            Err(e) => {
                format!("{name}: {e:#}. c goes on where it stopped, x deletes the partial copy.")
            }
        };
        let other = match side {
            Side::Local => Side::Remote,
            Side::Remote => Side::Local,
        };
        self.refresh(other, Some(name)).await;
    }

    async fn discard(&mut self) {
        let Some(p) = self.partial.take() else {
            self.status = "No unfinished copy.".into();
            return;
        };
        let (result, other) = match p.side {
            Side::Remote => (
                sftp::discard_download(&self.sftp, &self.server, &p.src, Path::new(&p.dst)).await,
                Side::Local,
            ),
            Side::Local => (
                sftp::discard_upload(&self.sftp, Path::new(&p.src), &p.dst).await,
                Side::Remote,
            ),
        };
        self.status = match result {
            Ok(()) => "Partial copy deleted.".into(),
            Err(e) => format!("{e:#}"),
        };
        self.refresh(other, None).await;
    }

    async fn rename(&mut self, from: String, to: String) {
        let result = match self.side {
            Side::Local => {
                let target = join_local(&self.local.dir, &to);
                if std::fs::symlink_metadata(&target).is_ok() {
                    Err(anyhow::anyhow!("{target} already exists"))
                } else {
                    std::fs::rename(join_local(&self.local.dir, &from), target).map_err(Into::into)
                }
            }
            Side::Remote => {
                let dir = &self.remote.dir;
                sftp::rename(&self.sftp, &join_remote(dir, &from), &join_remote(dir, &to)).await
            }
        };
        let keep = match result {
            Ok(()) => {
                self.status = format!("Renamed {from} to {to}.");
                to
            }
            Err(e) => {
                self.status = format!("{e:#}");
                from
            }
        };
        self.refresh(self.side, Some(keep)).await;
    }

    async fn chmod(&mut self, name: String, mode: String) {
        let result = match sftp::parse_mode(&mode) {
            Err(e) => Err(e),
            Ok(mode) => match self.side {
                Side::Remote => {
                    sftp::chmod(&self.sftp, &join_remote(&self.remote.dir, &name), mode).await
                }
                #[cfg(unix)]
                Side::Local => {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(
                        join_local(&self.local.dir, &name),
                        std::fs::Permissions::from_mode(mode),
                    )
                    .map_err(Into::into)
                }
                #[cfg(not(unix))]
                Side::Local => Err(anyhow::anyhow!("Windows has no such permissions")),
            },
        };
        self.status = match result {
            Ok(()) => format!("{name} is now {mode}."),
            Err(e) => format!("{name}: {e:#}"),
        };
        self.refresh(self.side, Some(name)).await;
    }

    async fn mkdir(&mut self, name: String) {
        let side = self.side;
        let result = match side {
            Side::Local => {
                std::fs::create_dir(join_local(&self.local.dir, &name)).map_err(anyhow::Error::from)
            }
            Side::Remote => self
                .sftp
                .create_dir(join_remote(&self.remote.dir, &name))
                .await
                .map_err(anyhow::Error::from),
        };
        self.status = match result {
            Ok(()) => format!("Created {name}."),
            Err(e) => format!("mkdir {name}: {e:#}"),
        };
        self.refresh(side, Some(name)).await;
    }

    async fn delete(&mut self, name: String) {
        let side = self.side;
        let Some(entry) = self
            .pane(side)
            .entries
            .iter()
            .find(|e| e.name == name)
            .cloned()
        else {
            return;
        };
        let result = match side {
            Side::Local => sftp::remove_local(Path::new(&join_local(&self.local.dir, &entry.name))),
            Side::Remote => {
                sftp::remove(&self.sftp, &join_remote(&self.remote.dir, &entry.name)).await
            }
        };
        self.status = match result {
            Ok(()) => format!("Deleted {name}."),
            Err(e) => format!("{e:#}"),
        };
        self.refresh(side, None).await;
    }

    async fn edit(&mut self, terminal: &mut DefaultTerminal) {
        if self.side != Side::Remote {
            self.status = "e edits files on the server (right pane).".into();
            return;
        }
        let Some(entry) = self.remote.selected().cloned() else {
            return;
        };
        if entry.kind != EntryKind::File {
            return;
        }
        let path = join_remote(&self.remote.dir, &entry.name);
        crate::tui::restore();
        let outcome = sftp::edit_remote(&self.sftp, &path, &sftp::editor_command()).await;
        *terminal = crate::tui::reinit();
        self.status = match outcome {
            Ok(o) => format!("{path}: {o:?}"),
            Err(e) => format!("{e:#}"),
        };
        self.refresh(Side::Remote, Some(entry.name)).await;
    }

    fn draw(&mut self, f: &mut ratatui::Frame) {
        let [main, help, status] = Layout::vertical([
            Constraint::Min(3),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(f.area());
        let [left, right] =
            Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)])
                .areas(main);
        let side = self.side;
        draw_pane(
            f,
            left,
            &mut self.local,
            "This computer",
            side == Side::Local,
        );
        let remote_title = format!("{} (server)", self.title);
        draw_pane(
            f,
            right,
            &mut self.remote,
            &remote_title,
            side == Side::Remote,
        );
        f.render_widget(
            Paragraph::new(
                "Tab pane  Enter open  ⌫ up  c copy  e edit  n mkdir  m rename  p chmod  d delete  . hidden  r refresh  q back",
            )
            .style(Style::new().fg(Color::DarkGray)),
            help,
        );
        let shown = match side {
            Side::Local => &self.local,
            Side::Remote => &self.remote,
        };
        let folder = |name: &str| {
            let entry = shown.entries.iter().find(|e| e.name == name);
            entry.is_some_and(|e| e.kind == EntryKind::Dir)
        };
        let (text, style) = match &self.prompt {
            Prompt::None => (self.status.clone(), Style::new().fg(Color::Yellow)),
            Prompt::Mkdir(name) => (
                format!("New directory name: {name}"),
                Style::new().fg(Color::Cyan),
            ),
            Prompt::Rename(from, to) => (
                format!("Rename {from} to: {to}"),
                Style::new().fg(Color::Cyan),
            ),
            Prompt::Chmod(name, mode) => (
                format!("Permissions of {name} (such as 644): {mode}"),
                Style::new().fg(Color::Cyan),
            ),
            Prompt::Delete(name) => (
                if folder(name) {
                    format!("Delete the folder {name} and everything in it? (y/n)")
                } else {
                    format!("Delete {name}? (y/n)")
                },
                Style::new().fg(Color::Red).add_modifier(Modifier::BOLD),
            ),
        };
        f.render_widget(Paragraph::new(text).style(style), status);
    }
}

fn draw_pane(f: &mut ratatui::Frame, area: Rect, pane: &mut Pane, title: &str, active: bool) {
    let border = if active {
        Style::new().fg(Color::Cyan)
    } else {
        Style::new().fg(Color::DarkGray)
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(border)
        .title(format!(" {title}: {} ", pane.dir));
    if let Some(err) = &pane.error {
        f.render_widget(
            Paragraph::new(err.as_str())
                .style(Style::new().fg(Color::Red))
                .block(block),
            area,
        );
        return;
    }
    let width = area.width.saturating_sub(2) as usize;
    let items: Vec<ListItem> = pane
        .entries
        .iter()
        .map(|e| {
            let size = if e.kind == EntryKind::Dir {
                String::new()
            } else {
                human_bytes(e.size as f64)
            };
            let name = if e.kind == EntryKind::Dir && e.name != ".." {
                format!("{}/", e.name)
            } else {
                e.name.clone()
            };
            let name_w = width.saturating_sub(12).max(1);
            let shown: String = name.chars().take(name_w).collect();
            let style = match e.kind {
                EntryKind::Dir => Style::new().fg(Color::Blue).add_modifier(Modifier::BOLD),
                EntryKind::Symlink => Style::new().fg(Color::Cyan),
                _ => Style::new(),
            };
            ListItem::new(Line::from(vec![
                Span::styled(format!("{shown:<name_w$}"), style),
                Span::styled(format!("{size:>11}"), Style::new().fg(Color::DarkGray)),
            ]))
        })
        .collect();
    let highlight = if active {
        Style::new().bg(Color::Blue).fg(Color::White)
    } else {
        Style::new().add_modifier(Modifier::REVERSED)
    };
    f.render_stateful_widget(
        List::new(items).block(block).highlight_style(highlight),
        area,
        &mut pane.state,
    );
}

/// Show the browser until the user leaves it.
pub async fn run(
    terminal: &mut DefaultTerminal,
    session: Arc<SshSession>,
    title: &str,
) -> Result<()> {
    let sftp = session.sftp().await?;
    let remote_home = sftp
        .canonicalize(".")
        .await
        .map(|s| s.to_string())
        .unwrap_or_else(|_| "/".into());
    let local_dir = std::env::current_dir()
        .ok()
        .or_else(termirustin_core::paths::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .to_string_lossy()
        .into_owned();
    let mut b = Browser {
        sftp,
        local: Pane::new(local_dir),
        remote: Pane::new(remote_home),
        side: Side::Remote,
        show_hidden: false,
        status: String::new(),
        prompt: Prompt::None,
        title: title.to_string(),
        server: session.label.clone(),
        partial: None,
    };
    b.refresh(Side::Local, None).await;
    b.refresh(Side::Remote, None).await;
    let mut events = EventStream::new();
    loop {
        terminal.draw(|f| b.draw(f))?;
        let Some(ev) = events.next().await else {
            return Ok(());
        };
        let Event::Key(key) = ev? else { continue };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        match std::mem::replace(&mut b.prompt, Prompt::None) {
            Prompt::Mkdir(mut name) => {
                match key.code {
                    KeyCode::Enter if !name.trim().is_empty() => b.mkdir(name.trim().into()).await,
                    KeyCode::Esc | KeyCode::Enter => {}
                    KeyCode::Backspace => {
                        name.pop();
                        b.prompt = Prompt::Mkdir(name);
                    }
                    KeyCode::Char(c) if c != '/' && c != '\\' => {
                        name.push(c);
                        b.prompt = Prompt::Mkdir(name);
                    }
                    _ => b.prompt = Prompt::Mkdir(name),
                }
                continue;
            }
            Prompt::Rename(from, mut to) => {
                match key.code {
                    KeyCode::Enter if !matches!(to.trim(), "" | "." | "..") && to != from => {
                        b.rename(from, to).await;
                    }
                    KeyCode::Esc | KeyCode::Enter => {}
                    KeyCode::Backspace => {
                        to.pop();
                        b.prompt = Prompt::Rename(from, to);
                    }
                    KeyCode::Char(c) if c != '/' && c != '\\' => {
                        to.push(c);
                        b.prompt = Prompt::Rename(from, to);
                    }
                    _ => b.prompt = Prompt::Rename(from, to),
                }
                continue;
            }
            Prompt::Chmod(name, mut mode) => {
                match key.code {
                    KeyCode::Enter => b.chmod(name, mode).await,
                    KeyCode::Esc => {}
                    KeyCode::Backspace => {
                        mode.pop();
                        b.prompt = Prompt::Chmod(name, mode);
                    }
                    KeyCode::Char(c @ '0'..='7') if mode.len() < 4 => {
                        mode.push(c);
                        b.prompt = Prompt::Chmod(name, mode);
                    }
                    _ => b.prompt = Prompt::Chmod(name, mode),
                }
                continue;
            }
            Prompt::Delete(name) => {
                if matches!(key.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
                    b.delete(name).await;
                } else {
                    b.status = "Not deleted.".into();
                }
                continue;
            }
            Prompt::None => {}
        }
        let side = b.side;
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => return Ok(()),
            KeyCode::Tab | KeyCode::Left | KeyCode::Right => {
                b.side = if side == Side::Local {
                    Side::Remote
                } else {
                    Side::Local
                }
            }
            KeyCode::Down | KeyCode::Char('j') => b.pane(side).move_by(1),
            KeyCode::Up | KeyCode::Char('k') => b.pane(side).move_by(-1),
            KeyCode::PageDown => b.pane(side).move_by(15),
            KeyCode::PageUp => b.pane(side).move_by(-15),
            KeyCode::Home => b.pane(side).state.select(Some(0)),
            KeyCode::End => {
                let n = b.pane(side).entries.len();
                b.pane(side).state.select(Some(n.saturating_sub(1)));
            }
            KeyCode::Enter => b.enter().await,
            KeyCode::Backspace => {
                b.pane(side).state.select(Some(0));
                b.enter().await;
            }
            KeyCode::Char('c') | KeyCode::F(5) => b.copy(terminal, &mut events).await,
            KeyCode::Char('e') => b.edit(terminal).await,
            KeyCode::Char('x') => b.discard().await,
            KeyCode::Char('m') | KeyCode::F(2) | KeyCode::F(6) => {
                if let Some(e) = b.pane(side).selected()
                    && e.name != ".."
                {
                    b.prompt = Prompt::Rename(e.name.clone(), e.name.clone());
                }
            }
            KeyCode::Char('p') => {
                if let Some(e) = b.pane(side).selected()
                    && e.name != ".."
                {
                    let mode = e.mode.map(|m| format!("{m:o}")).unwrap_or_default();
                    b.prompt = Prompt::Chmod(e.name.clone(), mode);
                }
            }
            KeyCode::Char('n') | KeyCode::F(7) => b.prompt = Prompt::Mkdir(String::new()),
            KeyCode::Char('d') | KeyCode::F(8) | KeyCode::Delete => {
                if let Some(e) = b.pane(side).selected()
                    && e.name != ".."
                {
                    b.prompt = Prompt::Delete(e.name.clone());
                }
            }
            KeyCode::Char('r') => {
                let keep = b.pane(side).selected().map(|e| e.name.clone());
                b.refresh(side, keep).await;
            }
            KeyCode::Char('.') => {
                b.show_hidden = !b.show_hidden;
                b.refresh(Side::Local, None).await;
                b.refresh(Side::Remote, None).await;
            }
            _ => {}
        }
    }
}

/// What a copy produced: bytes of one file, or totals for a folder.
enum Copied {
    File(u64),
    Tree(sftp::TreeStats),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_paths() {
        assert_eq!(join_remote("/home/u", "x"), "/home/u/x");
        assert_eq!(join_remote("/", "etc"), "/etc");
        assert_eq!(join_remote("/home/u", ".."), "/home");
        assert_eq!(join_remote("/home", ".."), "/");
        assert_eq!(join_remote("/", ".."), "/");
    }
}
