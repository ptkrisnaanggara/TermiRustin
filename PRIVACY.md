# Privacy

TermiRustin — © 2026 Krisna Anggara ([@ptkrisnaanggara](https://github.com/ptkrisnaanggara)).
Last updated: 27 December 2026.

**Short version:** TermiRustin has no account, no telemetry, no analytics and no server of its
own. Everything stays on your computer unless you use a feature that, by its nature, talks to
another machine.

## What is stored, and where

All data is stored locally, in your user's data folders (`~/.config/termirustin` and
`~/.local/share/termirustin` on Linux, `~/Library/Application Support/dev.termirustin.termirustin`
on macOS, `%APPDATA%\termirustin\termirustin` on Windows; or `$TERMIRUSTIN_HOME` when set):

- connection profiles, groups, favourites, snippets and command history;
- Agent Bridge approvals and its activity log;
- session recordings (encrypted when a recording vault is set up);
- network-check results (kept for 7 days);
- CPU, memory and disk use of servers with alerts (kept for 7 days, deleted with the connection);
- which workspace tabs were open last, to reopen them;
- where alerts are sent (`notify.toml`): the Telegram chat, and whether a webhook is used.

**Login passwords are not stored unless you ask for it**, per connection
(`termirustin password NAME on`). They are then kept in your operating system's password store
(Keychain on macOS, Credential Manager on Windows, the Secret Service on Linux), never in
TermiRustin's own files and never in a sync file. The Agent Bridge does not use them.
`termirustin password NAME off`, or deleting the connection, deletes the password, unless another
connection with the same login still keeps it.

**The Telegram bot token and webhook address** you set up for alerts are kept in the same password
store. `termirustin alert notify off telegram` (or `webhook`) deletes them.

**2FA codes, key passphrases and sudo passwords are never stored.** SSH private keys stay in `~/.ssh` (or wherever
you keep them), and host keys you accept are added to `~/.ssh/known_hosts`, as with OpenSSH.
TermiRustin stores no AI credentials. Signing in to an AI provider runs that provider's own
tool (`claude auth login`, `codex login` or `ant auth login`), which keeps its credentials where
it always does; TermiRustin only records which provider you chose (`ai.toml`).

## What leaves your computer

Only when you use the feature:

| Feature | Goes to | What |
|---|---|---|
| SSH, terminal, files, monitor, Docker, audit | the servers you connect to | your commands, files and the read-only commands used for monitoring |
| AI assistant | the provider you signed in to (Anthropic through Claude Code or the Claude API, or OpenAI through Codex), under that provider's terms | your request and, for explanations, the visible terminal content |
| Network check | from your servers to the target you choose (default `1.1.1.1`) | ping and small test transfers |
| Alerts to Telegram or a webhook, only after you set one up | Telegram (`api.telegram.org`), or the address you gave (e.g. Slack, Discord) | the server's name and the warning's text, which can include its address and your user name there when it cannot be reached |
| Sync | the folder you pick (e.g. Dropbox, iCloud Drive, Syncthing) | one file **encrypted with your passphrase** |
| `termirustin update`, only when you run it | GitHub (`api.github.com`) | a request for the latest release, which shows GitHub your IP address and the name "TermiRustin" |
| Links in the About page | your web browser | — |

No usage data, crash reports or identifiers are sent to the author or to anyone else.

## Your control

Delete the data folders above to remove everything TermiRustin stored in files. Turn off saved
passwords (`termirustin password NAME off`) and alert channels (`termirustin alert notify off …`) first: they are in your system's password store. Recordings can be
deleted individually; Agent Bridge approvals can be revoked at any time.

Questions: <https://github.com/ptkrisnaanggara/TermiRustin/issues>.
