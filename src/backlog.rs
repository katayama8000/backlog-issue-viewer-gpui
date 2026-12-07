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

/// Which issues to list, and in what order.
#[derive(Clone, Debug, PartialEq)]
pub enum Filter {
    /// Full sync: oldest created first, from this date (yyyy-MM-dd) if given.
    CreatedSince(Option<String>),
    /// Incremental sync: newest change first, changed on or after this date.
    UpdatedSince(String),
}

impl Filter {
    fn params(&self) -> Vec<(&'static str, String)> {
        match self {
            Filter::CreatedSince(since) => {
                let mut p = vec![
                    ("sort", "created".to_string()),
                    ("order", "asc".to_string()),
                ];
                if let Some(since) = since {
                    p.push(("createdSince", since.clone()));
                }
                p
            }
            // Newest change first: an issue edited during the sync moves to
            // the front, which only repeats an issue on the next page instead
            // of skipping one.
            Filter::UpdatedSince(since) => vec![
                ("sort", "updated".to_string()),
                ("order", "desc".to_string()),
                ("updatedSince", since.clone()),
            ],
        }
    }
}

/// The user stopped the sync.
#[derive(Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("sync stopped")
    }
}

impl std::error::Error for Cancelled {}

/// Called once a second while waiting for the rate limit, with the seconds
/// left; returns false to stop waiting (the call then fails with `Cancelled`).
pub type OnWait<'a> = &'a dyn Fn(u64) -> bool;

/// Where sync gets issues from. `Client` talks to Backlog; tests use a fake.
pub trait Source {
    /// How many issues match, for progress.
    fn count(&self, filter: &Filter, on_wait: OnWait) -> Result<usize>;
    /// One page of up to `PAGE_SIZE` issues, in the filter's order.
    fn page(&self, filter: &Filter, offset: usize, on_wait: OnWait) -> Result<Vec<Issue>>;
}

pub struct Client {
    http: reqwest::blocking::Client,
    config: Config,
    /// No requests left until then (Unix seconds): wait before the next one.
    not_before: std::cell::Cell<Option<u64>>,
}

pub const PAGE_SIZE: usize = 100;

/// Give up after this many rate-limited answers in a row.
const MAX_RATE_LIMITED: u32 = 10;

#[derive(Deserialize)]
struct Count {
    count: usize,
}

impl Client {
    pub fn new(config: Config) -> Result<Self> {
        let http = reqwest::blocking::Client::builder()
            .user_agent("backlog-issue-viewer-gpui")
            .timeout(Duration::from_secs(60))
            // The API key is in the query string: never forward it to another host.
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            http,
            config,
            not_before: Default::default(),
        })
    }

    /// GET an API path, waiting out Backlog's rate limit. `on_wait` is told
    /// the seconds left, once a second, while waiting.
    fn get<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        params: Vec<(&'static str, String)>,
        on_wait: OnWait,
    ) -> Result<T> {
        let url = format!("https://{}/api/v2/{path}", self.config.space);
        let mut query = vec![("apiKey", self.config.api_key.clone())];
        query.extend(params);

        let mut limited = 0;
        loop {
            if let Some(at) = self.not_before.take() {
                let now = now_secs();
                if at > now {
                    wait((at - now).min(600), on_wait)?;
                }
            }
            let resp = self
                .http
                .get(&url)
                .query(&query)
                .send()
                // reqwest errors print the URL, which holds the API key, and
                // the message is shown in the window.
                .map_err(reqwest::Error::without_url)
                .with_context(|| format!("requesting /api/v2/{path}"))?;
            let status = resp.status();
            let limit = RateLimit::from_headers(resp.headers());
            if status.as_u16() == 429 {
                limited += 1;
                if limited >= MAX_RATE_LIMITED {
                    bail!("Backlog kept refusing requests (rate limit); try again later");
                }
                wait(limit.wait_secs(now_secs()).unwrap_or(60), on_wait)?;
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
            let value = resp
                .json::<T>()
                .map_err(reqwest::Error::without_url)
                .with_context(|| format!("decoding /api/v2/{path}"))?;
            // Out of requests: wait for the reset before the next request,
            // rather than being refused. Not now: this may be the last one.
            if limit.remaining == Some(0) {
                self.not_before.set(limit.reset);
            }
            return Ok(value);
        }
    }
}

impl Source for Client {
    fn count(&self, filter: &Filter, on_wait: OnWait) -> Result<usize> {
        // The count endpoint takes the same filters, but not sorting.
        let params = filter
            .params()
            .into_iter()
            .filter(|(k, _)| *k != "sort" && *k != "order")
            .collect();
        Ok(self.get::<Count>("issues/count", params, on_wait)?.count)
    }

    /// Fetch one page of issues across every project the API key can see.
    fn page(&self, filter: &Filter, offset: usize, on_wait: OnWait) -> Result<Vec<Issue>> {
        let mut params = filter.params();
        params.extend([
            ("count", PAGE_SIZE.to_string()),
            ("offset", offset.to_string()),
        ]);
        self.get("issues", params, on_wait)
    }
}

/// Backlog's `X-RateLimit-*` headers.
#[derive(Debug, Default, PartialEq)]
struct RateLimit {
    remaining: Option<u64>,
    /// When the limit resets, in Unix seconds.
    reset: Option<u64>,
}

impl RateLimit {
    fn from_headers(headers: &reqwest::header::HeaderMap) -> Self {
        let num = |name: &str| {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
        };
        Self {
            remaining: num("X-RateLimit-Remaining"),
            reset: num("X-RateLimit-Reset"),
        }
    }

    /// Seconds until the reset, at least 1 and at most 10 minutes.
    fn wait_secs(&self, now: u64) -> Option<u64> {
        self.reset
            .map(|reset| reset.saturating_sub(now).clamp(1, 600))
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn wait(secs: u64, on_wait: OnWait) -> Result<()> {
    for left in (1..=secs).rev() {
        if !on_wait(left) {
            return Err(Cancelled.into());
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    Ok(())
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
            .page(&Filter::CreatedSince(None), 0, &|_| true)
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("requesting /api/v2/issues"), "{msg}");
        assert!(!msg.contains("SECRET-KEY"), "{msg}");
    }

    #[test]
    fn rate_limit_headers() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("X-RateLimit-Remaining", "0".parse().unwrap());
        headers.insert("X-RateLimit-Reset", "1000".parse().unwrap());
        let limit = RateLimit::from_headers(&headers);
        assert_eq!(limit.remaining, Some(0));
        assert_eq!(limit.wait_secs(970), Some(30));
        // Already reset, or a clock ahead of the server: wait a moment anyway.
        assert_eq!(limit.wait_secs(2000), Some(1));
        assert_eq!(RateLimit::default().wait_secs(0), None);
    }

    #[test]
    fn filter_params() {
        assert_eq!(
            Filter::CreatedSince(Some("2024-01-02".into())).params(),
            vec![
                ("sort", "created".to_string()),
                ("order", "asc".to_string()),
                ("createdSince", "2024-01-02".to_string())
            ]
        );
        assert_eq!(
            Filter::UpdatedSince("2024-01-02".into()).params(),
            vec![
                ("sort", "updated".to_string()),
                ("order", "desc".to_string()),
                ("updatedSince", "2024-01-02".to_string())
            ]
        );
    }
}
