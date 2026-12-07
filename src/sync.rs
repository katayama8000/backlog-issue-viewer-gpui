//! Manual sync: full fetch on first run, then incremental by `updatedSince`.
//!
//! A full sync can take many requests and run into Backlog's rate limit. It
//! waits the limit out, and it saves its place after every page, so a sync
//! that fails or is quit part-way continues where it stopped next time.

use crate::backlog::{Cancelled, Client, Filter, PAGE_SIZE, Source};
use crate::config::Config;
use crate::db;
use anyhow::Result;
use rusqlite::Connection;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub enum SyncMsg {
    /// `total` is how many issues this sync will fetch, when known.
    Progress {
        fetched: usize,
        total: Option<usize>,
    },
    /// Waiting for Backlog's rate limit to reset; `seconds` left.
    Waiting {
        seconds: u64,
    },
    Done(Result<Outcome, String>),
}

#[derive(Debug, PartialEq)]
pub struct Outcome {
    /// Issues fetched by this run.
    pub fetched: usize,
    /// Stopped by the user before the end. What was fetched is kept, and the
    /// next sync continues from there.
    pub stopped: bool,
}

/// Pages overlap by this many issues, so an issue deleted during the sync
/// (which shifts the rest of the list up) does not make us skip another.
const OVERLAP: usize = 5;

/// Changes before this time are stored (the start of the day the last
/// completed sync began, as an `updated`-style timestamp).
pub const LAST_UPDATED_KEY: &str = "last_updated";
/// During a full sync: the `created` timestamp of the newest issue stored.
const FULL_SYNC_FROM_KEY: &str = "full_sync_from";
/// During a full sync: the day it began (yyyy-MM-dd, UTC).
const FULL_SYNC_STARTED_KEY: &str = "full_sync_started";

/// Runs on a plain thread (blocking HTTP + SQLite); reports through `report`.
/// Setting `stop` ends the sync after the current request.
pub fn run(config: Config, db_path: &Path, stop: Arc<AtomicBool>, report: impl Fn(SyncMsg)) {
    let result = (|| {
        let mut conn = db::open(db_path)?;
        // Data from a different space would mix in and confuse the cursor.
        db::ensure_space(&conn, &config.space)?;
        let client = Client::new(config)?;
        sync(&client, &mut conn, &today_utc(), &stop, &report)
    })()
    .map_err(|e| format!("{e:#}"));
    report(SyncMsg::Done(result));
}

/// `today` is the current UTC date (yyyy-MM-dd).
fn sync(
    source: &dyn Source,
    conn: &mut Connection,
    today: &str,
    stop: &AtomicBool,
    report: &dyn Fn(SyncMsg),
) -> Result<Outcome> {
    let last_updated = db::get_meta(conn, LAST_UPDATED_KEY)?;
    let resume_from = db::get_meta(conn, FULL_SYNC_FROM_KEY)?;
    let full = last_updated.is_none() || resume_from.is_some();

    // Backlog filters by whole days, in the space's time zone, so start a day
    // early; upserts make fetching an issue twice harmless.
    let filter = if full {
        if db::get_meta(conn, FULL_SYNC_STARTED_KEY)?.is_none() {
            db::set_meta(conn, FULL_SYNC_STARTED_KEY, today)?;
        }
        Filter::CreatedSince(resume_from.map(|ts| day_before(&ts)))
    } else {
        Filter::UpdatedSince(day_before(last_updated.as_deref().unwrap_or(today)))
    };

    let stopped = || stop.load(Ordering::Relaxed);
    let on_wait = |seconds| {
        report(SyncMsg::Waiting { seconds });
        !stopped()
    };
    let mut offset = 0;
    // Issues fetched so far (pages overlap, so this runs ahead of `offset`).
    let mut fetched = 0;
    // Saved progress is per page, so stopping between requests loses nothing.
    let stop_here = |fetched| {
        Ok(Outcome {
            fetched,
            stopped: true,
        })
    };
    let total = match source.count(&filter, &on_wait) {
        Err(e) if e.is::<Cancelled>() => return stop_here(0),
        r => r?,
    };
    report(SyncMsg::Progress {
        fetched: 0,
        total: Some(total),
    });

    loop {
        if stopped() {
            return stop_here(fetched);
        }
        let page = match source.page(&filter, offset, &on_wait) {
            Err(e) if e.is::<Cancelled>() => return stop_here(fetched),
            r => r?,
        };
        let n = page.len();
        db::upsert_issues(conn, &page)?;
        if full {
            // Pages come oldest-created first: save how far we got.
            if let Some(created) = page.iter().rev().find_map(|i| i.created.as_deref()) {
                db::set_meta(conn, FULL_SYNC_FROM_KEY, created)?;
            }
        }
        fetched = offset + n;
        report(SyncMsg::Progress {
            fetched,
            total: Some(total.max(fetched)),
        });
        if n < PAGE_SIZE {
            break;
        }
        offset = fetched - OVERLAP;
    }

    // Anything changed while this sync ran is picked up by the next one,
    // which starts from the day this one began.
    let started = if full {
        let started = db::get_meta(conn, FULL_SYNC_STARTED_KEY)?.unwrap_or(today.to_string());
        db::delete_meta(conn, FULL_SYNC_FROM_KEY)?;
        db::delete_meta(conn, FULL_SYNC_STARTED_KEY)?;
        started
    } else {
        today.to_string()
    };
    db::set_meta(conn, LAST_UPDATED_KEY, &format!("{started}T00:00:00Z"))?;
    Ok(Outcome {
        fetched,
        stopped: false,
    })
}

/// The day before a timestamp's date: "2024-03-01T…" → "2024-02-29".
fn day_before(timestamp: &str) -> String {
    let date: Vec<i64> = timestamp
        .get(..10)
        .unwrap_or_default()
        .split('-')
        .filter_map(|p| p.parse().ok())
        .collect();
    match date[..] {
        [y, m, d] => format_date(days_from_civil(y, m, d) - 1),
        _ => timestamp.chars().take(10).collect(),
    }
}

fn today_utc() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    format_date(secs.div_euclid(86_400))
}

// Days since 1970-01-01 and back (Howard Hinnant's civil date algorithms).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn format_date(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backlog::Issue;
    use std::cell::{Cell, RefCell};

    fn issue(id: i64, created: &str, updated: &str) -> Issue {
        serde_json::from_value(serde_json::json!({
            "id": id, "issueKey": format!("P-{id}"), "summary": format!("issue {id}"),
            "created": created, "updated": updated,
        }))
        .unwrap()
    }

    /// Serves `issues` like Backlog, and fails the page request numbered
    /// `fail_at` (counting from 0) once.
    struct Fake {
        issues: Vec<Issue>,
        fail_at: Cell<Option<usize>>,
        /// Deleted from Backlog right after the first page is served.
        delete_after_first_page: Cell<Option<i64>>,
        deleted: RefCell<Vec<i64>>,
        pages: Cell<usize>,
        filters: RefCell<Vec<Filter>>,
    }

    impl Fake {
        fn new(n: i64) -> Self {
            Self {
                // Created one a day from 2024-01-01; issue 1 updated last.
                issues: (1..=n)
                    .map(|id| {
                        let created = format!("{}T12:00:00Z", format_date(19_723 + id - 1));
                        let updated = if id == 1 {
                            "2024-12-01T00:00:00Z".into()
                        } else {
                            created.clone()
                        };
                        issue(id, &created, &updated)
                    })
                    .collect(),
                fail_at: Cell::new(None),
                delete_after_first_page: Cell::new(None),
                deleted: RefCell::new(Vec::new()),
                pages: Cell::new(0),
                filters: RefCell::new(Vec::new()),
            }
        }

        fn matching(&self, filter: &Filter) -> Vec<&Issue> {
            let mut v: Vec<&Issue> = self
                .issues
                .iter()
                .filter(|i| !self.deleted.borrow().contains(&i.id))
                .filter(|i| match filter {
                    Filter::CreatedSince(None) => true,
                    Filter::CreatedSince(Some(d)) => i.created.as_deref().unwrap()[..10] >= **d,
                    Filter::UpdatedSince(d) => i.updated.as_deref().unwrap()[..10] >= **d,
                })
                .collect();
            match filter {
                Filter::CreatedSince(_) => v.sort_by_key(|i| i.created.clone()),
                Filter::UpdatedSince(_) => v.sort_by_key(|i| std::cmp::Reverse(i.updated.clone())),
            }
            v
        }
    }

    impl Source for Fake {
        fn count(&self, filter: &Filter, _: crate::backlog::OnWait) -> Result<usize> {
            Ok(self.matching(filter).len())
        }

        fn page(
            &self,
            filter: &Filter,
            offset: usize,
            _: crate::backlog::OnWait,
        ) -> Result<Vec<Issue>> {
            let n = self.pages.get();
            self.pages.set(n + 1);
            self.filters.borrow_mut().push(filter.clone());
            if self.fail_at.get() == Some(n) {
                self.fail_at.set(None);
                anyhow::bail!("rate limited");
            }
            let page: Vec<Issue> = self
                .matching(filter)
                .into_iter()
                .skip(offset)
                .take(PAGE_SIZE)
                .map(|i| {
                    serde_json::from_value(serde_json::json!({
                        "id": i.id, "issueKey": i.issue_key, "summary": i.summary,
                        "created": i.created, "updated": i.updated,
                    }))
                    .unwrap()
                })
                .collect();
            if n == 0
                && let Some(id) = self.delete_after_first_page.take()
            {
                self.deleted.borrow_mut().push(id);
            }
            Ok(page)
        }
    }

    fn conn() -> Connection {
        db::open(Path::new(":memory:")).unwrap()
    }

    #[test]
    fn dates() {
        assert_eq!(format_date(0), "1970-01-01");
        assert_eq!(format_date(19_723), "2024-01-01");
        assert_eq!(day_before("2024-03-01T00:00:00Z"), "2024-02-29");
        assert_eq!(day_before("2024-01-01"), "2023-12-31");
        assert_eq!(days_from_civil(2024, 1, 1), 19_723);
    }

    #[test]
    fn full_sync_reports_progress_and_sets_the_cursor() {
        let fake = Fake::new(250);
        let mut conn = conn();
        let msgs = RefCell::new(Vec::new());
        let report = |m: SyncMsg| {
            if let SyncMsg::Progress { fetched, total } = m {
                msgs.borrow_mut().push((fetched, total));
            }
        };
        let go = AtomicBool::new(false);
        assert_eq!(
            sync(&fake, &mut conn, "2025-06-01", &go, &report)
                .unwrap()
                .fetched,
            250
        );
        assert_eq!(
            *msgs.borrow(),
            vec![
                (0, Some(250)),
                (100, Some(250)),
                (195, Some(250)),
                (250, Some(250))
            ]
        );
        assert_eq!(db::issue_count(&conn).unwrap(), 250);
        assert_eq!(
            db::get_meta(&conn, LAST_UPDATED_KEY).unwrap().as_deref(),
            Some("2025-06-01T00:00:00Z")
        );
        assert_eq!(db::get_meta(&conn, FULL_SYNC_FROM_KEY).unwrap(), None);

        // The next sync is incremental, from the day before the full sync began.
        let fake = Fake::new(250);
        sync(&fake, &mut conn, "2025-06-02", &go, &|_| {}).unwrap();
        assert_eq!(
            fake.filters.borrow()[0],
            Filter::UpdatedSince("2025-05-31".into())
        );
    }

    #[test]
    fn a_failed_full_sync_continues_where_it_stopped() {
        let fake = Fake::new(250);
        fake.fail_at.set(Some(2));
        let mut conn = conn();
        let go = AtomicBool::new(false);
        assert!(sync(&fake, &mut conn, "2025-06-01", &go, &|_| {}).is_err());
        // Two (overlapping) pages were kept, and no cursor: the full sync is
        // not finished.
        assert_eq!(db::issue_count(&conn).unwrap(), 195);
        assert_eq!(db::get_meta(&conn, LAST_UPDATED_KEY).unwrap(), None);

        // Retrying (even on a later day) starts from the last stored issue's
        // creation day, not from the beginning.
        let fetched = sync(&fake, &mut conn, "2025-06-05", &go, &|_| {})
            .unwrap()
            .fetched;
        let last_stored = format_date(19_723 + 194);
        assert_eq!(
            fake.filters.borrow()[3],
            Filter::CreatedSince(Some(day_before(&last_stored)))
        );
        assert!(fetched < 60, "refetched {fetched}");
        assert_eq!(db::issue_count(&conn).unwrap(), 250);
        // The cursor is the day the interrupted sync began.
        assert_eq!(
            db::get_meta(&conn, LAST_UPDATED_KEY).unwrap().as_deref(),
            Some("2025-06-01T00:00:00Z")
        );
    }

    #[test]
    fn stopping_keeps_what_was_fetched() {
        let fake = Fake::new(250);
        let mut conn = conn();
        let stop = AtomicBool::new(false);
        // Stop once the second page has arrived.
        let report = |m: SyncMsg| {
            if let SyncMsg::Progress { fetched: 195, .. } = m {
                stop.store(true, Ordering::Relaxed);
            }
        };
        let outcome = sync(&fake, &mut conn, "2025-06-01", &stop, &report).unwrap();
        assert_eq!(
            outcome,
            Outcome {
                fetched: 195,
                stopped: true
            }
        );
        assert_eq!(db::issue_count(&conn).unwrap(), 195);
        assert_eq!(db::get_meta(&conn, LAST_UPDATED_KEY).unwrap(), None);

        // The next sync finishes the job.
        let go = AtomicBool::new(false);
        let outcome = sync(&fake, &mut conn, "2025-06-01", &go, &|_| {}).unwrap();
        assert!(!outcome.stopped);
        assert_eq!(db::issue_count(&conn).unwrap(), 250);
    }

    #[test]
    fn an_issue_deleted_during_the_sync_does_not_hide_another() {
        let fake = Fake::new(250);
        // Deleting an early issue shifts every later one up by one place.
        fake.delete_after_first_page.set(Some(3));
        let mut conn = conn();
        let go = AtomicBool::new(false);
        sync(&fake, &mut conn, "2025-06-01", &go, &|_| {}).unwrap();
        // All 250 are stored (issue 3 was fetched before it was deleted).
        assert_eq!(db::issue_count(&conn).unwrap(), 250);
    }

    #[test]
    fn incremental_sync_lists_newest_changes_first() {
        let fake = Fake::new(10);
        let mut conn = conn();
        let go = AtomicBool::new(false);
        sync(&fake, &mut conn, "2025-06-01", &go, &|_| {}).unwrap();
        db::set_meta(&conn, LAST_UPDATED_KEY, "2024-01-05T00:00:00Z").unwrap();
        let outcome = sync(&fake, &mut conn, "2025-06-02", &go, &|_| {}).unwrap();
        // Updated on or after 2024-01-04: issues 4..=10, and issue 1.
        assert_eq!(outcome.fetched, 8);
        assert_eq!(
            fake.filters.borrow().last(),
            Some(&Filter::UpdatedSince("2024-01-04".into()))
        );
        assert_eq!(
            db::get_meta(&conn, LAST_UPDATED_KEY).unwrap().as_deref(),
            Some("2025-06-02T00:00:00Z")
        );
    }
}
