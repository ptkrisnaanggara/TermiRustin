//! Connection manager: browse, search and open saved connections.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap};
use termirustin_core::{Connection, Store};

use crate::{connect, monitor_ui};

enum Mode {
    Browse,
    Search,
    ConfirmDelete(String),
}

struct App {
    store: Store,
    query: String,
    mode: Mode,
    state: ListState,
    status: String,
}

impl App {
    fn visible(&self) -> Vec<Connection> {
        self.store
            .search(&self.query)
            .into_iter()
            .cloned()
            .collect()
    }

    /// Change the saved connections as they are on disk now: the desktop app
    /// or another terminal may have changed them since they were read.
    fn edit_store(&mut self, f: impl FnOnce(&mut Store) -> Option<()>) -> Result<()> {
        self.store.reload()?;
        match f(&mut self.store) {
            Some(()) => self.store.save(),
            None => Ok(()),
        }
    }

    fn selected(&self) -> Option<Connection> {
        let v = self.visible();
        self.state.selected().and_then(|i| v.get(i).cloned())
    }

    fn clamp(&mut self) {
        let n = self.visible().len();
        match self.state.selected() {
            _ if n == 0 => self.state.select(None),
            None => self.state.select(Some(0)),
            Some(i) if i >= n => self.state.select(Some(n - 1)),
            _ => {}
        }
    }

    fn move_by(&mut self, delta: isize) {
        let n = self.visible().len() as isize;
        if n == 0 {
            return;
        }
        let i = self.state.selected().unwrap_or(0) as isize;
        self.state.select(Some((i + delta).rem_euclid(n) as usize));
    }
}

enum Action {
    None,
    Quit,
    Connect(Connection),
    Workspace(Connection),
    Monitor(Connection),
}

pub async fn run(store: Store) -> Result<()> {
    let mut app = App {
        store,
        query: String::new(),
        mode: Mode::Browse,
        state: ListState::default(),
        status: String::new(),
    };
    app.clamp();
    if app.store.connections.is_empty() {
        app.status =
            "No connections yet. Add one with `termirustin add` or `termirustin import`.".into();
    }
    let mut terminal = ratatui::init();
    let result = loop {
        app.clamp();
        if let Err(e) = terminal.draw(|f| draw(f, &mut app)) {
            break Err(e.into());
        }
        if !event::poll(Duration::from_millis(250))? {
            continue;
        }
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        let action = handle_key(&mut app, key.code, key.modifiers);
        let ran = !matches!(action, Action::None);
        match action {
            Action::None => {}
            Action::Quit => break Ok(()),
            Action::Connect(conn) => {
                restore();
                let outcome = open_shell(&app.store, &conn).await;
                if outcome.is_err() {
                    pause();
                }
                terminal = reinit();
                app.status = match outcome {
                    Ok(code) => format!(
                        "Disconnected from {} (exit {}).",
                        conn.name,
                        code.map_or("?".into(), |c| c.to_string())
                    ),
                    Err(e) => format!("{}: {e:#}", conn.name),
                };
            }
            Action::Workspace(conn) => {
                let mut ws = crate::workspace::Workspace::new(app.store.clone());
                let link = crate::workspace::link(ws.sender()).await;
                let result = ws.run(&mut terminal, vec![conn]).await;
                drop(link);
                let _ = terminal.clear();
                app.status = match result {
                    Ok(()) => String::new(),
                    Err(e) => format!("workspace: {e:#}"),
                };
            }
            Action::Monitor(conn) => {
                restore();
                let session = connect(&app.store, &conn).await;
                terminal = reinit();
                app.status = match session {
                    Ok(s) => match monitor_ui::run(
                        &mut terminal,
                        Arc::new(s),
                        &conn.name,
                        Duration::from_secs(2),
                        &conn,
                    )
                    .await
                    {
                        Ok(()) => String::new(),
                        Err(e) => format!("monitor: {e:#}"),
                    },
                    Err(e) => format!("{}: {e:#}", conn.name),
                };
            }
        }
        if ran {
            // Show changes made elsewhere while a shell or monitor was open.
            let _ = app.store.reload();
        }
    };
    ratatui::restore();
    result
}

/// Re-enter the TUI after running something in the plain terminal. The
/// screen is cleared explicitly: a fresh ratatui terminal only draws cells
/// that differ from a blank screen, so leftovers would otherwise remain.
pub fn reinit() -> ratatui::DefaultTerminal {
    let terminal = ratatui::init();
    let _ = crossterm::execute!(
        std::io::stdout(),
        crossterm::terminal::Clear(crossterm::terminal::ClearType::All)
    );
    if MOUSE.load(Ordering::Relaxed) {
        set_mouse(true);
    }
    terminal
}

/// Whether the workspace wants mouse events; [`reinit`] turns them back on.
static MOUSE: AtomicBool = AtomicBool::new(false);

/// Capture the mouse (and bracketed paste) for the workspace, or give both
/// back to the terminal.
pub fn capture_mouse(on: bool) {
    MOUSE.store(on, Ordering::Relaxed);
    set_mouse(on);
}

fn set_mouse(on: bool) {
    use crossterm::event::{
        DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    };
    let mut out = std::io::stdout();
    let _ = if on {
        crossterm::execute!(out, EnableBracketedPaste, EnableMouseCapture)
    } else {
        crossterm::execute!(out, DisableMouseCapture, DisableBracketedPaste)
    };
}

/// Leave the TUI for the plain terminal: also releases the mouse, so a
/// shell or editor started meanwhile gets normal mouse behaviour.
pub fn restore() {
    set_mouse(false);
    ratatui::restore();
}

/// Get the user's attention.
pub fn bell() {
    use std::io::Write;
    let mut out = std::io::stdout();
    let _ = out.write_all(b"\x07").and_then(|()| out.flush());
}

pub fn pause() {
    eprintln!("\nPress Enter to return…");
    let mut s = String::new();
    let _ = std::io::stdin().read_line(&mut s);
}

async fn open_shell(store: &Store, conn: &Connection) -> Result<Option<u32>> {
    eprintln!("Connecting to {} ({})…", conn.name, conn.destination());
    let session = connect(store, conn).await?;
    crate::shell::interactive(
        &session,
        None,
        termirustin_core::snippets::History::for_connection(&conn.name).ok(),
    )
    .await
}

fn handle_key(app: &mut App, code: KeyCode, mods: KeyModifiers) -> Action {
    if mods.contains(KeyModifiers::CONTROL) && code == KeyCode::Char('c') {
        return Action::Quit;
    }
    match &app.mode {
        Mode::Search => match code {
            KeyCode::Esc => {
                app.query.clear();
                app.mode = Mode::Browse;
            }
            KeyCode::Enter => app.mode = Mode::Browse,
            KeyCode::Backspace => {
                app.query.pop();
            }
            KeyCode::Down => app.move_by(1),
            KeyCode::Up => app.move_by(-1),
            KeyCode::Char(c) => {
                app.query.push(c);
                app.state.select(Some(0));
            }
            _ => {}
        },
        Mode::ConfirmDelete(name) => {
            let name = name.clone();
            if code == KeyCode::Char('y') {
                app.status = match app.edit_store(|s| s.remove(&name).map(|_| ())) {
                    Ok(()) => {
                        crate::metrics::forget(&name);
                        format!("Deleted {name}.")
                    }
                    Err(e) => format!("Could not save: {e:#}"),
                };
            } else {
                app.status = "Kept.".into();
            }
            app.mode = Mode::Browse;
        }
        Mode::Browse => match code {
            KeyCode::Esc if !app.query.is_empty() => app.query.clear(),
            KeyCode::Char('q') | KeyCode::Esc => return Action::Quit,
            KeyCode::Down | KeyCode::Char('j') => app.move_by(1),
            KeyCode::Up | KeyCode::Char('k') => app.move_by(-1),
            KeyCode::Char('/') => app.mode = Mode::Search,
            KeyCode::Enter | KeyCode::Char('t') => {
                if let Some(c) = app.selected() {
                    return Action::Workspace(c);
                }
            }
            KeyCode::Char('s') => {
                if let Some(c) = app.selected() {
                    return Action::Connect(c);
                }
            }
            KeyCode::Char('m') => {
                if let Some(c) = app.selected() {
                    return Action::Monitor(c);
                }
            }
            KeyCode::Char('f') => toggle(app, |c| {
                c.favorite = !c.favorite;
                format!(
                    "{} {} favorites.",
                    c.name,
                    if c.favorite {
                        "added to"
                    } else {
                        "removed from"
                    }
                )
            }),
            KeyCode::Char('a') => toggle(app, |c| {
                c.agent_allowed = !c.agent_allowed;
                format!(
                    "AI agent access to {} is now {}.",
                    c.name,
                    if c.agent_allowed { "ON" } else { "off" }
                )
            }),
            KeyCode::Char('d') => {
                if let Some(c) = app.selected() {
                    app.status = format!("Delete {}? y/n", c.name);
                    app.mode = Mode::ConfirmDelete(c.name);
                }
            }
            _ => {}
        },
    }
    Action::None
}

fn toggle(app: &mut App, f: impl FnOnce(&mut Connection) -> String) {
    let Some(sel) = app.selected() else { return };
    let mut msg = format!("{} no longer exists.", sel.name);
    app.status = match app.edit_store(|s| s.get_mut(&sel.name).map(|c| msg = f(c))) {
        Ok(()) => msg,
        Err(e) => format!("Could not save: {e:#}"),
    };
}

fn draw(f: &mut ratatui::Frame, app: &mut App) {
    let [header, body, search, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(5),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(f.area());

    f.render_widget(
        Paragraph::new(format!(
            " TermiRustin  ·  {} connections",
            app.store.connections.len()
        ))
        .style(
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        header,
    );

    let [list_area, detail_area] =
        Layout::horizontal([Constraint::Percentage(55), Constraint::Percentage(45)]).areas(body);
    let visible = app.visible();
    let items: Vec<ListItem> = visible
        .iter()
        .map(|c| {
            let star = if c.favorite { "★ " } else { "  " };
            let group = c
                .group
                .as_deref()
                .map(|g| format!("[{g}] "))
                .unwrap_or_default();
            ListItem::new(Line::from(vec![
                Span::styled(star, Style::default().fg(Color::Yellow)),
                Span::styled(group, Style::default().fg(Color::DarkGray)),
                Span::styled(
                    c.name.clone(),
                    Style::default().add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(c.destination(), Style::default().fg(Color::Gray)),
            ]))
        })
        .collect();
    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(if app.query.is_empty() {
                    " Connections ".to_string()
                } else {
                    format!(" Connections · filter: {} (Esc clears) ", app.query)
                }),
        )
        .highlight_style(Style::default().bg(Color::DarkGray))
        .highlight_symbol("› ");
    f.render_stateful_widget(list, list_area, &mut app.state);

    let detail = match app.selected() {
        Some(c) => {
            let mut lines = vec![
                kv("Host", &c.host),
                kv("Port", &c.port.to_string()),
                kv("User", &c.user),
                kv(
                    "Key",
                    &c.identity_file
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "agent / default keys".into()),
                ),
                kv("Jump", c.proxy_jump.as_deref().unwrap_or("—")),
                kv("Group", c.group.as_deref().unwrap_or("—")),
                kv(
                    "Tags",
                    &if c.tags.is_empty() {
                        "—".into()
                    } else {
                        c.tags.join(", ")
                    },
                ),
                Line::from(vec![
                    Span::styled(
                        format!("{:<8}", "Agents"),
                        Style::default().fg(Color::DarkGray),
                    ),
                    if c.agent_allowed {
                        Span::styled("allowed", Style::default().fg(Color::Yellow))
                    } else {
                        Span::raw("not allowed")
                    },
                ]),
            ];
            if let Some(n) = &c.notes {
                lines.push(Line::raw(""));
                lines.push(Line::raw(n.clone()));
            }
            lines
        }
        None => vec![Line::raw("Nothing selected.")],
    };
    f.render_widget(
        Paragraph::new(detail)
            .wrap(Wrap { trim: false })
            .block(Block::default().borders(Borders::ALL).title(" Details ")),
        detail_area,
    );

    let search_line = match app.mode {
        Mode::Search => Line::from(vec![
            Span::styled(" / ", Style::default().fg(Color::Yellow)),
            Span::raw(app.query.clone()),
            Span::raw("▏"),
        ]),
        _ => Line::from(Span::raw(format!(" {}", app.status))),
    };
    f.render_widget(Paragraph::new(search_line), search);
    f.render_widget(
        Paragraph::new(" ↑↓ move  Enter open in workspace  s plain shell  m monitor  / search  f favorite  a agent access  d delete  q quit").dim(),
        footer,
    );
}

fn kv(k: &str, v: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{k:<8}"), Style::default().fg(Color::DarkGray)),
        Span::raw(v.to_string()),
    ])
}
