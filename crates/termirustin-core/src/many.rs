//! One command on many servers at once, with the output as it arrives.

use std::future::Future;
use std::sync::Arc;

use anyhow::Result;
use serde::Serialize;
use tokio::sync::{Mutex, Semaphore};
use tokio::task::JoinSet;

use crate::SshSession;

/// How many servers work at the same time.
const PARALLEL: usize = 8;
/// What is passed on of one server's output; the rest is dropped, so a
/// command that never stops printing cannot fill the memory.
const MAX_OUTPUT: usize = 256 * 1024;
/// A line longer than this is passed on in pieces.
const MAX_LINE: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Progress {
    /// Its turn has come.
    Started,
    /// Logging in needs an answer from the user.
    Asking,
    Output {
        text: String,
    },
    /// The last one for a server. Neither: it ended without an exit status.
    Done {
        code: Option<u32>,
        error: Option<String>,
    },
}

/// Run `command` on every server in `names` and `tell` how it goes.
///
/// `open(name, ask)` gives the connection to a server. It is first called
/// with `ask` false and returns None if it would have to ask the user
/// something; then it is called with `ask` true, for one server at a time and
/// without holding up the others. Dropping the future stops the commands.
pub async fn run<O, F>(
    names: Vec<String>,
    command: &str,
    open: O,
    tell: impl Fn(&str, Progress) + Send + Sync + 'static,
) where
    O: Fn(String, bool) -> F + Send + Sync + 'static,
    F: Future<Output = Result<Option<Arc<SshSession>>>> + Send + 'static,
{
    let shared = Arc::new((open, tell, Semaphore::new(PARALLEL), Mutex::new(())));
    let command: Arc<str> = command.into();
    let mut jobs = JoinSet::new();
    for name in names {
        let (shared, command) = (shared.clone(), command.clone());
        jobs.spawn(async move {
            let (open, tell, turns, asking) = &*shared;
            let mut turn = turns.acquire().await;
            tell(&name, Progress::Started);
            let mut session = open(name.clone(), false).await;
            if let Ok(None) = session {
                drop(turn);
                tell(&name, Progress::Asking);
                {
                    let _one_at_a_time = asking.lock().await;
                    session = open(name.clone(), true).await;
                }
                turn = turns.acquire().await;
                tell(&name, Progress::Started);
            }
            let result = match session {
                Ok(Some(s)) => {
                    let text = |text| tell(&name, Progress::Output { text });
                    stream(&s, &command, text).await
                }
                Ok(None) => Err(anyhow::anyhow!("could not log in")),
                Err(e) => Err(e),
            };
            drop(turn);
            let (code, error) = match result {
                Ok(code) => (code, None),
                Err(e) => (None, Some(format!("{e:#}"))),
            };
            tell(&name, Progress::Done { code, error });
        });
    }
    while jobs.join_next().await.is_some() {}
}

async fn stream(
    session: &SshSession,
    command: &str,
    mut text: impl FnMut(String),
) -> Result<Option<u32>> {
    let mut lines = Lines::default();
    let code = session
        .exec_stream(command, |data, stderr| {
            lines.push(data, stderr).map(&mut text);
            Ok(())
        })
        .await;
    // Also when the connection was lost: it may say why.
    lines.finish().map(&mut text);
    code
}

/// Cuts output into whole lines: a character may arrive in two pieces, and
/// stdout and stderr must not meet in the middle of a line.
#[derive(Default)]
struct Lines {
    rest: [Vec<u8>; 2],
    passed: usize,
}

impl Lines {
    fn push(&mut self, data: &[u8], stderr: bool) -> Option<String> {
        if self.passed >= MAX_OUTPUT {
            return None;
        }
        let rest = &mut self.rest[stderr as usize];
        rest.extend_from_slice(data);
        let end = match rest.iter().rposition(|b| *b == b'\n') {
            Some(i) => i + 1,
            None if rest.len() > MAX_LINE => whole_chars(rest),
            None => return None,
        };
        let ready: Vec<u8> = rest.drain(..end).collect();
        Some(self.pass(ready))
    }

    fn pass(&mut self, mut ready: Vec<u8>) -> String {
        let room = MAX_OUTPUT - self.passed;
        self.passed += ready.len();
        if ready.len() < room {
            return String::from_utf8_lossy(&ready).into_owned();
        }
        ready.truncate(room);
        ready.truncate(whole_chars(&ready));
        format!(
            "{}\n[There is more output; it is not shown.]\n",
            String::from_utf8_lossy(&ready)
        )
    }

    /// What did not end with a newline.
    fn finish(mut self) -> Option<String> {
        let rest = std::mem::take(&mut self.rest).concat();
        (!rest.is_empty() && self.passed < MAX_OUTPUT).then(|| self.pass(rest))
    }
}

/// How much of `bytes` to take so that no character is cut at the end.
fn whole_chars(bytes: &[u8]) -> usize {
    match std::str::from_utf8(bytes) {
        Err(e) if e.error_len().is_none() => e.valid_up_to(),
        _ => bytes.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passes_whole_lines() {
        let mut l = Lines::default();
        let e = "é\n".as_bytes();
        assert_eq!(l.push(&e[..1], false), None);
        assert_eq!(l.push(b"warning\nhalf", true).unwrap(), "warning\n");
        assert_eq!(l.push(&e[1..], false).unwrap(), "é\n");
        assert_eq!(l.finish().unwrap(), "half");
        assert_eq!(Lines::default().finish(), None);
    }

    #[test]
    fn limits_what_is_passed_on() {
        let mut l = Lines::default();
        let mut long = vec![b'x'; MAX_LINE];
        long.extend_from_slice(&"é".as_bytes()[..1]);
        let piece = l.push(&long, false).unwrap();
        assert_eq!(piece.len(), MAX_LINE, "the half character waits");
        let (mut total, mut marks) = (0, 0);
        for _ in 0..100 {
            if let Some(t) = l.push(&[b'y'; MAX_LINE + 1], true) {
                total += t.len();
                marks += t.matches("not shown").count();
            }
        }
        assert!(total <= MAX_OUTPUT + 100, "{total}");
        assert_eq!(marks, 1);
        assert_eq!(l.finish(), None);
    }

    #[tokio::test]
    async fn asks_one_at_a_time_and_reports_every_server() {
        let told = Arc::new(std::sync::Mutex::new(Vec::new()));
        let asking = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let names: Vec<String> = (0..20).map(|i| format!("s{i}")).collect();
        let open = move |name: String, ask: bool| {
            let asking = asking.clone();
            async move {
                use std::sync::atomic::Ordering::SeqCst;
                if name == "s0" {
                    anyhow::bail!("no route to host");
                }
                if ask {
                    assert_eq!(asking.fetch_add(1, SeqCst), 0);
                    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                    asking.fetch_sub(1, SeqCst);
                }
                Ok(None)
            }
        };
        let log = told.clone();
        run(names.clone(), "true", open, move |name, p| {
            log.lock().unwrap().push((name.to_string(), p));
        })
        .await;
        let told = told.lock().unwrap();
        for name in &names {
            let mine: Vec<_> = told.iter().filter(|(n, _)| n == name).collect();
            let why = if name == "s0" {
                "no route to host"
            } else {
                "could not log in"
            };
            assert_eq!(mine.len(), if name == "s0" { 2 } else { 4 }, "{mine:?}");
            let last = Progress::Done {
                code: None,
                error: Some(why.into()),
            };
            assert_eq!(mine.last().unwrap().1, last);
        }
    }
}
