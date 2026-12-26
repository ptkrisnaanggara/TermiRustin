//! Which AI agents the user approved for the Agent Bridge.
//!
//! Agents identify themselves by the name in their MCP `clientInfo`, so
//! approval is a guard against surprises, not authentication: any local
//! program could claim any name.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approved {
    pub name: String,
    pub approved_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub name: String,
    pub first_seen: String,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Registry {
    #[serde(default)]
    pub approved: Vec<Approved>,
    /// Agents that asked and were refused, so the user can approve them.
    #[serde(default)]
    pub pending: Vec<Pending>,
    #[serde(skip)]
    path: Option<PathBuf>,
}

impl Registry {
    pub fn load_default() -> Result<Self> {
        Self::load(&crate::paths::config_dir()?.join("agents.toml"))
    }

    pub fn load(path: &Path) -> Result<Self> {
        let mut r: Registry = if path.exists() {
            toml::from_str(&std::fs::read_to_string(path)?)
                .with_context(|| format!("parsing {}", path.display()))?
        } else {
            Registry::default()
        };
        r.path = Some(path.to_path_buf());
        Ok(r)
    }

    pub fn save(&self) -> Result<()> {
        let path = self.path.as_ref().context("no file path")?;
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(path, toml::to_string_pretty(self)?)?;
        Ok(())
    }

    pub fn is_approved(&self, name: &str) -> bool {
        self.approved.iter().any(|a| a.name == name)
    }

    pub fn approve(&mut self, name: &str) {
        self.pending.retain(|p| p.name != name);
        if !self.is_approved(name) {
            self.approved.push(Approved {
                name: name.into(),
                approved_at: chrono::Local::now().to_rfc3339(),
            });
        }
    }

    /// Withdraw an approval or turn down a pending request. Returns true if
    /// the agent was approved before.
    pub fn revoke(&mut self, name: &str) -> bool {
        self.pending.retain(|p| p.name != name);
        let before = self.approved.len();
        self.approved.retain(|a| a.name != name);
        before != self.approved.len()
    }

    /// Remember an agent that tried to connect without approval.
    pub fn note_pending(&mut self, name: &str) -> bool {
        if self.is_approved(name) || self.pending.iter().any(|p| p.name == name) {
            return false;
        }
        self.pending.push(Pending {
            name: name.into(),
            first_seen: chrono::Local::now().to_rfc3339(),
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approve_revoke() {
        let path = std::env::temp_dir().join(format!("trs-agents-{}.toml", std::process::id()));
        let mut r = Registry::load(&path).unwrap();
        assert!(r.note_pending("codex"));
        assert!(!r.note_pending("codex"));
        r.approve("codex");
        assert!(r.pending.is_empty());
        r.save().unwrap();
        let mut r = Registry::load(&path).unwrap();
        assert!(r.is_approved("codex"));
        assert!(r.revoke("codex"));
        assert!(!r.revoke("codex"));
        r.note_pending("other");
        r.revoke("other");
        assert!(r.pending.is_empty(), "denying clears the request");
        let _ = std::fs::remove_file(path);
    }
}
