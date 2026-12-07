//! Minimal client for the Backlog REST API v2 (issues endpoint only).

use crate::config::Config;
use anyhow::{Context as _, Result, bail};
use serde::Deserialize;
use std::time::Duration;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Issue {
    pub id: i64,
    pub issue_key: String,
    pub summary: String,
    pub description: Option<String>,
    pub issue_type: Option<Named>,
    pub status: Option<Named>,
    pub priority: Option<Named>,
    pub assignee: Option<Named>,
    pub created_user: Option<Named>,
    pub created: Option<String>,
    pub updated: Option<String>,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}

#[derive(Debug, Deserialize)]
pub struct Named {
    pub name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub id: i64,
    pub name: String,
    pub size: Option<i64>,
    pub created_user: Option<Named>,
    pub created: Option<String>,
}

#[derive(Clone, Copy)]
pub enum Order {
    /// Full sync: stable ordering by creation.
    CreatedAsc,
    /// Incremental sync: oldest change first.
    UpdatedAsc,
}

pub struct Client {
    http: reqwest::blocking::Client,
    config: Config,
}

pub const PAGE_SIZE: usize = 100;

impl Client {
    pub fn new(config: Config) -> Result<Self> {
        let http = reqwest::blocking::Client::builder()
            .user_agent("backlog-issue-viewer-gpui")
            .timeout(Duration::from_secs(60))
            // The API key is in the query string: never forward it to another host.
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self { http, config })
    }

    /// Fetch one page of issues across every project the API key can see.
    pub fn issues_page(
        &self,
        offset: usize,
        order: Order,
        updated_since: Option<&str>,
    ) -> Result<Vec<Issue>> {
        let url = format!("https://{}/api/v2/issues", self.config.space);
        let sort = match order {
            Order::CreatedAsc => "created",
            Order::UpdatedAsc => "updated",
        };
        let mut query: Vec<(&str, String)> = vec![
            ("apiKey", self.config.api_key.clone()),
            ("count", PAGE_SIZE.to_string()),
            ("offset", offset.to_string()),
            ("sort", sort.to_string()),
            ("order", "asc".to_string()),
        ];
        if let Some(since) = updated_since {
            query.push(("updatedSince", since.to_string()));
        }

        // Retry on rate limiting (429) using the reset header when present.
        for attempt in 0..5 {
            let resp = self
                .http
                .get(&url)
                .query(&query)
                .send()
                // reqwest errors print the URL, which holds the API key, and
                // the message is shown in the window.
                .map_err(reqwest::Error::without_url)
                .context("requesting /api/v2/issues")?;
            let status = resp.status();
            if status.as_u16() == 429 {
                let wait = resp
                    .headers()
                    .get("X-RateLimit-Reset")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<u64>().ok())
                    .map(|reset| {
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(0);
                        reset.saturating_sub(now).clamp(1, 120)
                    })
                    .unwrap_or(10 * (attempt + 1));
                std::thread::sleep(Duration::from_secs(wait));
                continue;
            }
            if status.is_redirection() {
                // Not followed: the API key would go along. Say where it points
                // so the space setting can be fixed.
                let target = resp
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| resp.url().join(v).ok())
                    .and_then(|u| u.host_str().map(str::to_string));
                match target {
                    Some(host) if host != self.config.space => bail!(
                        "{} redirects to {host}; if that is your space, update the space in Settings",
                        self.config.space
                    ),
                    _ => bail!("Backlog API returned {status} (redirects are not followed)"),
                }
            }
            if !status.is_success() {
                let body = resp.text().unwrap_or_default();
                bail!(
                    "Backlog API returned {status}: {}",
                    body.chars().take(300).collect::<String>()
                );
            }
            return resp
                .json::<Vec<Issue>>()
                .map_err(reqwest::Error::without_url)
                .context("decoding issues JSON");
        }
        bail!("rate limited too many times; try again later")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(space: &str) -> Client {
        Client::new(Config {
            space: space.into(),
            api_key: "SECRET-KEY".into(),
        })
        .unwrap()
    }

    #[test]
    fn errors_do_not_show_the_api_key() {
        // Nothing listens on port 1, so the request fails to connect.
        let err = client("127.0.0.1:1")
            .issues_page(0, Order::CreatedAsc, None)
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("requesting /api/v2/issues"), "{msg}");
        assert!(!msg.contains("SECRET-KEY"), "{msg}");
    }
}
