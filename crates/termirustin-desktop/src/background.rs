//! Checks the servers that have alerts for as long as the app is open,
//! whatever it shows, and passes on what it finds.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tauri::async_runtime::{JoinHandle, spawn};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_notification::NotificationExt;

use termirustin_core::alerts::{self, Event};
use termirustin_core::forward::{self, Connector};
use termirustin_core::metrics;
use termirustin_core::notify::{self, Channel};
use termirustin_core::{Connection, Store};

use crate::term::{AppState, R, err, open_session};

/// Between two checks of a server.
const EVERY: Duration = Duration::from_secs(60);
/// How soon changes made by the command-line tool are noticed.
const RELOAD: Duration = Duration::from_secs(15);

pub fn enabled() -> bool {
    notify::load().unwrap_or_default().background
}

/// The same server, login and limits: its check can go on.
fn same(a: &Connection, b: &Connection) -> bool {
    a.destination() == b.destination()
        && a.identity_file == b.identity_file
        && a.proxy_jump == b.proxy_jump
        && a.save_password == b.save_password
        && a.alerts == b.alerts
}

pub fn start(app: AppHandle) {
    spawn(async move {
        let mut running: HashMap<String, (Connection, JoinHandle<()>)> = HashMap::new();
        loop {
            // A file that cannot be read right now changes nothing.
            if let Ok(store) = Store::load_default() {
                let on = enabled();
                running.retain(|name, (was, task)| {
                    let keep = on && store.get(name).is_some_and(|c| same(was, c));
                    if !keep {
                        task.abort();
                    }
                    keep
                });
                for c in store.search("") {
                    if on && c.alerts.is_some() && !running.contains_key(&c.name) {
                        let task = spawn(watch(app.clone(), c.clone()));
                        running.insert(c.name.clone(), (c.clone(), task));
                    }
                }
            }
            let state = app.state::<AppState>();
            let _ = tokio::time::timeout(RELOAD, state.alerts_changed.notified()).await;
        }
    });
}

async fn watch(app: AppHandle, conn: Connection) {
    let name = conn.name.clone();
    let limits = conn.alerts.clone().unwrap_or_default();
    // Over the connection the user has open, else one of its own, for which
    // nothing is ever asked.
    let own = forward::connector(conn, Default::default(), None);
    let connect: Connector = {
        let (app, name) = (app.clone(), name.clone());
        Arc::new(move || {
            let (app, name, own) = (app.clone(), name.clone(), own.clone());
            Box::pin(async move {
                let open = open_session(&app.state::<AppState>(), &name).await;
                match open {
                    Ok(Some(s)) if !s.is_closed() => Ok(s),
                    _ => own().await,
                }
            })
        })
    };
    loop {
        let keep = metrics::Store::default_location().ok();
        alerts::watch(&name, &limits, connect.clone(), EVERY, keep, |e| {
            tell(&app, e);
            std::future::ready(())
        })
        .await;
        // The login was refused: wait until the user has logged in.
        loop {
            tokio::time::sleep(RELOAD).await;
            let open = open_session(&app.state::<AppState>(), &name).await;
            if matches!(open, Ok(Some(s)) if !s.is_closed()) {
                break;
            }
        }
    }
}

fn tell(app: &AppHandle, event: Event) {
    let _ = app.emit("alert", &event);
    let seen = app
        .get_webview_window("main")
        .is_some_and(|w| w.is_focused().unwrap_or(false));
    if !seen {
        let shown = app
            .notification()
            .builder()
            .title(&event.server)
            .body(&event.text)
            .show();
        if let Err(e) = shown {
            eprintln!("could not show a notification: {e}");
        }
    }
    let app = app.clone();
    spawn(async move {
        let problem = match notify::send(&event).await {
            Ok(failed) if failed.is_empty() => return,
            Ok(failed) => describe(&failed),
            Err(e) => err(e),
        };
        let _ = app.emit("notice", format!("The alert could not be sent. {problem}"));
    });
}

fn describe(failed: &[notify::Failure]) -> String {
    let parts: Vec<_> = failed
        .iter()
        .map(|f| format!("{}: {}", f.channel, f.error))
        .collect();
    parts.join("; ")
}

// ---------- settings ----------

#[derive(Serialize)]
pub struct NotifyView {
    background: bool,
    telegram_chat: Option<String>,
    telegram: bool,
    webhook: bool,
}

/// Never returns the secrets themselves.
#[tauri::command]
pub fn notify_settings() -> R<NotifyView> {
    let s = notify::load().map_err(err)?;
    let on = notify::active().map_err(err)?;
    Ok(NotifyView {
        background: s.background,
        telegram_chat: s.telegram_chat,
        telegram: on.contains(&Channel::Telegram),
        webhook: on.contains(&Channel::Webhook),
    })
}

#[tauri::command]
pub fn notify_background(state: State<'_, AppState>, on: bool) -> R<()> {
    notify::set_background(on).map_err(err)?;
    state.alerts_changed.notify_one();
    Ok(())
}

#[tauri::command(async)] // the password store may ask the user something
pub fn notify_telegram(token: Option<String>, chat: String) -> R<()> {
    notify::set_telegram(token.as_deref(), &chat).map_err(err)
}

#[tauri::command(async)]
pub fn notify_webhook(url: String) -> R<()> {
    notify::set_webhook(&url).map_err(err)
}

#[tauri::command(async)]
pub fn notify_off(channel: Channel) -> R<()> {
    notify::turn_off(channel).map_err(err)
}

#[tauri::command]
pub async fn notify_test() -> R<()> {
    let failed = notify::test().await.map_err(err)?;
    if failed.is_empty() {
        Ok(())
    } else {
        Err(describe(&failed))
    }
}
