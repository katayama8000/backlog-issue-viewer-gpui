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
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Deserialize, Serialize)]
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

    pub fn normalized(space: String, api_key: String) -> Self {
        // Accept a pasted URL: drop the scheme and anything after the host.
        let space = space
            .trim()
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .split('/')
            .next()
            .unwrap_or_default()
            .to_string();
        Self {
            space,
            api_key: api_key.trim().to_string(),
        }
    }

    /// Problems that make this config unusable, for the Settings dialog.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.space.is_empty() {
            Err("Space is required")
        } else if !self.space.contains('.') {
            Err("Space must be a host name, e.g. example.backlog.com")
        } else if self.api_key.is_empty() {
            Err("API key is required")
        } else {
            Ok(())
        }
    }

    /// Write to the config file, replacing it. The file is owner-only (0600)
    /// from the moment it is created, since it holds the API key.
    pub fn save(&self) -> Result<PathBuf> {
        use std::io::Write as _;
        let dir = config_dir();
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("config.toml");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
            options.mode(0o600);
            // `mode` only applies to new files; tighten an existing one before writing.
            if path.exists() {
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
                    .with_context(|| format!("restricting permissions of {}", path.display()))?;
            }
        }
        let mut file = options
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        file.write_all(toml::to_string(self)?.as_bytes())
            .with_context(|| format!("writing {}", path.display()))?;
        Ok(path)
    }

    pub fn issue_url(&self, issue_key: &str) -> String {
        format!("https://{}/view/{}", self.space, issue_key)
    }
}

/// True when either environment variable is set; they take precedence over the file.
pub fn env_overrides() -> bool {
    std::env::var_os("BACKLOG_SPACE").is_some() || std::env::var_os("BACKLOG_API_KEY").is_some()
}

/// The user's explicit light/dark choice, stored next to the config.
/// `None` means follow the system appearance.
pub fn load_appearance() -> Option<bool> {
    match std::fs::read_to_string(config_dir().join("appearance"))
        .ok()?
        .trim()
    {
        "dark" => Some(true),
        "light" => Some(false),
        _ => None,
    }
}

pub fn save_appearance(dark: bool) -> Result<()> {
    let dir = config_dir();
    std::fs::create_dir_all(&dir)?;
    std::fs::write(
        dir.join("appearance"),
        if dark { "dark\n" } else { "light\n" },
    )?;
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_pasted_urls() {
        let c = Config::normalized(
            " https://example.backlog.com/projects/FOO ".into(),
            " k ".into(),
        );
        assert_eq!(c.space, "example.backlog.com");
        assert_eq!(c.api_key, "k");
        assert_eq!(
            c.issue_url("FOO-1"),
            "https://example.backlog.com/view/FOO-1"
        );
        assert!(c.validate().is_ok());
        assert!(
            Config::normalized("example".into(), "k".into())
                .validate()
                .is_err()
        );
        assert!(
            Config::normalized("example.backlog.com".into(), "".into())
                .validate()
                .is_err()
        );
    }
}
