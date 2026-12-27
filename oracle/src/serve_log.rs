//! The serve log: one row per `knowledge_search` and per `note_read`, in its
//! own SQLite file (`vault::paths::oracle_serve_log_path`).
//!
//! Write-behind telemetry. The retrieval pipeline never reads it. Every
//! `sb oracle serve` process appends to the same file, so it runs in WAL mode
//! with a busy timeout, and every append is one short transaction. It holds
//! every query, work scope included, so the file and its `-wal` and `-shm`
//! side files are mode 0600.
//!
//! [`report`] is the read side, behind `sb oracle log`.

use std::fs::{OpenOptions, Permissions};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, Utc};
use eyre::{Context, Result, eyre};
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};

use crate::config::ServeLogConfig;

mod report;
pub use report::{GapReason, LogReport, ReadRow, SearchRow, report};

/// `client` of a call made by `sb oracle call`, which has no MCP peer.
pub const CLI_CLIENT: &str = "cli";

const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const PRIVATE_MODE: u32 = 0o600;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS searches (
    id               INTEGER PRIMARY KEY,
    ts               TEXT NOT NULL,
    pid              INTEGER NOT NULL,
    client           TEXT NOT NULL,
    meta             TEXT,
    query            TEXT NOT NULL,
    mode             TEXT NOT NULL,
    filters          TEXT,
    k                INTEGER NOT NULL,
    result_count     INTEGER NOT NULL,
    rerank_ran       INTEGER NOT NULL,
    rerank_top_score REAL,
    latency_ms       REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_searches_ts ON searches(ts);
CREATE TABLE IF NOT EXISTS search_results (
    search_id INTEGER NOT NULL REFERENCES searches(id) ON DELETE CASCADE,
    rank      INTEGER NOT NULL,
    path      TEXT NOT NULL,
    PRIMARY KEY (search_id, rank)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS reads (
    id     INTEGER PRIMARY KEY,
    ts     TEXT NOT NULL,
    pid    INTEGER NOT NULL,
    client TEXT NOT NULL,
    meta   TEXT,
    path   TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_reads_ts ON reads(ts);
";

/// One served `knowledge_search`.
#[derive(Debug, Clone)]
pub struct Search<'a> {
    pub client: &'a str,
    /// The request's `_meta` as JSON, when it carried any.
    pub meta: Option<&'a str>,
    pub query: &'a str,
    /// `configured`, or the mode the caller forced.
    pub mode: &'a str,
    /// The schema filters the caller set, as a JSON object.
    pub filters: Option<&'a str>,
    /// The result limit asked for.
    pub k: u32,
    /// Returned note paths, best first.
    pub paths: &'a [String],
    pub rerank_ran: bool,
    /// The best cross-encoder score, when rerank ran.
    pub rerank_top_score: Option<f32>,
    /// Retrieval wall-clock.
    pub latency: Duration,
}

/// One served `note_read`.
#[derive(Debug, Clone)]
pub struct Read<'a> {
    pub client: &'a str,
    pub meta: Option<&'a str>,
    pub path: &'a str,
}

/// The append side. The file is opened on the first append, not here, and a
/// failed open is tried again on the next one, so a passing fault costs only
/// the rows it covers.
pub struct ServeLog {
    path: PathBuf,
    retention_days: u32,
    pid: u32,
    conn: Mutex<Option<Connection>>,
}

impl ServeLog {
    /// The log at `path`, or `None` when `serve-log.enabled` is false.
    pub fn from_config(config: &ServeLogConfig, path: PathBuf) -> Option<Self> {
        if !config.enabled {
            tracing::info!("serve log is off (serve-log.enabled: false)");
            return None;
        }
        Some(Self {
            path,
            retention_days: config.retention_days,
            pid: std::process::id(),
            conn: Mutex::new(None),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Append one search and its ranked paths.
    pub fn append_search(&self, search: &Search<'_>) -> Result<()> {
        tracing::debug!(
            mode = search.mode,
            results = search.paths.len(),
            "serve_log::append_search"
        );
        self.with_conn(|conn| insert_search(conn, Utc::now(), self.pid, search))
    }

    /// Append one read.
    pub fn append_read(&self, read: &Read<'_>) -> Result<()> {
        tracing::debug!(path = read.path, "serve_log::append_read");
        self.with_conn(|conn| insert_read(conn, Utc::now(), self.pid, read))
    }

    fn with_conn(&self, append: impl FnOnce(&mut Connection) -> Result<()>) -> Result<()> {
        let mut slot = self.conn.lock().map_err(|_| eyre!("serve log mutex poisoned"))?;
        let conn = match slot.as_mut() {
            Some(conn) => conn,
            None => slot.insert(open(&self.path, self.retention_days)?),
        };
        append(conn)
    }
}

/// Fixed-width UTC with milliseconds, so string order is time order.
fn timestamp(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

fn open(path: &Path, retention_days: u32) -> Result<Connection> {
    tracing::debug!(path = %path.display(), retention_days, "serve_log::open");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    // Closing any descriptor of a file drops every POSIX lock this process
    // holds on it, SQLite's included. So the file is opened outside SQLite only
    // to create it, and no connection in this process opens in between.
    static OPENING: Mutex<()> = Mutex::new(());
    let _opening = OPENING.lock().map_err(|_| eyre!("serve log open mutex poisoned"))?;
    // Created here rather than by SQLite, which would use the umask. SQLite
    // gives the -wal and -shm files the database file's mode.
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(PRIVATE_MODE)
        .open(path)
    {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
            return Err(e).with_context(|| format!("creating {}", path.display()));
        }
        _ => {}
    }
    for suffix in ["", "-wal", "-shm"] {
        make_private(&with_suffix(path, suffix))?;
    }

    let mut conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .with_context(|| format!("opening {}", path.display()))?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    // NORMAL skips the fsync per append. A power cut can lose the last rows,
    // never the file.
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON;")
        .context("setting the serve log pragmas")?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(SCHEMA).context("creating the serve log tables")?;
    sweep(&tx, retention_days, Utc::now())?;
    tx.commit()?;
    Ok(conn)
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Take group and other access off `path`. An absent file is nothing to do: a
/// side file exists only while a connection is open.
fn make_private(path: &Path) -> Result<()> {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).with_context(|| format!("reading the mode of {}", path.display())),
    };
    if meta.permissions().mode() & 0o777 == PRIVATE_MODE {
        return Ok(());
    }
    match std::fs::set_permissions(path, Permissions::from_mode(PRIVATE_MODE)) {
        // Another process closed the last connection in between.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        done => done.with_context(|| format!("making {} private", path.display())),
    }
}

/// Delete rows older than `retention_days`. 0 keeps every row.
fn sweep(conn: &Connection, retention_days: u32, now: DateTime<Utc>) -> Result<()> {
    if retention_days == 0 {
        return Ok(());
    }
    let Some(cutoff) = now.checked_sub_days(chrono::Days::new(u64::from(retention_days))) else {
        // Further back than the calendar goes: nothing is that old.
        return Ok(());
    };
    let cutoff = timestamp(cutoff);
    let searches = conn.execute("DELETE FROM searches WHERE ts < ?1", params![cutoff])?;
    let reads = conn.execute("DELETE FROM reads WHERE ts < ?1", params![cutoff])?;
    if searches + reads > 0 {
        tracing::info!("serve log: swept {searches} searches and {reads} reads older than {cutoff}");
    }
    Ok(())
}

fn insert_search(conn: &mut Connection, at: DateTime<Utc>, pid: u32, s: &Search<'_>) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT INTO searches (ts, pid, client, meta, query, mode, filters, k, result_count,
                               rerank_ran, rerank_top_score, latency_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            timestamp(at),
            pid,
            s.client,
            s.meta,
            s.query,
            s.mode,
            s.filters,
            s.k,
            s.paths.len() as i64,
            s.rerank_ran,
            s.rerank_top_score,
            s.latency.as_secs_f64() * 1000.0,
        ],
    )
    .context("appending a search")?;
    let id = tx.last_insert_rowid();
    for (i, path) in s.paths.iter().enumerate() {
        tx.execute(
            "INSERT INTO search_results (search_id, rank, path) VALUES (?1, ?2, ?3)",
            params![id, i as i64 + 1, path],
        )
        .context("appending a search result")?;
    }
    tx.commit()?;
    Ok(())
}

fn insert_read(conn: &mut Connection, at: DateTime<Utc>, pid: u32, r: &Read<'_>) -> Result<()> {
    conn.execute(
        "INSERT INTO reads (ts, pid, client, meta, path) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![timestamp(at), pid, r.client, r.meta, r.path],
    )
    .context("appending a read")?;
    Ok(())
}

#[cfg(test)]
mod tests;
