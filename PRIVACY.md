# Privacy

TermiRustin — © 2026 Krisna Anggara ([@ptkrisnaanggara](https://github.com/ptkrisnaanggara)).
Last updated: 20 December 2026.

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
- network-check results (kept for 7 days).

**Passwords and 2FA codes are never stored.** SSH private keys stay in `~/.ssh` (or wherever
you keep them), and host keys you accept are added to `~/.ssh/known_hosts`, as with OpenSSH.
Your Claude API key is not stored by TermiRustin; it is read from
`ant auth login` or `ANTHROPIC_API_KEY`.

## What leaves your computer

Only when you use the feature:

| Feature | Goes to | What |
|---|---|---|
| SSH, terminal, files, monitor, Docker, audit | the servers you connect to | your commands, files and the read-only commands used for monitoring |
| AI assistant | Anthropic's Claude API, with your own access | your request and, for explanations, the visible terminal content |
| Network check | from your servers to the target you choose (default `1.1.1.1`) | ping and small test transfers |
| Sync | the folder you pick (e.g. Dropbox, iCloud Drive, Syncthing) | one file **encrypted with your passphrase** |
| Links in the About page | your web browser | — |

No usage data, crash reports or identifiers are sent to the author or to anyone else.

## Your control

Delete the data folders above to remove everything TermiRustin stored. Recordings can be
deleted individually; Agent Bridge approvals can be revoked at any time.

Questions: <https://github.com/ptkrisnaanggara/TermiRustin/issues>.
