//! Looks for a newer release on GitHub, only when asked to.

use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

const LATEST: &str = "https://api.github.com/repos/ptkrisnaanggara/TermiRustin/releases/latest";

#[derive(Debug, Clone, Serialize)]
pub struct Update {
    pub current: String,
    pub latest: String,
    pub newer: bool,
    pub url: String,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
}

pub async fn check() -> Result<Update> {
    let release: Release = reqwest::Client::builder()
        .user_agent("TermiRustin")
        .timeout(Duration::from_secs(15))
        .build()?
        .get(LATEST)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .context("asking GitHub for the latest release")?
        .json()
        .await
        .context("reading GitHub's answer")?;
    let current = env!("CARGO_PKG_VERSION");
    let latest = release.tag_name.trim_start_matches('v').to_string();
    Ok(Update {
        newer: is_newer(&latest, current),
        current: current.into(),
        latest,
        url: release.html_url,
    })
}

fn is_newer(a: &str, b: &str) -> bool {
    let numbers = |v: &str| -> Vec<u64> {
        v.split('.')
            .map(|p| p.split('-').next().unwrap_or("").parse().unwrap_or(0))
            .collect()
    };
    numbers(a) > numbers(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("1.0.0", "0.9.9"));
        assert!(!is_newer("0.2.2", "0.2.2"));
        assert!(!is_newer("0.2.1", "0.2.2"));
    }
}
