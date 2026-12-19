//! Asking the person at the keyboard for passwords and host-key decisions.

use std::io::{BufRead, Write};

use termirustin_core::Prompter;

pub struct TerminalPrompter;

impl Prompter for TerminalPrompter {
    fn secret(&self, prompt: &str) -> Option<String> {
        rpassword::prompt_password(prompt)
            .ok()
            .filter(|s| !s.is_empty())
    }

    fn text(&self, prompt: &str) -> Option<String> {
        eprint!("{prompt}");
        let _ = std::io::stderr().flush();
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line).ok()?;
        Some(line.trim_end_matches(['\r', '\n']).to_string())
    }

    fn message(&self, text: &str) {
        eprintln!("{text}");
    }

    fn confirm_host_key(&self, host: &str, port: u16, algorithm: &str, fingerprint: &str) -> bool {
        let target = if port == 22 {
            host.to_string()
        } else {
            format!("[{host}]:{port}")
        };
        eprintln!("The authenticity of host '{target}' can't be established.");
        eprintln!("{algorithm} key fingerprint is {fingerprint}.");
        confirm(
            "Are you sure you want to continue connecting (yes/no)? ",
            true,
        )
    }
}

/// Ask a yes/no question on stderr. With `strict`, only "yes" counts.
pub fn confirm(question: &str, strict: bool) -> bool {
    eprint!("{question}");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    if std::io::stdin().lock().read_line(&mut line).is_err() {
        return false;
    }
    let a = line.trim().to_lowercase();
    if strict {
        a == "yes"
    } else {
        a == "y" || a == "yes"
    }
}
