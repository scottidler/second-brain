//! `sb oracle log`: what the serve log holds, and with `gaps` the searches
//! that look unanswered.

use std::collections::HashMap;
use std::path::Path;

use chrono::{DateTime, Utc};
use eyre::{Context, Result, bail};
use rusqlite::{Connection, OpenFlags, params};
use serde::Serialize;

use super::{BUSY_TIMEOUT, CLI_CLIENT, timestamp};

/// Searches and reads, newest first.
#[derive(Debug, Serialize)]
#[serde(rename_all = "kebab-case")]
pub struct LogReport {
    /// Start of the window; null is the whole log.
    pub since: Option<String>,
    /// Top scores at or below this are the window's lowest decile. Set only
    /// under `gaps`, and only when a search in the window was reranked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lowest_decile_score: Option<f64>,
    pub count: usize,
    pub searches: Vec<SearchRow>,
    /// Absent under `gaps`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reads: Option<Vec<ReadRow>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "kebab-case")]
pub struct SearchRow {
    pub ts: String,
    pub pid: u32,
    pub client: String,
    pub meta: Option<serde_json::Value>,
    pub query: String,
    pub mode: String,
    pub filters: Option<serde_json::Value>,
    pub k: u32,
    pub result_count: usize,
    pub rerank_ran: bool,
    pub rerank_top_score: Option<f64>,
    pub latency_ms: f64,
    /// Why this search is a gap. Set only under `gaps`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gap: Option<GapReason>,
    /// Returned paths, best first.
    pub results: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "kebab-case")]
pub struct ReadRow {
    pub ts: String,
    pub pid: u32,
    pub client: String,
    pub meta: Option<serde_json::Value>,
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum GapReason {
    ZeroResults,
    /// Rerank top score in the window's lowest decile, and no returned path
    /// was read afterwards by the same process.
    LowScoreUnread,
}

/// Read the log at `path` from `since` on. With `gaps`, keep only MCP searches
/// that returned nothing, or whose rerank top score is in the lowest decile of
/// the window's MCP searches and that no later read by the same process
/// followed up. A missing log is an error, never an empty report.
pub fn report(path: &Path, since: Option<DateTime<Utc>>, gaps: bool) -> Result<LogReport> {
    tracing::debug!(path = %path.display(), ?since, gaps, "serve_log::report");
    if !path.exists() {
        bail!(
            "no serve log at {}: nothing has been served since it was turned on (serve-log.enabled in oracle.yml)",
            path.display()
        );
    }
    let mut conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("opening {}", path.display()))?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    let since = since.map(timestamp);
    // One read transaction, so a search and its results come from one snapshot
    // while other processes append.
    let tx = conn.transaction()?;
    let from = since.as_deref().unwrap_or("");
    let mut searches = searches(&tx, from)?;
    let reads = reads(&tx, from)?;
    tx.commit()?;

    let mut lowest_decile_score = None;
    if gaps {
        searches.retain(|s| s.client != CLI_CLIENT);
        lowest_decile_score = lowest_decile(searches.iter().filter_map(|s| s.rerank_top_score).collect());
        for search in &mut searches {
            search.gap = gap_reason(search, lowest_decile_score, &reads);
        }
        searches.retain(|s| s.gap.is_some());
    }
    Ok(LogReport {
        since,
        lowest_decile_score,
        count: searches.len(),
        searches,
        reads: (!gaps).then_some(reads),
    })
}

/// The nearest-rank 10th percentile: the score at rank `ceil(n / 10)`. A
/// window with any score at all has a lowest decile of at least one search.
fn lowest_decile(mut scores: Vec<f64>) -> Option<f64> {
    scores.sort_by(f64::total_cmp);
    scores.len().div_ceil(10).checked_sub(1).map(|at| scores[at])
}

fn gap_reason(search: &SearchRow, lowest_decile: Option<f64>, reads: &[ReadRow]) -> Option<GapReason> {
    if search.result_count == 0 {
        return Some(GapReason::ZeroResults);
    }
    let (Some(score), Some(cutoff)) = (search.rerank_top_score, lowest_decile) else {
        return None;
    };
    let read_after = reads
        .iter()
        .any(|r| r.pid == search.pid && r.ts >= search.ts && search.results.contains(&r.path));
    (score <= cutoff && !read_after).then_some(GapReason::LowScoreUnread)
}

fn json(raw: Option<String>, column: &str) -> Result<Option<serde_json::Value>> {
    raw.map(|text| serde_json::from_str(&text).with_context(|| format!("serve log: {column} is not JSON: {text}")))
        .transpose()
}

fn searches(conn: &Connection, from: &str) -> Result<Vec<SearchRow>> {
    let mut results: HashMap<i64, Vec<String>> = HashMap::new();
    let mut stmt = conn.prepare(
        "SELECT r.search_id, r.path FROM search_results r JOIN searches s ON s.id = r.search_id
          WHERE s.ts >= ?1 ORDER BY r.search_id, r.rank",
    )?;
    let mut rows = stmt.query(params![from])?;
    while let Some(row) = rows.next()? {
        results.entry(row.get(0)?).or_default().push(row.get(1)?);
    }

    let mut stmt = conn.prepare(
        "SELECT id, ts, pid, client, meta, query, mode, filters, k, result_count, rerank_ran,
                rerank_top_score, latency_ms
           FROM searches WHERE ts >= ?1 ORDER BY ts DESC, id DESC",
    )?;
    let mut rows = stmt.query(params![from])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        out.push(SearchRow {
            ts: row.get(1)?,
            pid: row.get(2)?,
            client: row.get(3)?,
            meta: json(row.get(4)?, "meta")?,
            query: row.get(5)?,
            mode: row.get(6)?,
            filters: json(row.get(7)?, "filters")?,
            k: row.get(8)?,
            result_count: row.get::<_, i64>(9)? as usize,
            rerank_ran: row.get(10)?,
            rerank_top_score: row.get(11)?,
            latency_ms: row.get(12)?,
            gap: None,
            results: results.remove(&id).unwrap_or_default(),
        });
    }
    Ok(out)
}

fn reads(conn: &Connection, from: &str) -> Result<Vec<ReadRow>> {
    let mut stmt =
        conn.prepare("SELECT ts, pid, client, meta, path FROM reads WHERE ts >= ?1 ORDER BY ts DESC, id DESC")?;
    let mut rows = stmt.query(params![from])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(ReadRow {
            ts: row.get(0)?,
            pid: row.get(1)?,
            client: row.get(2)?,
            meta: json(row.get(3)?, "meta")?,
            path: row.get(4)?,
        });
    }
    Ok(out)
}
