//! The About page: what the app is, who made it, its licenses, terms and
//! privacy notes. The texts are the repository's own files, built in.

use serde::Serialize;

pub const AUTHOR: &str = "Krisna Anggara";
pub const AUTHOR_HANDLE: &str = "ptkrisnaanggara";
pub const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");

#[derive(Serialize)]
pub struct About {
    version: &'static str,
    author: &'static str,
    handle: &'static str,
    repository: &'static str,
    license: &'static str,
    os: &'static str,
    arch: &'static str,
    docs: Vec<Doc>,
}

#[derive(Serialize)]
struct Doc {
    key: &'static str,
    title: &'static str,
    text: &'static str,
}

#[tauri::command]
pub fn about() -> About {
    About {
        version: env!("CARGO_PKG_VERSION"),
        author: AUTHOR,
        handle: AUTHOR_HANDLE,
        repository: REPOSITORY,
        license: env!("CARGO_PKG_LICENSE"),
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        docs: vec![
            Doc {
                key: "terms",
                title: "Terms of Use",
                text: include_str!("../../../TERMS.md"),
            },
            Doc {
                key: "privacy",
                title: "Privacy",
                text: include_str!("../../../PRIVACY.md"),
            },
            Doc {
                key: "mit",
                title: "MIT License",
                text: include_str!("../../../LICENSE-MIT"),
            },
            Doc {
                key: "apache",
                title: "Apache License 2.0",
                text: include_str!("../../../LICENSE-APACHE"),
            },
            Doc {
                key: "third-party",
                title: "Third-party licenses",
                text: include_str!("../../../THIRD_PARTY_LICENSES.md"),
            },
        ],
    }
}

/// Open a web link in the default browser. Only https links are accepted,
/// so the page cannot be used to launch local files or programs.
#[tauri::command]
pub fn open_link(url: String) -> Result<(), String> {
    if !is_web_link(&url) {
        return Err(format!("Not opening {url}: only https links are allowed."));
    }
    tauri_plugin_opener::open_url(url, None::<&str>).map_err(|e| e.to_string())
}

fn is_web_link(url: &str) -> bool {
    url.strip_prefix("https://").is_some_and(|rest| {
        !rest.is_empty()
            && !rest.starts_with('/')
            && !url.chars().any(|c| c.is_whitespace() || c.is_control())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_https_links_open() {
        assert!(is_web_link(
            "https://github.com/ptkrisnaanggara/TermiRustin"
        ));
        assert!(is_web_link("https://www.anthropic.com/legal"));
        assert!(!is_web_link("http://example.com"));
        assert!(!is_web_link("file:///etc/passwd"));
        assert!(!is_web_link("https:///etc/passwd"));
        assert!(!is_web_link("https://"));
        assert!(!is_web_link("https://a.com/x y"));
        assert!(!is_web_link("javascript:alert(1)"));
    }
}
