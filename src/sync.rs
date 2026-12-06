//! Manual sync: full fetch on first run, then incremental by `updatedSince`.

use crate::backlog::{Client, Order, PAGE_SIZE};
use crate::config::Config;
use crate::db;
use anyhow::Result;
use std::path::Path;

pub enum SyncMsg {
    Progress { fetched: usize },
    Done(Result<usize, String>),
}

pub const LAST_UPDATED_KEY: &str = "last_updated";

/// Runs on a plain thread (blocking HTTP + SQLite); reports through `report`.
pub fn run(config: Config, db_path: &Path, report: impl Fn(SyncMsg)) {
    let result = sync(config, db_path, &report).map_err(|e| format!("{e:#}"));
    report(SyncMsg::Done(result));
}

fn sync(config: Config, db_path: &Path, report: &impl Fn(SyncMsg)) -> Result<usize> {
    let mut conn = db::open(db_path)?;
    // Data from a different space would mix in and confuse the cursor.
    db::ensure_space(&conn, &config.space, LAST_UPDATED_KEY)?;
    let client = Client::new(config)?;

    // `updatedSince` takes a date (yyyy-MM-dd, inclusive), so we re-fetch the
    // last day each time; upserts make that harmless.
    let since =
        db::get_meta(&conn, LAST_UPDATED_KEY)?.map(|ts| ts.chars().take(10).collect::<String>());
    let order = if since.is_some() {
        Order::UpdatedAsc
    } else {
        Order::CreatedAsc
    };

    let mut offset = 0;
    let mut max_updated = db::get_meta(&conn, LAST_UPDATED_KEY)?.unwrap_or_default();
    loop {
        let page = client.issues_page(offset, order, since.as_deref())?;
        let n = page.len();
        for issue in &page {
            if let Some(u) = &issue.updated
                && *u > max_updated
            {
                max_updated = u.clone();
            }
        }
        db::upsert_issues(&mut conn, &page)?;
        offset += n;
        report(SyncMsg::Progress { fetched: offset });
        if n < PAGE_SIZE {
            break;
        }
    }

    // Only mark progress once the whole sync has completed, so an interrupted
    // first sync simply restarts as a full sync.
    if !max_updated.is_empty() {
        db::set_meta(&conn, LAST_UPDATED_KEY, &max_updated)?;
    }
    Ok(offset)
}
