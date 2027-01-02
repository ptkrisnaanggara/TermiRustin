//! TermiRustin core: everything that does not depend on a user interface.
//!
//! The CLI/TUI binary and any future GUI front-end are built on top of this
//! crate, so the logic here stays free of terminal or window handling.

pub mod access;
pub mod agent_link;
pub mod agents;
pub mod ai;
pub mod alerts;
pub mod audit;
pub mod authlog;
pub mod crypto;
pub mod docker;
pub mod forward;
pub mod keys;
pub mod many;
pub mod metrics;
pub mod monitor;
pub mod netcheck;
pub mod notify;
pub mod paths;
pub mod profile;
pub mod providers;
pub mod recording;
pub mod secrets;
pub mod services;
pub mod sftp;
pub mod skills;
pub mod snippets;
pub mod ssh;
pub mod sshconfig;
pub mod sync;
pub mod traffic;
pub mod update;
pub mod zmodem;

pub use profile::{Connection, Store};
pub use ssh::{ExecOutput, HostKeyPolicy, Prompter, SshSession};
