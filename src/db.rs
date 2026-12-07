//! Local SQLite store with an FTS5 (trigram) full-text index.

use crate::backlog::Issue;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter, types::Value};
use std::ops::Range;
use std::path::Path;

/// Maximum rows returned for one query. The list is virtualized, but there is
/// no point shipping 100k rows across threads on every keystroke.
pub const RESULT_LIMIT: usize = 5000;

const SCHEMA: &str = r#"
PRAGMA journal_mode = WAL;
CREATE TABLE IF NOT EXISTS issues (
    id               INTEGER PRIMARY KEY,
    issue_key        TEXT NOT NULL,
    project_key      TEXT NOT NULL,
    summary          TEXT NOT NULL,
    description      TEXT NOT NULL DEFAULT '',
    issue_type       TEXT,
    status           TEXT,
    priority         TEXT,
    assignee         TEXT,
    created_user     TEXT,
    created          TEXT,
    updated          TEXT,
    attachment_names TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS issues_updated ON issues(updated);

CREATE TABLE IF NOT EXISTS attachments (
    id           INTEGER PRIMARY KEY,
    issue_id     INTEGER NOT NULL,
    name         TEXT NOT NULL,
    size         INTEGER,
    created_user TEXT,
    created      TEXT
);
CREATE INDEX IF NOT EXISTS attachments_issue ON attachments(issue_id);

CREATE VIRTUAL TABLE IF NOT EXISTS issues_fts USING fts5(
    issue_key, summary, description, attachment_names,
    content = 'issues', content_rowid = 'id', tokenize = 'trigram'
);

CREATE TRIGGER IF NOT EXISTS issues_ai AFTER INSERT ON issues BEGIN
    INSERT INTO issues_fts(rowid, issue_key, summary, description, attachment_names)
    VALUES (new.id, new.issue_key, new.summary, new.description, new.attachment_names);
END;
CREATE TRIGGER IF NOT EXISTS issues_ad AFTER DELETE ON issues BEGIN
    INSERT INTO issues_fts(issues_fts, rowid, issue_key, summary, description, attachment_names)
    VALUES ('delete', old.id, old.issue_key, old.summary, old.description, old.attachment_names);
END;
CREATE TRIGGER IF NOT EXISTS issues_au AFTER UPDATE ON issues BEGIN
    INSERT INTO issues_fts(issues_fts, rowid, issue_key, summary, description, attachment_names)
    VALUES ('delete', old.id, old.issue_key, old.summary, old.description, old.attachment_names);
    INSERT INTO issues_fts(rowid, issue_key, summary, description, attachment_names)
    VALUES (new.id, new.issue_key, new.summary, new.description, new.attachment_names);
END;

CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
"#;

pub fn open(path: &Path) -> Result<Connection> {
    if path != Path::new(":memory:") {
        restrict_to_owner(path)?;
    }
    let conn = Connection::open(path)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.execute_batch(SCHEMA)?;
    Ok(conn)
}

/// The database holds issue text, so keep it private to the user: a data
/// directory we create is 0700, and the database (with its WAL files) is 0600.
fn restrict_to_owner(path: &Path) -> Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty())
        && !dir.exists()
    {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(dir)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
        // Create the file owner-only before SQLite does; SQLite gives the WAL
        // and shared-memory files the same permissions as the database.
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)?;
        for suffix in ["", "-wal", "-shm"] {
            let mut file = path.as_os_str().to_owned();
            file.push(suffix);
            let file = Path::new(&file);
            if file.exists() {
                std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600))?;
            }
        }
    }
    Ok(())
}

pub fn get_meta(conn: &Connection, key: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
        .optional()?)
}

pub fn set_meta(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO meta(key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

const SPACE_KEY: &str = "space";

/// Make the local data belong to `space`. If it was synced from another
/// space, drop every issue and the sync cursor so the next sync is a clean
/// full fetch. Returns true when data was dropped.
pub fn ensure_space(conn: &Connection, space: &str, cursor_key: &str) -> Result<bool> {
    let previous = get_meta(conn, SPACE_KEY)?;
    let changed = previous.as_deref().is_some_and(|p| p != space);
    if changed {
        conn.execute_batch("BEGIN; DELETE FROM attachments; DELETE FROM issues; COMMIT;")?;
        conn.execute("DELETE FROM meta WHERE key = ?1", [cursor_key])?;
    }
    if previous.as_deref() != Some(space) {
        set_meta(conn, SPACE_KEY, space)?;
    }
    Ok(changed)
}

pub fn issue_count(conn: &Connection) -> Result<usize> {
    Ok(conn.query_row("SELECT count(*) FROM issues", [], |r| r.get::<_, i64>(0))? as usize)
}

/// Insert or update a page of issues in one transaction.
pub fn upsert_issues(conn: &mut Connection, issues: &[Issue]) -> Result<()> {
    let tx = conn.transaction()?;
    {
        let mut upsert = tx.prepare_cached(
            "INSERT INTO issues (id, issue_key, project_key, summary, description, issue_type,
                                 status, priority, assignee, created_user, created, updated,
                                 attachment_names)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(id) DO UPDATE SET
                issue_key = excluded.issue_key, project_key = excluded.project_key,
                summary = excluded.summary, description = excluded.description,
                issue_type = excluded.issue_type, status = excluded.status,
                priority = excluded.priority, assignee = excluded.assignee,
                created_user = excluded.created_user, created = excluded.created,
                updated = excluded.updated, attachment_names = excluded.attachment_names",
        )?;
        let mut delete_attachments =
            tx.prepare_cached("DELETE FROM attachments WHERE issue_id = ?1")?;
        let mut insert_attachment = tx.prepare_cached(
            "INSERT OR REPLACE INTO attachments (id, issue_id, name, size, created_user, created)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;

        let name = |n: &Option<crate::backlog::Named>| n.as_ref().and_then(|n| n.name.clone());
        for issue in issues {
            let project_key = issue
                .issue_key
                .rsplit_once('-')
                .map(|(p, _)| p.to_string())
                .unwrap_or_default();
            let attachment_names = issue
                .attachments
                .iter()
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            upsert.execute(params![
                issue.id,
                issue.issue_key,
                project_key,
                issue.summary,
                issue.description.clone().unwrap_or_default(),
                name(&issue.issue_type),
                name(&issue.status),
                name(&issue.priority),
                name(&issue.assignee),
                name(&issue.created_user),
                issue.created,
                issue.updated,
                attachment_names,
            ])?;
            delete_attachments.execute([issue.id])?;
            for a in &issue.attachments {
                insert_attachment.execute(params![
                    a.id,
                    issue.id,
                    a.name,
                    a.size,
                    name(&a.created_user),
                    a.created
                ])?;
            }
        }
    }
    tx.commit()?;
    Ok(())
}

#[derive(Clone, Debug)]
pub struct Hit {
    pub issue_key: String,
    pub summary: String,
    pub status: String,
    pub assignee: String,
    pub issue_type: String,
    pub updated: String,
    /// A short excerpt of the description (or attachment names) around the first match.
    pub snippet: String,
    pub summary_highlights: Vec<Range<usize>>,
    pub snippet_highlights: Vec<Range<usize>>,
}

pub struct SearchResult {
    pub hits: Vec<Hit>,
    /// True when more rows matched than `RESULT_LIMIT`.
    pub truncated: bool,
}

/// Split the query into whitespace-separated terms (AND semantics).
pub fn terms(query: &str) -> Vec<String> {
    query.split_whitespace().map(str::to_string).collect()
}

pub fn search(conn: &Connection, query: &str) -> Result<SearchResult> {
    let terms = terms(query);

    // The trigram tokenizer needs at least 3 characters per term; shorter terms
    // fall back to LIKE (still fast enough at tens of thousands of rows).
    let mut fts_terms = Vec::new();
    let mut like_terms = Vec::new();
    for t in &terms {
        if t.chars().count() >= 3 {
            fts_terms.push(format!("\"{}\"", t.replace('"', "\"\"")));
        } else {
            like_terms.push(t.clone());
        }
    }

    let mut sql = String::from(
        "SELECT i.issue_key, i.summary, coalesce(i.status, ''), coalesce(i.assignee, ''),
                coalesce(i.issue_type, ''), coalesce(i.updated, ''), i.description,
                i.attachment_names
         FROM issues i",
    );
    let mut args: Vec<Value> = Vec::new();
    let mut wheres: Vec<String> = Vec::new();
    if !fts_terms.is_empty() {
        sql.push_str(" JOIN issues_fts f ON f.rowid = i.id");
        wheres.push("issues_fts MATCH ?".into());
        args.push(Value::Text(fts_terms.join(" AND ")));
    }
    for t in &like_terms {
        let pattern = format!(
            "%{}%",
            t.replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        );
        wheres.push(
            "(i.issue_key LIKE ? ESCAPE '\\' OR i.summary LIKE ? ESCAPE '\\'
              OR i.description LIKE ? ESCAPE '\\' OR i.attachment_names LIKE ? ESCAPE '\\')"
                .into(),
        );
        for _ in 0..4 {
            args.push(Value::Text(pattern.clone()));
        }
    }
    if !wheres.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(&wheres.join(" AND "));
    }
    if fts_terms.is_empty() {
        sql.push_str(" ORDER BY i.updated DESC");
    } else {
        // Weight: key and summary matter most, then attachments, then description.
        sql.push_str(" ORDER BY bm25(issues_fts, 10.0, 8.0, 1.0, 2.0), i.updated DESC");
    }
    sql.push_str(&format!(" LIMIT {}", RESULT_LIMIT + 1));

    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params_from_iter(args))?;
    let mut hits = Vec::new();
    let mut truncated = false;
    while let Some(row) = rows.next()? {
        if hits.len() == RESULT_LIMIT {
            truncated = true;
            break;
        }
        let summary: String = row.get(1)?;
        let description: String = row.get(6)?;
        let attachment_names: String = row.get(7)?;
        let snippet = make_snippet(&description, &attachment_names, &terms);
        hits.push(Hit {
            issue_key: row.get(0)?,
            summary_highlights: find_ranges(&summary, &terms),
            snippet_highlights: find_ranges(&snippet, &terms),
            summary,
            status: row.get(2)?,
            assignee: row.get(3)?,
            issue_type: row.get(4)?,
            updated: row.get(5)?,
            snippet,
        });
    }
    Ok(SearchResult { hits, truncated })
}

const SNIPPET_CHARS: usize = 140;

/// One line of context around the first match in the description; falls back
/// to a matching attachment name, then to the start of the description.
fn make_snippet(description: &str, attachment_names: &str, terms: &[String]) -> String {
    let flat: String = description.split_whitespace().collect::<Vec<_>>().join(" ");
    let first = find_ranges(&flat, terms).into_iter().next();
    if first.is_none()
        && !terms.is_empty()
        && let Some(name) = attachment_names
            .lines()
            .find(|name| !find_ranges(name, terms).is_empty())
    {
        return format!("📎 {name}");
    }
    let start_byte = first.map(|r| r.start).unwrap_or(0);
    // Back up ~30 characters for context.
    let prefix_chars = flat[..start_byte].chars().count();
    let skip = prefix_chars.saturating_sub(30);
    let mut s: String = flat.chars().skip(skip).take(SNIPPET_CHARS).collect();
    if skip > 0 {
        s.insert(0, '…');
    }
    if flat.chars().count() > skip + SNIPPET_CHARS {
        s.push('…');
    }
    s
}

/// Case-insensitive byte ranges of every term occurrence, merged and sorted.
pub fn find_ranges(text: &str, terms: &[String]) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    for term in terms {
        let needle: Vec<char> = term.chars().flat_map(char::to_lowercase).collect();
        if needle.is_empty() {
            continue;
        }
        for (start, _) in text.char_indices() {
            let mut chars = text[start..].char_indices().flat_map(|(i, c)| {
                let len = c.len_utf8();
                c.to_lowercase().map(move |l| (i + len, l))
            });
            let mut end = start;
            let mut matched = true;
            for &n in &needle {
                match chars.next() {
                    Some((e, c)) if c == n => end = start + e,
                    _ => {
                        matched = false;
                        break;
                    }
                }
            }
            if matched {
                ranges.push(start..end);
            }
        }
    }
    ranges.sort_by_key(|r| r.start);
    let mut merged: Vec<Range<usize>> = Vec::new();
    for r in ranges {
        match merged.last_mut() {
            Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
            _ => merged.push(r),
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_are_case_insensitive_and_merged() {
        let t = vec!["foo".to_string(), "oob".to_string()];
        assert_eq!(find_ranges("xFOObar", &t), vec![1..5]);
        // Multi-byte characters: byte ranges, case-folded.
        let t = vec!["CAFÉ".to_string()];
        assert_eq!(find_ranges("Full café search", &t), vec![5..10]);
    }

    fn issue(id: i64, key: &str, summary: &str, description: &str) -> Issue {
        serde_json::from_value(serde_json::json!({
            "id": id, "issueKey": key, "summary": summary, "description": description,
            "updated": format!("2024-01-0{id}T00:00:00Z"),
            "attachments": [{"id": id * 10, "name": format!("spec-{id}.pdf"), "size": 10}]
        }))
        .unwrap()
    }

    #[test]
    fn search_fts_like_and_update() {
        let mut conn = open(Path::new(":memory:")).unwrap();
        upsert_issues(
            &mut conn,
            &[
                issue(
                    1,
                    "PROJ-1",
                    "Login page is slow",
                    "Authentication server timeout",
                ),
                issue(
                    2,
                    "PROJ-2",
                    "Search is slow",
                    "The full-text index is missing",
                ),
                issue(3, "OTHER-7", "UI tweak", "move the button"),
            ],
        )
        .unwrap();
        assert_eq!(issue_count(&conn).unwrap(), 3);

        // Trigram FTS matches inside words, no word segmentation needed.
        let r = search(&conn, "timeou").unwrap();
        assert_eq!(r.hits.len(), 1);
        assert_eq!(r.hits[0].issue_key, "PROJ-1");
        assert!(!r.hits[0].snippet_highlights.is_empty());

        // Case-insensitive, AND across terms.
        let r = search(&conn, "SEARCH index").unwrap();
        assert_eq!(
            r.hits
                .iter()
                .map(|h| h.issue_key.as_str())
                .collect::<Vec<_>>(),
            ["PROJ-2"]
        );

        // Short term → LIKE fallback.
        let r = search(&conn, "UI").unwrap();
        assert_eq!(r.hits[0].issue_key, "OTHER-7");

        // Attachment names are searchable.
        let r = search(&conn, "spec-2").unwrap();
        assert_eq!(r.hits[0].issue_key, "PROJ-2");
        assert!(r.hits[0].snippet.contains("spec-2.pdf"));

        // Upsert updates the index.
        upsert_issues(
            &mut conn,
            &[issue(2, "PROJ-2", "Search is fast now", "fixed")],
        )
        .unwrap();
        assert_eq!(search(&conn, "missing").unwrap().hits.len(), 0);
        assert_eq!(search(&conn, "fast").unwrap().hits.len(), 1);

        // Switching space drops the old data and the sync cursor.
        set_meta(&conn, "last_updated", "2024-01-03T00:00:00Z").unwrap();
        assert!(!ensure_space(&conn, "a.backlog.com", "last_updated").unwrap());
        assert!(!ensure_space(&conn, "a.backlog.com", "last_updated").unwrap());
        assert_eq!(issue_count(&conn).unwrap(), 3);

        // Empty query lists everything, newest first.
        let r = search(&conn, "").unwrap();
        assert_eq!(r.hits.len(), 3);
        assert_eq!(r.hits[0].issue_key, "OTHER-7");
    }

    #[cfg(unix)]
    #[test]
    fn database_is_private_to_the_user() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("biv-perm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("data").join("issues.sqlite3");
        let conn = open(&path).unwrap();
        set_meta(&conn, "k", "v").unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        assert_eq!(mode(&path), 0o600);
        let wal = dir.join("data").join("issues.sqlite3-wal");
        assert_eq!(mode(&wal), 0o600);
        drop(conn);

        // An existing, readable database is tightened on the next open.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        drop(open(&path).unwrap());
        assert_eq!(mode(&path), 0o600);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn changing_space_resets_data() {
        let mut conn = open(Path::new(":memory:")).unwrap();
        assert!(!ensure_space(&conn, "a.backlog.com", "last_updated").unwrap());
        upsert_issues(&mut conn, &[issue(1, "A-1", "first", "x")]).unwrap();
        set_meta(&conn, "last_updated", "2024-01-01T00:00:00Z").unwrap();

        assert!(ensure_space(&conn, "b.backlog.com", "last_updated").unwrap());
        assert_eq!(issue_count(&conn).unwrap(), 0);
        assert_eq!(get_meta(&conn, "last_updated").unwrap(), None);
        assert_eq!(search(&conn, "first").unwrap().hits.len(), 0);
        assert_eq!(
            get_meta(&conn, "space").unwrap().as_deref(),
            Some("b.backlog.com")
        );
    }
}
