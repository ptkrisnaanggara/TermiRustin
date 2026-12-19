//! Terminal AI assistant (bring your own key).
//!
//! Requests go straight from this machine to the Claude API using the
//! credentials the official SDK finds (`ANTHROPIC_API_KEY`, or a profile
//! from `ant auth login`). Nothing passes through any TermiRustin server.
//!
//! The assistant only ever *suggests* commands; the caller decides whether to
//! run them, and the CLI always asks first.

use anthropic::Client;
use anthropic::types::beta::messages::{
    BetaContentBlock, BetaFallbacksParam, BetaMessageParam, BetaStopReason, MessageCreateParams,
};
use anyhow::{Context, Result, bail};

pub const DEFAULT_MODEL: &str = "claude-opus-5-5";

const SUGGEST_SYSTEM: &str = "You turn a plain-language request into one shell command for the \
described system. Reply with the command only, on a single line, with no explanation and no code \
fences. Prefer standard, widely available tools. If the request is destructive (deletes data, \
stops services, changes permissions broadly), still give the command but prefix it with \
`# DANGER: <short reason>` on its own first line. If it cannot be done with a shell command, \
reply with `# ` followed by a one-sentence reason.";

const EXPLAIN_SYSTEM: &str = "You are a concise Linux and SSH troubleshooting assistant inside a \
terminal. Explain what the given command or error output means, the most likely cause, and how to \
fix it. Use short paragraphs or bullet points suitable for a terminal, no tables, and put any \
command the user should run on its own line. Keep it under 200 words unless more is needed.";

/// What the assistant knows about where a command will run.
#[derive(Debug, Clone, Default)]
pub struct AiContext {
    /// e.g. "Ubuntu 24.04, bash" — free text.
    pub system: Option<String>,
    pub cwd: Option<String>,
}

pub struct Assistant {
    client: Client,
    model: String,
}

const NO_CREDENTIALS: &str =
    "no Claude API credentials found: run `ant auth login`, or set ANTHROPIC_API_KEY";

impl Assistant {
    /// Build a client from the environment. The model can be overridden with
    /// `TERMIRUSTIN_AI_MODEL`.
    pub fn from_env() -> Result<Self> {
        let client = Client::from_env().context(NO_CREDENTIALS)?;
        let model = std::env::var("TERMIRUSTIN_AI_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.into());
        Ok(Self { client, model })
    }

    /// Natural language → one shell command (not executed).
    pub async fn suggest_command(&self, request: &str, ctx: &AiContext) -> Result<String> {
        let mut prompt = String::new();
        if let Some(sys) = &ctx.system {
            prompt.push_str(&format!("System: {sys}\n"));
        }
        if let Some(cwd) = &ctx.cwd {
            prompt.push_str(&format!("Working directory: {cwd}\n"));
        }
        prompt.push_str(&format!("Request: {request}"));
        let reply = self.ask(SUGGEST_SYSTEM, &prompt).await?;
        Ok(clean_command(&reply))
    }

    /// Explain an error, a command, or a piece of output.
    pub async fn explain(&self, text: &str, ctx: &AiContext) -> Result<String> {
        let mut prompt = String::new();
        if let Some(sys) = &ctx.system {
            prompt.push_str(&format!("System: {sys}\n\n"));
        }
        prompt.push_str(text);
        self.ask(EXPLAIN_SYSTEM, &prompt).await
    }

    async fn ask(&self, system: &str, user: &str) -> Result<String> {
        // Server-side fallbacks: if a safety classifier declines on the main
        // model, the API retries on a fallback model instead of failing.
        let params =
            MessageCreateParams::new(self.model.as_str(), [BetaMessageParam::user(user)], 16000)
                .system(system)
                .add_beta("server-side-fallback-2026-07-01")
                .fallbacks(BetaFallbacksParam::Default);
        let message = self
            .client
            .beta()
            .messages()
            .create(params)
            .await
            .map_err(|e| {
                // The client is built lazily: missing credentials surface here.
                let text = e.to_string();
                if text.contains("no credential") {
                    anyhow::anyhow!(NO_CREDENTIALS)
                } else {
                    anyhow::Error::new(e)
                }
            })?;

        match message.stop_reason {
            Some(BetaStopReason::Refusal) => bail!("the model declined this request"),
            Some(BetaStopReason::MaxTokens) => bail!("the answer was cut off (max_tokens)"),
            _ => {}
        }
        // Keep only text produced after the last fallback marker, i.e. by the
        // model that actually answered.
        let mut text = String::new();
        for block in &message.content {
            match block {
                BetaContentBlock::Text(t) => text.push_str(&t.text),
                other if other.kind() == "fallback" => text.clear(),
                _ => {}
            }
        }
        Ok(text.trim().to_string())
    }
}

/// Strip code fences or a leading `$ ` the model might add anyway.
pub fn clean_command(reply: &str) -> String {
    let lines: Vec<&str> = reply
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim_start().starts_with("```"))
        .filter(|l| !l.trim().is_empty())
        .collect();
    lines
        .iter()
        .map(|l| l.strip_prefix("$ ").unwrap_or(l))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Whether a suggestion was flagged as destructive.
pub fn is_dangerous(cmd: &str) -> bool {
    cmd.lines().any(|l| l.trim_start().starts_with("# DANGER"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_fences() {
        assert_eq!(clean_command("```sh\n$ df -h /\n```"), "df -h /");
        assert_eq!(clean_command("ls -la"), "ls -la");
        let d = clean_command("# DANGER: deletes files\nrm -rf /tmp/x");
        assert!(is_dangerous(&d));
        assert!(!is_dangerous("ls"));
    }
}
