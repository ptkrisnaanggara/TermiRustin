//! AI providers: status, choice, and sign-in through each provider's own tool.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;
use tauri::{AppHandle, Emitter};
use termirustin_core::providers;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::ChildStdin;
use tokio::sync::{Mutex, oneshot};

use crate::term::{R, err};

#[derive(Serialize)]
pub struct Overview {
    /// `auto` or a provider id.
    chosen: String,
    /// The provider the assistant would use now, if any.
    active: Option<&'static str>,
    providers: Vec<providers::Status>,
}

#[tauri::command]
pub async fn providers_overview() -> R<Overview> {
    tauri::async_runtime::spawn_blocking(|| {
        let list = providers::status_all();
        let chosen = providers::load_settings().provider;
        let active = if chosen == "auto" {
            // Same order as providers::resolve, from the statuses just read.
            let api = list.iter().find(|s| s.id == "claude-api" && s.signed_in);
            api.or_else(|| list.iter().find(|s| s.id != "claude-api" && s.signed_in))
                .map(|s| s.id)
        } else {
            providers::find(&chosen).ok().map(|p| p.id)
        };
        Overview {
            chosen,
            active,
            providers: list,
        }
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn provider_use(id: String) -> R<()> {
    providers::set_provider(&id).map_err(err)
}

#[tauri::command]
pub async fn provider_logout(id: String) -> R<String> {
    tauri::async_runtime::spawn_blocking(move || providers::logout(&id))
        .await
        .map_err(|e| e.to_string())?
        .map_err(err)
}

struct Run {
    id: u64,
    stdin: Option<ChildStdin>,
    stop: Option<oneshot::Sender<()>>,
}

fn current() -> &'static Mutex<Option<Run>> {
    static RUN: OnceLock<Mutex<Option<Run>>> = OnceLock::new();
    RUN.get_or_init(|| Mutex::new(None))
}

#[derive(Clone, Serialize)]
struct LoginEvent {
    run: u64,
    /// "out" with `text`, or "exit" with `ok`.
    kind: &'static str,
    text: String,
    ok: bool,
}

/// Start a provider's sign-in. Its output arrives as `provider-login` events;
/// a code it asks for goes back with `provider_login_input`.
#[tauri::command]
pub async fn provider_login_start(app: AppHandle, id: String, device: bool) -> R<u64> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let mut cmd = providers::login_command(&id, device).map_err(err)?;
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut slot = current().lock().await;
    if let Some(old) = slot.take()
        && let Some(stop) = old.stop
    {
        let _ = stop.send(());
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not start sign-in: {e}"))?;
    let run = NEXT.fetch_add(1, Ordering::Relaxed);
    let (stop_tx, stop_rx) = oneshot::channel();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    *slot = Some(Run {
        id: run,
        stdin: child.stdin.take(),
        stop: Some(stop_tx),
    });
    drop(slot);

    let emit = move |app: &AppHandle, kind: &'static str, text: String, ok: bool| {
        let _ = app.emit(
            "provider-login",
            LoginEvent {
                run,
                kind,
                text,
                ok,
            },
        );
    };
    if let Some(out) = stdout {
        tauri::async_runtime::spawn(pump(out, app.clone(), emit));
    }
    if let Some(errs) = stderr {
        tauri::async_runtime::spawn(pump(errs, app.clone(), emit));
    }
    tauri::async_runtime::spawn(async move {
        let ok = tokio::select! {
            status = child.wait() => status.map(|s| s.success()).unwrap_or(false),
            _ = stop_rx => {
                let _ = child.kill().await;
                false
            }
        };
        let mut slot = current().lock().await;
        if slot.as_ref().is_some_and(|r| r.id == run) {
            *slot = None;
        }
        drop(slot);
        // Let the readers deliver the last lines first.
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        emit(&app, "exit", String::new(), ok);
    });
    Ok(run)
}

async fn pump<P: tokio::io::AsyncRead + Unpin>(
    mut pipe: P,
    app: AppHandle,
    emit: impl Fn(&AppHandle, &'static str, String, bool),
) {
    let mut buf = [0u8; 4096];
    while let Ok(n) = pipe.read(&mut buf).await {
        if n == 0 {
            break;
        }
        emit(
            &app,
            "out",
            String::from_utf8_lossy(&buf[..n]).into(),
            false,
        );
    }
}

/// Send a pasted code (or any line) to the running sign-in.
#[tauri::command]
pub async fn provider_login_input(run: u64, text: String) -> R<()> {
    let mut slot = current().lock().await;
    let r = slot
        .as_mut()
        .filter(|r| r.id == run)
        .ok_or("this sign-in has ended")?;
    let stdin = r.stdin.as_mut().ok_or("this sign-in does not take input")?;
    stdin
        .write_all(format!("{}\n", text.trim()).as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    stdin.flush().await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn provider_login_cancel(run: u64) -> R<()> {
    let mut slot = current().lock().await;
    if let Some(r) = slot.as_mut().filter(|r| r.id == run)
        && let Some(stop) = r.stop.take()
    {
        let _ = stop.send(());
    }
    Ok(())
}
