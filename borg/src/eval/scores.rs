//! The `eval_scores` table: one row per `(trace, run, check)` in
//! `eval-cache.db`, beside the judgment cache.
//!
//! The cache answers "have I paid for this exact judgment"; this table answers
//! "what is each trace's score, and is the trace scored yet". The two are
//! separate on purpose: the cache is keyed per judge call, this table per
//! check, and only this one carries error rows and run lineage.
//!
//! Rules (design: `2026-10-14-automated-note-quality-loop.md`, Architecture):
//! - **Current row:** for a trace and a required check, the `baseline` row whose
//!   `content_hash` is the trace's current distill hash and whose
//!   `rubric_version` is the check's current version. Older rows are history.
//! - **Covered:** every required check has a current row with `error IS NULL`.
//!   An error row, or a row from a judge outside the required set, never
//!   covers a trace, so the next run retries it.

use std::collections::BTreeSet;
use std::path::Path;

use eyre::{Context, Result};
use rusqlite::{Connection, params};

use super::cache::{CLAIMS_RUBRIC_VERSION, RUBRIC_VERSION};
use super::report::{ClaimsOutcome, REASON_SOURCE_OVER_CAP, TraceRecord};
use super::{CHECK_JUDGE_CLAIMS, CHECK_JUDGE_DISTILLATION, RUN_KIND_BASELINE};

/// Rubric version of the deterministic checks. Bump when a check's metric
/// semantics change, so older rows stop being current.
pub const DETERMINISTIC_RUBRIC_VERSION: &str = "v1";

pub const CHECK_QUOTE_GROUNDING: &str = "quote-grounding";
pub const CHECK_TOOLS_GROUNDING: &str = "tools-grounding";
pub const CHECK_PLACEHOLDER_ARTIFACTS: &str = "placeholder-artifacts";
pub const CHECK_LISTICLE_SURVIVAL: &str = "listicle-survival";
pub const CHECK_NOTE_SIZE: &str = "note-size";

/// Every deterministic check, in the order rows are written. Each trace gets a
/// row for every one (`{"applicable":false}` when the note has nothing for the
/// check to measure), so a trace can be covered without a quote or a listicle.
pub const DETERMINISTIC_CHECKS: [&str; 5] = [
    CHECK_QUOTE_GROUNDING,
    CHECK_TOOLS_GROUNDING,
    CHECK_PLACEHOLDER_ARTIFACTS,
    CHECK_LISTICLE_SURVIVAL,
    CHECK_NOTE_SIZE,
];

/// `judge_model` of a deterministic check's row: no model made the call.
pub const NO_MODEL: &str = "";

const CREATE_TABLE: &str = "CREATE TABLE IF NOT EXISTS eval_scores (
    trace           TEXT NOT NULL,
    run_kind        TEXT NOT NULL,
    run_id          TEXT NOT NULL,
    kind            TEXT NOT NULL,
    judge_model     TEXT NOT NULL,
    check_name      TEXT NOT NULL,
    rubric_version  TEXT NOT NULL,
    content_hash    TEXT NOT NULL,
    scored_at       TEXT NOT NULL,
    metrics_json    TEXT NOT NULL,
    error           TEXT,
    PRIMARY KEY (trace, run_kind, run_id, content_hash, rubric_version, judge_model, check_name)
);";

/// The current rubric version of `check`, or `None` for a check this table
/// does not know. A row on any other version is history, never current.
pub fn rubric_version_of(check: &str) -> Option<&'static str> {
    match check {
        CHECK_JUDGE_DISTILLATION => Some(RUBRIC_VERSION),
        CHECK_JUDGE_CLAIMS => Some(CLAIMS_RUBRIC_VERSION),
        c if DETERMINISTIC_CHECKS.contains(&c) => Some(DETERMINISTIC_RUBRIC_VERSION),
        _ => None,
    }
}

/// One check a trace must have a current, error-free row for to be covered.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct RequiredCheck {
    /// `""` for a deterministic check.
    pub judge_model: String,
    pub check_name: String,
    pub rubric_version: String,
}

/// The required-check set: every deterministic check plus `judge-claims` of
/// every model in `judge_models` (`eval.judge-models`).
///
/// `judge-distillation` is not required: `--inject` measured it at 0.07 to 0.57
/// paired catch against the 0.80 floor, and it flags 0.32 to 0.46 of unmutated
/// notes, so no re-measurement can make it trusted. `--inject` and `--staged`
/// still run it. Its old rows stay in `eval_scores` and count for nothing.
pub fn required_checks(judge_models: &[String]) -> Vec<RequiredCheck> {
    let deterministic = DETERMINISTIC_CHECKS.iter().map(|check| RequiredCheck {
        judge_model: NO_MODEL.to_string(),
        check_name: (*check).to_string(),
        rubric_version: DETERMINISTIC_RUBRIC_VERSION.to_string(),
    });
    let judged = judge_models.iter().map(|model| RequiredCheck {
        judge_model: model.clone(),
        check_name: CHECK_JUDGE_CLAIMS.to_string(),
        rubric_version: CLAIMS_RUBRIC_VERSION.to_string(),
    });
    deterministic.chain(judged).collect()
}

/// One `eval_scores` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScoreRow {
    pub trace: String,
    pub run_kind: String,
    pub run_id: String,
    pub kind: String,
    pub judge_model: String,
    pub check_name: String,
    pub rubric_version: String,
    pub content_hash: String,
    /// RFC 3339, comparable with `julianday()`.
    pub scored_at: String,
    pub metrics_json: String,
    /// Non-null when the judge call failed; such a row never covers a trace.
    pub error: Option<String>,
}

/// SQLite-backed score table.
pub struct ScoreStore {
    conn: Connection,
}

impl ScoreStore {
    /// Open (creating parent dirs and the table if needed). Safe beside an open
    /// [`super::cache::JudgmentCache`] on the same file.
    pub fn open(path: &Path) -> Result<Self> {
        log::debug!("ScoreStore::open: path={}", path.display());
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).with_context(|| format!("creating eval cache dir {}", parent.display()))?;
        }
        let conn = Connection::open(path).with_context(|| format!("opening eval scores {}", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .context("setting eval scores busy timeout")?;
        conn.execute_batch(CREATE_TABLE).context("creating eval_scores table")?;
        Ok(Self { conn })
    }

    /// Open an in-memory store (tests).
    pub fn open_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().context("opening in-memory eval scores")?;
        conn.execute_batch(CREATE_TABLE).context("creating eval_scores table")?;
        Ok(Self { conn })
    }

    /// Persist a row. The seven-part key makes a re-score of the same
    /// trace, content, rubric, model and check an overwrite, with one guard: an
    /// error row never replaces a row that succeeded. A transient judge failure
    /// on a `--rebuild-cache` re-run must not un-score a trace.
    pub fn put(&self, row: &ScoreRow) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO eval_scores
                 (trace, run_kind, run_id, kind, judge_model, check_name, rubric_version,
                  content_hash, scored_at, metrics_json, error)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT (trace, run_kind, run_id, content_hash, rubric_version, judge_model, check_name)
                 DO UPDATE SET kind = excluded.kind, scored_at = excluded.scored_at,
                               metrics_json = excluded.metrics_json, error = excluded.error
                 WHERE excluded.error IS NULL OR eval_scores.error IS NOT NULL",
                params![
                    row.trace,
                    row.run_kind,
                    row.run_id,
                    row.kind,
                    row.judge_model,
                    row.check_name,
                    row.rubric_version,
                    row.content_hash,
                    row.scored_at,
                    row.metrics_json,
                    row.error,
                ],
            )
            .with_context(|| format!("inserting eval score {} {}", row.trace, row.check_name))?;
        Ok(())
    }

    /// Every row for `trace`, oldest key first (tests and reports).
    pub fn rows_for(&self, trace: &str) -> Result<Vec<ScoreRow>> {
        self.select(
            "SELECT trace, run_kind, run_id, kind, judge_model, check_name, rubric_version,
                    content_hash, scored_at, metrics_json, error
             FROM eval_scores WHERE trace = ?1
             ORDER BY run_kind, run_id, content_hash, rubric_version, judge_model, check_name",
            params![trace],
        )
    }

    /// Every `baseline` row of `trace` at `content_hash`, from every judge,
    /// tool and rubric version. The agreement report reads its current rater
    /// rows from these ([`super::agreement::is_current_rater_row`]).
    pub fn baseline_rows_at(&self, trace: &str, content_hash: &str) -> Result<Vec<ScoreRow>> {
        self.select(
            "SELECT trace, run_kind, run_id, kind, judge_model, check_name, rubric_version,
                    content_hash, scored_at, metrics_json, error
             FROM eval_scores WHERE trace = ?1 AND run_kind = ?2 AND run_id = '' AND content_hash = ?3
             ORDER BY rubric_version, judge_model, check_name",
            params![trace, RUN_KIND_BASELINE, content_hash],
        )
    }

    fn select(&self, sql: &str, params: impl rusqlite::Params) -> Result<Vec<ScoreRow>> {
        let mut stmt = self.conn.prepare(sql).context("preparing eval score read")?;
        let rows = stmt
            .query_map(params, |r| {
                Ok(ScoreRow {
                    trace: r.get(0)?,
                    run_kind: r.get(1)?,
                    run_id: r.get(2)?,
                    kind: r.get(3)?,
                    judge_model: r.get(4)?,
                    check_name: r.get(5)?,
                    rubric_version: r.get(6)?,
                    content_hash: r.get(7)?,
                    scored_at: r.get(8)?,
                    metrics_json: r.get(9)?,
                    error: r.get(10)?,
                })
            })
            .context("reading eval scores")?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .context("reading an eval score row")
    }

    /// The `kind` of the rows a run already has at `content_hash`, or `None`
    /// when the run has no row at that hash. A verdict may join only a run that
    /// was actually scored on the content it judged.
    pub fn run_kind_of(&self, trace: &str, run_kind: &str, run_id: &str, content_hash: &str) -> Result<Option<String>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT kind FROM eval_scores
                 WHERE trace = ?1 AND run_kind = ?2 AND run_id = ?3 AND content_hash = ?4
                 ORDER BY kind LIMIT 1",
            )
            .context("preparing eval run lookup")?;
        let mut rows = stmt
            .query_map(params![trace, run_kind, run_id, content_hash], |r| {
                r.get::<_, String>(0)
            })
            .context("reading eval run")?;
        rows.next().transpose().context("reading an eval run row")
    }

    /// Traces with an error-free baseline row, most recently scored first.
    pub fn latest_scored_traces(&self) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT trace FROM eval_scores
                 WHERE run_kind = ?1 AND run_id = '' AND error IS NULL
                 GROUP BY trace ORDER BY MAX(julianday(scored_at)) DESC, trace ASC",
            )
            .context("preparing latest-scored read")?;
        stmt.query_map(params![RUN_KIND_BASELINE], |r| r.get::<_, String>(0))
            .context("reading latest scored traces")?
            .collect::<std::result::Result<Vec<_>, _>>()
            .context("reading a scored trace")
    }

    /// True when every check in `required` has a current, error-free baseline
    /// row for `trace` at `content_hash`. An empty `required` covers nothing:
    /// a loop that requires no check has no definition of "scored".
    ///
    /// A `source-over-cap` row (not judgeable) covers its check only while
    /// its `source_chars` is still over `claims_cap`
    /// (`eval.claims-source-max-chars`): raising the cap re-queues exactly
    /// the traces that now fit. `IS` keeps the predicate two-valued: with
    /// `=`, a row with no `reason` makes the whole `NOT (..)` NULL and drops
    /// every ordinary row. An over-cap row with no `source_chars` never covers.
    pub fn is_covered(
        &self,
        trace: &str,
        content_hash: &str,
        required: &[RequiredCheck],
        claims_cap: usize,
    ) -> Result<bool> {
        if required.is_empty() {
            return Ok(false);
        }
        let mut stmt = self
            .conn
            .prepare(
                "SELECT judge_model, check_name, rubric_version FROM eval_scores
                 WHERE trace = ?1 AND run_kind = ?2 AND run_id = '' AND content_hash = ?3
                   AND error IS NULL
                   AND NOT (json_extract(metrics_json, '$.reason') IS ?5
                            AND COALESCE(json_extract(metrics_json, '$.source_chars') <= ?4, 1))",
            )
            .context("preparing eval coverage read")?;
        let cap = i64::try_from(claims_cap).unwrap_or(i64::MAX);
        let have: BTreeSet<RequiredCheck> = stmt
            .query_map(
                params![trace, RUN_KIND_BASELINE, content_hash, cap, REASON_SOURCE_OVER_CAP],
                |r| {
                    Ok(RequiredCheck {
                        judge_model: r.get(0)?,
                        check_name: r.get(1)?,
                        rubric_version: r.get(2)?,
                    })
                },
            )
            .context("reading eval coverage")?
            .collect::<std::result::Result<_, _>>()
            .context("reading an eval coverage row")?;
        Ok(required.iter().all(|check| have.contains(check)))
    }
}

/// The `eval_scores` rows for one evaluated trace.
///
/// Deterministic rows are always produced. Judge rows are produced only when
/// `judged` and only for a check that ran: a verdict becomes a success row, a
/// failed call becomes an error row, a check that never ran leaves no row.
pub fn rows_from_record(record: &TraceRecord, judged: bool, scored_at: &str) -> Vec<ScoreRow> {
    let row =
        |judge_model: &str, check: &str, rubric: &str, metrics: serde_json::Value, error: Option<String>| ScoreRow {
            trace: record.trace.clone(),
            run_kind: record.run_kind.clone(),
            run_id: record.run_id.clone(),
            kind: record.kind.clone(),
            judge_model: judge_model.to_string(),
            check_name: check.to_string(),
            rubric_version: rubric.to_string(),
            content_hash: record.content_hash.clone(),
            scored_at: scored_at.to_string(),
            metrics_json: metrics.to_string(),
            error,
        };
    let not_applicable = || serde_json::json!({ "applicable": false });
    let m = &record.metrics;
    let deterministic =
        |check: &str, metrics: serde_json::Value| row(NO_MODEL, check, DETERMINISTIC_RUBRIC_VERSION, metrics, None);

    let mut rows = vec![
        deterministic(
            CHECK_QUOTE_GROUNDING,
            m.quote_grounding.as_ref().map_or_else(
                not_applicable,
                |g| serde_json::json!({ "grounded": g.grounded, "quoted": g.quoted }),
            ),
        ),
        deterministic(
            CHECK_TOOLS_GROUNDING,
            m.tools_grounding
                .as_ref()
                .map_or_else(not_applicable, |t| serde_json::to_value(t).unwrap_or_default()),
        ),
        deterministic(
            CHECK_PLACEHOLDER_ARTIFACTS,
            serde_json::json!({ "reasons": m.placeholder_artifacts }),
        ),
        deterministic(
            CHECK_LISTICLE_SURVIVAL,
            m.listicle_survival
                .map_or_else(not_applicable, |score| serde_json::json!({ "score": score })),
        ),
        deterministic(
            CHECK_NOTE_SIZE,
            serde_json::json!({ "rendered_bytes": m.rendered_bytes, "within_ceiling": m.within_ceiling }),
        ),
    ];

    if judged {
        let error_of = |check: &str| record.errors.iter().find(|e| e.check == check).map(|e| e.error.clone());
        if let Some(axes) = &m.judge_distillation {
            let mut metrics = serde_json::to_value(axes).unwrap_or_default();
            metrics["source_truncated"] = record.source_truncated.into();
            rows.push(row(
                &record.judge_model,
                CHECK_JUDGE_DISTILLATION,
                RUBRIC_VERSION,
                metrics,
                None,
            ));
        } else if let Some(error) = error_of(CHECK_JUDGE_DISTILLATION) {
            rows.push(row(
                &record.judge_model,
                CHECK_JUDGE_DISTILLATION,
                RUBRIC_VERSION,
                serde_json::json!({}),
                Some(error),
            ));
        }
        match &m.judge_claims {
            ClaimsOutcome::Judged(verdicts) => rows.push(row(
                &record.judge_model,
                CHECK_JUDGE_CLAIMS,
                CLAIMS_RUBRIC_VERSION,
                serde_json::json!({ "verdicts": verdicts }),
                None,
            )),
            // The JSONL shape: `{"applicable":false,"reason":"source-over-cap",..}`.
            not_judgeable @ ClaimsOutcome::NotJudgeable { .. } => rows.push(row(
                &record.judge_model,
                CHECK_JUDGE_CLAIMS,
                CLAIMS_RUBRIC_VERSION,
                serde_json::to_value(not_judgeable).unwrap_or_default(),
                None,
            )),
            ClaimsOutcome::NotRun => {}
        }
        if m.judge_claims == ClaimsOutcome::NotRun
            && let Some(error) = error_of(CHECK_JUDGE_CLAIMS)
        {
            rows.push(row(
                &record.judge_model,
                CHECK_JUDGE_CLAIMS,
                CLAIMS_RUBRIC_VERSION,
                serde_json::json!({}),
                Some(error),
            ));
        }
    }
    rows
}

#[cfg(test)]
mod tests;
