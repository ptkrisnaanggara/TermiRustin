//! Sends alerts to Telegram or a webhook (Slack, Discord, or anything that
//! takes JSON), only once the user has set one up.
//!
//! The bot token and the webhook's address let anyone post as the user, so
//! they are kept in the system's password store and never shown in errors.
//! Services without a password store give them in the environment.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::alerts::Event;
use crate::secrets;

pub const TOKEN_VAR: &str = "TERMIRUSTIN_TELEGRAM_TOKEN";
pub const CHAT_VAR: &str = "TERMIRUSTIN_TELEGRAM_CHAT";
pub const WEBHOOK_VAR: &str = "TERMIRUSTIN_WEBHOOK_URL";

const TELEGRAM: &str = "https://api.telegram.org";
/// Waits before trying again: the network may be what is failing.
const RETRIES: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(30)];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The desktop app checks servers with alerts for as long as it is open.
    pub background: bool,
    /// Where the Telegram bot writes to; None: Telegram is off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telegram_chat: Option<String>,
    pub webhook: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            background: true,
            telegram_chat: None,
            webhook: false,
        }
    }
}

fn settings_file() -> Result<PathBuf> {
    Ok(crate::paths::config_dir()?.join("notify.toml"))
}

pub fn load() -> Result<Settings> {
    let file = settings_file()?;
    match std::fs::read_to_string(&file) {
        Ok(text) => toml::from_str(&text).with_context(|| format!("parsing {}", file.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(e) => Err(e).with_context(|| format!("reading {}", file.display())),
    }
}

fn save(s: &Settings) -> Result<()> {
    let file = settings_file()?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = file.with_extension("toml.tmp");
    std::fs::write(&tmp, toml::to_string(s)?)?;
    std::fs::rename(&tmp, &file).with_context(|| format!("writing {}", file.display()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Telegram,
    Webhook,
}

impl Channel {
    fn account(self) -> &'static str {
        match self {
            Channel::Telegram => "alerts:telegram",
            Channel::Webhook => "alerts:webhook",
        }
    }
}

impl std::fmt::Display for Channel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Channel::Telegram => "Telegram",
            Channel::Webhook => "Webhook",
        })
    }
}

pub fn set_background(on: bool) -> Result<()> {
    let mut s = load()?;
    s.background = on;
    save(&s)
}

/// Without a token: keep the saved one and only change the chat.
pub fn set_telegram(token: Option<&str>, chat: &str) -> Result<()> {
    let chat = check_chat(chat)?;
    let account = Channel::Telegram.account();
    match token.map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => {
            secrets::set_named(account, check_token(t)?).with_context(|| no_store(TOKEN_VAR))?
        }
        None if secrets::get_named(account)?.is_none() => bail!("enter the bot's token"),
        None => {}
    }
    let mut s = load()?;
    s.telegram_chat = Some(chat.into());
    save(&s)
}

pub fn set_webhook(url: &str) -> Result<()> {
    let url = check_url(url)?;
    secrets::set_named(Channel::Webhook.account(), url.as_str())
        .with_context(|| no_store(WEBHOOK_VAR))?;
    let mut s = load()?;
    s.webhook = true;
    save(&s)
}

/// Stop using a channel and delete its secret.
pub fn turn_off(channel: Channel) -> Result<()> {
    let mut s = load()?;
    match channel {
        Channel::Telegram => s.telegram_chat = None,
        Channel::Webhook => s.webhook = false,
    }
    // First, so that nothing is sent any more even if the next step fails.
    save(&s)?;
    secrets::delete_named(channel.account())
        .context("it is off, but its secret could not be deleted from the password store")
}

fn no_store(var: &str) -> String {
    format!("not saved; without a password store, set {var} instead")
}

fn check_token(token: &str) -> Result<&str> {
    let ok = token.split_once(':').is_some_and(|(id, key)| {
        !id.is_empty()
            && id.bytes().all(|b| b.is_ascii_digit())
            && !key.is_empty()
            && key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    });
    if !ok {
        bail!("that is not a bot token; @BotFather gives one like 123456:ABC-def");
    }
    Ok(token)
}

fn check_chat(chat: &str) -> Result<&str> {
    let chat = chat.trim();
    let digits = chat.strip_prefix('-').unwrap_or(chat);
    let number = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    let channel = chat.len() > 1 && chat.starts_with('@') && !chat.contains(char::is_whitespace);
    if !number && !channel {
        bail!("the chat is a number like 123456789 or -100123456789, or a channel like @name");
    }
    Ok(chat)
}

fn check_url(url: &str) -> Result<Url> {
    // The address is a secret: not repeated in the message.
    let url = Url::parse(url.trim()).context("that is not a web address")?;
    if !matches!(url.scheme(), "https" | "http") {
        bail!("the address must start with https:// or http://");
    }
    Ok(url)
}

/// A channel that is set up, with its secret.
enum Target {
    Telegram { token: String, chat: String },
    Webhook(Url),
}

impl Target {
    fn channel(&self) -> Channel {
        match self {
            Target::Telegram { .. } => Channel::Telegram,
            Target::Webhook(_) => Channel::Webhook,
        }
    }
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn secret(channel: Channel, from_env: Option<String>) -> Result<String> {
    match from_env {
        Some(s) => Ok(s),
        None => secrets::get_named(channel.account())?
            .context("its secret is no longer in the password store; set it up again"),
    }
}

fn telegram_target(chat: Option<String>) -> Option<Result<Target>> {
    let chat = var(CHAT_VAR).or(chat)?;
    Some((|| {
        let token = secret(Channel::Telegram, var(TOKEN_VAR))?;
        Ok(Target::Telegram {
            token: check_token(token.trim())?.into(),
            chat: check_chat(&chat)?.into(),
        })
    })())
}

fn webhook_target(on: bool) -> Option<Result<Target>> {
    let url = var(WEBHOOK_VAR);
    if url.is_none() && !on {
        return None;
    }
    Some(secret(Channel::Webhook, url).and_then(|u| Ok(Target::Webhook(check_url(&u)?))))
}

/// The channels in use, from the settings or the environment.
pub fn active() -> Result<Vec<Channel>> {
    let s = load()?;
    let telegram = s.telegram_chat.is_some() || var(CHAT_VAR).is_some();
    let webhook = s.webhook || var(WEBHOOK_VAR).is_some();
    Ok([(telegram, Channel::Telegram), (webhook, Channel::Webhook)]
        .into_iter()
        .filter_map(|(on, c)| on.then_some(c))
        .collect())
}

/// What went wrong with one channel.
#[derive(Debug)]
pub struct Failure {
    pub channel: Channel,
    pub error: String,
}

/// Send to every channel in use, trying again when the network or the
/// service has a problem. Returns those that did not get it.
pub async fn send(event: &Event) -> Result<Vec<Failure>> {
    deliver(event, &RETRIES).await
}

/// Send a test message, once.
pub async fn test() -> Result<Vec<Failure>> {
    let event = Event {
        server: "Test".into(),
        text: "Alerts from TermiRustin arrive here.".into(),
        raised: false,
    };
    deliver(&event, &[]).await
}

async fn deliver(event: &Event, waits: &[Duration]) -> Result<Vec<Failure>> {
    // The password store may wait for the user to unlock it.
    let targets = tokio::task::spawn_blocking(|| {
        let s = load()?;
        anyhow::Ok([
            (Channel::Telegram, telegram_target(s.telegram_chat)),
            (Channel::Webhook, webhook_target(s.webhook)),
        ])
    })
    .await??;
    let mut failed = Vec::new();
    let mut jobs = tokio::task::JoinSet::new();
    for (channel, target) in targets {
        match target {
            None => {}
            Some(Err(e)) => failed.push(Failure {
                channel,
                error: format!("{e:#}"),
            }),
            Some(Ok(t)) => {
                let (event, waits) = (event.clone(), waits.to_vec());
                jobs.spawn(async move { post_retrying(&t, TELEGRAM, &event, &waits).await });
            }
        }
    }
    while let Some(done) = jobs.join_next().await {
        if let Err(f) = done? {
            failed.push(f);
        }
    }
    Ok(failed)
}

async fn post_retrying(
    target: &Target,
    telegram: &str,
    event: &Event,
    waits: &[Duration],
) -> std::result::Result<(), Failure> {
    let mut waits = waits.iter();
    loop {
        match post(target, telegram, event).await {
            Ok(()) => return Ok(()),
            Err((error, again)) => match waits.next().filter(|_| again) {
                Some(w) => tokio::time::sleep(*w).await,
                None => {
                    return Err(Failure {
                        channel: target.channel(),
                        error,
                    });
                }
            },
        }
    }
}

/// On failure: why, and whether trying again may help.
async fn post(
    target: &Target,
    telegram: &str,
    event: &Event,
) -> std::result::Result<(), (String, bool)> {
    let line = message(event);
    let (url, body) = match target {
        Target::Telegram { token, chat } => (
            format!("{telegram}/bot{token}/sendMessage"),
            json!({ "chat_id": chat, "text": line, "link_preview_options": { "is_disabled": true } }),
        ),
        Target::Webhook(url) => (url.to_string(), webhook_body(url, event, &line)),
    };
    // `without_url`: the address holds the secret.
    let fail = |e: reqwest::Error| (format!("{:#}", anyhow::Error::from(e.without_url())), true);
    let answer = reqwest::Client::builder()
        .user_agent("TermiRustin")
        .timeout(Duration::from_secs(15))
        // Only to the address the user gave.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(fail)?
        .post(url)
        .json(&body)
        .send()
        .await
        .map_err(fail)?;
    let status = answer.status();
    if status.is_success() {
        return Ok(());
    }
    let mut why = format!("it answered {status}");
    if matches!(target, Target::Telegram { .. })
        && let Ok(v) = answer.json::<Value>().await
        && let Some(d) = v["description"].as_str()
    {
        why = format!("{why}: {d}");
    }
    Err((why, status.is_server_error() || status.as_u16() == 429))
}

fn message(event: &Event) -> String {
    let sign = if event.raised { "⚠" } else { "✓" };
    // Parts of the text come from the server.
    let text: String = event
        .text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(1000)
        .collect();
    format!("{sign} {}: {text}", event.server)
}

/// Slack and Discord each want their own shape.
fn webhook_body(url: &Url, event: &Event, line: &str) -> Value {
    match url.host_str().unwrap_or_default() {
        "hooks.slack.com" => {
            let line = line
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            json!({ "text": line })
        }
        "discord.com" | "canary.discord.com" | "ptb.discord.com" | "discordapp.com" => {
            json!({ "content": line, "allowed_mentions": { "parse": [] } })
        }
        _ => json!({
            "text": line,
            "server": event.server,
            "alert": event.text,
            "raised": event.raised,
            "time": chrono::Utc::now().to_rfc3339(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn event() -> Event {
        Event {
            server: "web".into(),
            text: "Disk /<a>\n is at 93%".into(),
            raised: true,
        }
    }

    /// Answers one request per status; returns what was asked.
    async fn server(
        answers: Vec<(&'static str, &'static str)>,
    ) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let mut seen = Vec::new();
            for (status, body) in answers {
                let (mut s, _) = l.accept().await.unwrap();
                let mut data = Vec::new();
                loop {
                    let mut buf = [0; 4096];
                    let n = s.read(&mut buf).await.unwrap();
                    data.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&data).to_string();
                    let Some((head, rest)) = text.split_once("\r\n\r\n") else {
                        continue;
                    };
                    let length = head
                        .lines()
                        .filter_map(|l| l.split_once(": "))
                        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                        .map_or(0, |(_, v)| v.parse().unwrap());
                    if n == 0 || rest.len() >= length {
                        break;
                    }
                }
                let answer = format!(
                    "HTTP/1.1 {status}\r\nlocation: /elsewhere\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                s.write_all(answer.as_bytes()).await.unwrap();
                seen.push(String::from_utf8(data).unwrap());
            }
            seen
        });
        (base, task)
    }

    #[test]
    fn checks_what_is_entered() {
        assert!(check_token("123:AB-c_9").is_ok());
        for bad in ["", "123", "x:abc", "123:a/../b", "123:"] {
            assert!(check_token(bad).is_err(), "{bad}");
        }
        for ok in ["42", "-10042", "@mychannel"] {
            assert!(check_chat(ok).is_ok(), "{ok}");
        }
        for bad in ["", "-", "@", "me", "@a b"] {
            assert!(check_chat(bad).is_err(), "{bad}");
        }
        assert!(check_url("https://example.com/hook").is_ok());
        for bad in ["example.com/hook", "file:///etc/passwd", "ftp://x/y"] {
            let e = format!("{:#}", check_url(bad).unwrap_err());
            assert!(!e.contains(bad), "{e}");
        }
    }

    #[test]
    fn shapes() {
        let body = |url: &str| {
            let e = event();
            webhook_body(&Url::parse(url).unwrap(), &e, &message(&e))
        };
        assert_eq!(
            body("https://hooks.slack.com/services/x"),
            json!({ "text": "⚠ web: Disk /&lt;a&gt;  is at 93%" })
        );
        // The test versions of the app give addresses of their own.
        for host in ["discord.com", "canary.discord.com", "ptb.discord.com"] {
            assert_eq!(
                body(&format!("https://{host}/api/webhooks/x"))["content"],
                "⚠ web: Disk /<a>  is at 93%",
                "{host}"
            );
        }
        let other = body("http://10.0.0.1/hook");
        assert_eq!(other["server"], "web");
        assert_eq!(other["raised"], true);
    }

    #[test]
    fn settings_default_to_nothing_sent() {
        let s: Settings = toml::from_str("").unwrap();
        assert_eq!(s, Settings::default());
        assert!(s.background && !s.webhook && s.telegram_chat.is_none());
    }

    #[tokio::test]
    async fn telegram_tries_again_and_hides_the_token() {
        let t = Target::Telegram {
            token: "1:secret".into(),
            chat: "42".into(),
        };
        let wait = [Duration::ZERO; 2];
        let (base, seen) = server(vec![("502 Bad Gateway", ""), ("200 OK", "{}")]).await;
        post_retrying(&t, &base, &event(), &wait).await.unwrap();
        let seen = seen.await.unwrap();
        assert_eq!(seen.len(), 2);
        assert!(seen[1].starts_with("POST /bot1:secret/sendMessage "));
        assert!(seen[1].contains(r#""chat_id":"42""#));

        // Asking again does not help with a wrong chat.
        let no = r#"{"ok":false,"description":"Bad Request: chat not found"}"#;
        let (base, seen) = server(vec![("400 Bad Request", no)]).await;
        let e = post_retrying(&t, &base, &event(), &wait).await.unwrap_err();
        assert!(e.error.contains("chat not found"), "{}", e.error);
        assert_eq!(seen.await.unwrap().len(), 1);

        // Nobody listens there any more.
        let e = post_retrying(&t, &base, &event(), &wait).await.unwrap_err();
        assert!(!e.error.contains("secret"), "{}", e.error);
    }

    #[tokio::test]
    async fn webhook_follows_no_redirect() {
        let (base, seen) = server(vec![("307 Temporary Redirect", "")]).await;
        let t = Target::Webhook(Url::parse(&format!("{base}/hook")).unwrap());
        let e = post_retrying(&t, TELEGRAM, &event(), &[])
            .await
            .unwrap_err();
        assert!(e.error.contains("307"), "{}", e.error);
        assert_eq!(seen.await.unwrap().len(), 1);
    }
}
