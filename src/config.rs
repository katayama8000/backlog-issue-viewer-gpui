//! Configuration: Backlog space host and API key.
//!
//! Read from environment variables first (`BACKLOG_SPACE`, `BACKLOG_API_KEY`),
//! then from `~/.config/backlog-issue-viewer/config.toml`:
//!
//! ```toml
//! space = "example.backlog.com"
//! api_key = "xxxx"
//! ```

use anyhow::{Context as _, Result, bail};
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Clone, Debug, Deserialize)]
pub struct Config {
    /// Space host, e.g. `example.backlog.com` or `example.backlog.jp`.
    pub space: String,
    pub api_key: String,
}

impl Config {
    pub fn load() -> Result<Self> {
        let env_space = std::env::var("BACKLOG_SPACE").ok();
        let env_key = std::env::var("BACKLOG_API_KEY").ok();
        if let (Some(space), Some(api_key)) = (env_space.clone(), env_key.clone()) {
            return Ok(Self::normalized(space, api_key));
        }

        let path = config_dir().join("config.toml");
        if !path.exists() {
            bail!(
                "Not configured. Set BACKLOG_SPACE and BACKLOG_API_KEY, or create {}",
                path.display()
            );
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let file: Config =
            toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        Ok(Self::normalized(
            env_space.unwrap_or(file.space),
            env_key.unwrap_or(file.api_key),
        ))
    }

    fn normalized(space: String, api_key: String) -> Self {
        let space = space
            .trim()
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_end_matches('/')
            .to_string();
        Self {
            space,
            api_key: api_key.trim().to_string(),
        }
    }

    pub fn issue_url(&self, issue_key: &str) -> String {
        format!("https://{}/view/{}", self.space, issue_key)
    }
}

pub fn config_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".config")
        .join("backlog-issue-viewer")
}

pub fn data_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("backlog-issue-viewer")
}
