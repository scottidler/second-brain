//! Staleness storage (`docs/plan/2026-12-27-oracle-measured-experiments.md`):
//! which session notes a later session replaced.
//!
//! - `outdated_judgments` holds every judge label, flagged or not. Its key is
//!   the judged text, never a path, so a rename costs nothing and an unchanged
//!   pair is never judged again.
//! - `note_outdated` is derived from it by cortex and replaced whole per scan.
//!
//! Cortex is the only writer and decides (`cortex::outdated`); oracle reads
//! `note_outdated` through [`SearchIndex::outdated_among`].

use std::collections::HashMap;

use eyre::{Result, eyre};
use rusqlite::{Transaction, TransactionBehavior, params, params_from_iter};

use super::SearchIndex;
use super::filter::TOMBSTONE_PATHS;
use crate::schema::NoteType;

/// What a judge says about the older note of a pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutdatedLabel {
    /// The newer note replaces it.
    Outdated,
    /// It still holds.
    Current,
}

impl OutdatedLabel {
    pub const ALL: [Self; 2] = [Self::Outdated, Self::Current];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Outdated => "outdated",
            Self::Current => "current",
        }
    }
}

impl std::str::FromStr for OutdatedLabel {
    type Err = eyre::Report;

    fn from_str(s: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|label| label.as_str() == s)
            .ok_or_else(|| eyre!("unknown outdated label {s:?}"))
    }
}

/// One note of a candidate pair, with the columns a judge reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutdatedNote {
    pub path: String,
    pub title: String,
    pub summary: String,
    /// `notes.claims`, one claim per line.
    pub claims: String,
}

/// Two session notes of one repo, near in meaning and dated apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutdatedPair {
    pub older: OutdatedNote,
    pub newer: OutdatedNote,
}

/// The primary key of one judgment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JudgmentKey<'a> {
    pub pair_hash: &'a str,
    pub judge_model: &'a str,
    pub pattern_version: &'a str,
}

/// One `note_outdated` row.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub struct NoteOutdated {
    pub path: String,
    pub outdated_by: String,
}

impl SearchIndex {
    pub(super) fn ensure_outdated_schema(&self) -> Result<()> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS outdated_judgments (
                pair_hash       TEXT NOT NULL,
                judge_model     TEXT NOT NULL,
                pattern_version TEXT NOT NULL,
                label           TEXT NOT NULL CHECK (label IN ('outdated', 'current')),
                judged_at       INTEGER NOT NULL,
                PRIMARY KEY (pair_hash, judge_model, pattern_version)
            );
            CREATE TABLE IF NOT EXISTS note_outdated (
                path        TEXT PRIMARY KEY REFERENCES notes(path) ON DELETE CASCADE,
                outdated_by TEXT NOT NULL REFERENCES notes(path) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_note_outdated_by ON note_outdated(outdated_by);",
        )?;
        Ok(())
    }

    /// Every candidate pair: a `semantic` edge of at least `min_weight`, in
    /// either direction, between two session notes of the same `repo`. The
    /// later `date` is the newer note; an equal or empty date is no pair,
    /// because an unparseable date is stored empty and would sort first. Merge
    /// tombstones and notes with nothing to judge are left out. Ordered by the
    /// older path, then the newer date, then the newer path, so the last pair
    /// of an older note names its latest candidate.
    pub fn outdated_pairs(&self, min_weight: f64) -> Result<Vec<OutdatedPair>> {
        let mut stmt = self.conn.prepare(&format!(
            "WITH near AS (
                SELECT src AS a, dst AS b FROM edges WHERE kind = 'semantic' AND weight >= ?1
                UNION
                SELECT dst, src FROM edges WHERE kind = 'semantic' AND weight >= ?1
            ),
            sessions AS (
                SELECT path, coalesce(title, '') AS title, coalesce(summary, '') AS summary,
                       coalesce(claims, '') AS claims, repo, date
                  FROM notes
                 WHERE note_type = ?2 AND coalesce(repo, '') != '' AND coalesce(date, '') != ''
                   AND trim(coalesce(summary, '') || coalesce(claims, '')) != ''
                   AND path NOT IN ({TOMBSTONE_PATHS})
            )
            SELECT o.path, o.title, o.summary, o.claims, n.path, n.title, n.summary, n.claims
              FROM near JOIN sessions o ON o.path = near.a JOIN sessions n ON n.path = near.b
             WHERE o.repo = n.repo AND o.date < n.date
             ORDER BY o.path, n.date, n.path"
        ))?;
        let note = |row: &rusqlite::Row<'_>, at: usize| -> rusqlite::Result<OutdatedNote> {
            Ok(OutdatedNote {
                path: row.get(at)?,
                title: row.get(at + 1)?,
                summary: row.get(at + 2)?,
                claims: row.get(at + 3)?,
            })
        };
        let pairs = stmt
            .query_map(params![min_weight, NoteType::Session.as_str()], |row| {
                Ok(OutdatedPair {
                    older: note(row, 0)?,
                    newer: note(row, 4)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(pairs)
    }

    /// The stored label, or `None` when the pair was never judged under `key`.
    pub fn outdated_label(&self, key: JudgmentKey<'_>) -> Result<Option<OutdatedLabel>> {
        let label: Option<String> = super::optional_row(self.conn.query_row(
            "SELECT label FROM outdated_judgments
              WHERE pair_hash = ?1 AND judge_model = ?2 AND pattern_version = ?3",
            params![key.pair_hash, key.judge_model, key.pattern_version],
            |row| row.get(0),
        ))?;
        label.map(|l| l.parse()).transpose()
    }

    /// Store one label. A label already there stays: the first valid reply is
    /// the judgment, also when two scans run at once.
    pub fn put_outdated_label(&self, key: JudgmentKey<'_>, label: OutdatedLabel, judged_at: i64) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO outdated_judgments (pair_hash, judge_model, pattern_version, label, judged_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                key.pair_hash,
                key.judge_model,
                key.pattern_version,
                label.as_str(),
                judged_at
            ],
        )?;
        Ok(())
    }

    /// Swap the whole `note_outdated` table for what `derive` returns, in one
    /// transaction. It holds the write lock from before `derive` reads until
    /// the swap commits, so another connection's label, scan or clear lands
    /// wholly before or wholly after. `derive` must not open a transaction. A
    /// row whose note or replacement is not in the index is skipped. Returns
    /// the rows written.
    pub fn publish_note_outdated(&self, derive: impl FnOnce(&Self) -> Result<Vec<NoteOutdated>>) -> Result<usize> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let rows = derive(self)?;
        tx.execute("DELETE FROM note_outdated", [])?;
        let mut written = 0;
        for row in &rows {
            written += tx.execute(
                "INSERT INTO note_outdated (path, outdated_by)
                 SELECT o.path, n.path FROM notes o JOIN notes n ON n.path = ?2 WHERE o.path = ?1",
                params![row.path, row.outdated_by],
            )?;
        }
        tx.commit()?;
        log::debug!(
            "search::publish_note_outdated: derived={} written={written}",
            rows.len()
        );
        Ok(written)
    }

    /// Swap the flags for fixed `rows`.
    #[cfg(any(test, feature = "test-util"))]
    pub fn replace_note_outdated(&mut self, rows: &[NoteOutdated]) -> Result<usize> {
        self.publish_note_outdated(|_| Ok(rows.to_vec()))
    }

    /// Drop every `note_outdated` row and keep the judgments. Returns the rows
    /// dropped.
    pub fn clear_note_outdated(&self) -> Result<usize> {
        Ok(self.conn.execute("DELETE FROM note_outdated", [])?)
    }

    /// The replacement of each path in `paths` that is flagged.
    pub fn outdated_among(&self, paths: &[String]) -> Result<HashMap<String, String>> {
        let marks = vec!["?"; paths.len()].join(", ");
        let out = self
            .conn
            .prepare(&format!(
                "SELECT path, outdated_by FROM note_outdated WHERE path IN ({marks})"
            ))?
            .query_map(params_from_iter(paths), |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(out)
    }

    /// Every `note_outdated` row, by path.
    #[cfg(any(test, feature = "test-util"))]
    pub fn test_note_outdated(&self) -> Result<Vec<NoteOutdated>> {
        let rows = self
            .conn
            .prepare("SELECT path, outdated_by FROM note_outdated ORDER BY path")?
            .query_map([], |row| {
                Ok(NoteOutdated {
                    path: row.get(0)?,
                    outdated_by: row.get(1)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Insert a session note with the columns a pair is built from.
    #[cfg(any(test, feature = "test-util"))]
    pub fn insert_test_session(&self, path: &str, repo: &str, date: &str, summary: &str, claims: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO notes (path, title, note_type, origin, status, date, tags, source, creator, body,
                                summary, claims, repo, modified_at)
             VALUES (?1, 'T', 'session', 'assisted', '', ?2, '[]', '', '', 'body', ?3, ?4, ?5, 100)",
            params![path, date, summary, claims, repo],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
