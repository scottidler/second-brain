//! The chunk-aware grade (design: `docs/plan/2026-12-27-oracle-measured-experiments.md`,
//! "Matched-chunk rerank"): `max(note-text grade, chunk grade)`.
//!
//! The chunk grade is the best grade over ALL of a note's stored transcript
//! chunks, packed into windows the judge can read whole. It is a function of
//! the query and the index snapshot: never of the arm, or of which chunk an arm
//! matched. Windows share the judgment cache with note texts under a
//! [`WINDOW_KEY`] prefix that no note-text hash can carry.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};

use eyre::{Result, eyre};
use vault::search::EmbeddingKind;

use super::cache::{CacheKey, CachedJudgment, JudgmentCache, stable_hash};
use super::judge::{MAX_SCORE, RelevanceJudge};
use super::metrics::{self, Judgments};
use super::queries::Queries;
use super::{CONFIGURED_LABEL, EvalOpts, JUDGE_TEXT_MAX_CHARS, JudgeText, QueryRun, calc, fail_on_missing};
use crate::server::OracleMcpServer;

/// Judge calls in flight at once. Each is one fabric child waiting on the
/// network.
const JUDGE_WORKERS: usize = 16;
/// Opens the `content_hash` of every window. A note-text hash is bare hex.
const WINDOW_KEY: &str = "chunks:";
/// Between two chunks of one window.
const CHUNK_SEPARATOR: &str = "\n\n";

/// What chunk grading covered, and what it cost.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChunkTally {
    /// Pooled (query, note) pairs of the configured target.
    pub pairs: usize,
    /// Pairs whose note has stored chunks and is not already at the top grade.
    pub graded: usize,
    /// Pairs whose chunks grade above their note text.
    pub raised: usize,
    /// New judge calls.
    pub calls: usize,
}

impl ChunkTally {
    /// One report line.
    pub fn line(&self) -> String {
        format!(
            "{} pooled pairs, {} graded on their chunks, {} raised by them, {} new judge calls",
            self.pairs, self.graded, self.raised, self.calls
        )
    }
}

/// Pack `chunks` in order into windows of at most `max_chars`, as many to a
/// window as fit. A chunk longer than a window is cut into window-sized pieces,
/// so every character is judged.
fn windows(title: &str, note_type: &str, chunks: &[String], max_chars: usize) -> Vec<JudgeText> {
    let mut texts: Vec<String> = Vec::new();
    let mut used = 0usize;
    for chunk in chunks {
        let chars: Vec<char> = calc::flatten_wikilinks(chunk.trim()).chars().collect();
        for piece in chars.chunks(max_chars) {
            let joined = used + CHUNK_SEPARATOR.len() + piece.len();
            match texts.last_mut() {
                Some(window) if joined <= max_chars => {
                    window.push_str(CHUNK_SEPARATOR);
                    window.extend(piece);
                    used = joined;
                }
                _ => {
                    texts.push(piece.iter().collect());
                    used = piece.len();
                }
            }
        }
    }
    texts
        .into_iter()
        .map(|text| JudgeText {
            title: title.to_string(),
            note_type: note_type.to_string(),
            content_hash: format!("{WINDOW_KEY}{}", stable_hash(&format!("{title}\n{text}"))),
            text,
            truncated: false,
        })
        .collect()
}

/// The configured target's paired pool for one query: the notes in either
/// arm's top `k`.
fn configured_pool(a: &QueryRun, b: &QueryRun, k: usize) -> Vec<String> {
    let top = |run: &QueryRun| -> Vec<String> {
        let list = run.ranked.get(CONFIGURED_LABEL).map(Vec::as_slice).unwrap_or_default();
        list.iter().take(k).cloned().collect()
    };
    metrics::pool(&[top(a), top(b)])
}

/// Fill `runs[i].chunks` for the configured target's paired pool. As with the
/// note text, a note's chunks come from the first server that holds any, so
/// both arms are graded on the same windows. Needs `runs[i].texts`. Logs the
/// most judge calls the pool can cost, before any judge call is made.
pub fn attach(servers: &[&OracleMcpServer], runs: &mut [QueryRun], compare: &[QueryRun], k: usize) -> Result<()> {
    let handles: Vec<_> = servers.iter().map(|s| s.db_handle()).collect();
    let mut by_path: BTreeMap<String, Arc<Vec<JudgeText>>> = BTreeMap::new();
    for (run, b) in runs.iter_mut().zip(compare) {
        for path in configured_pool(run, b, k) {
            let Some(note) = run.texts.get(&path) else {
                continue;
            };
            if !by_path.contains_key(&path) {
                let mut chunks = Vec::new();
                for handle in &handles {
                    let guard = handle.lock().map_err(|e| eyre!("db lock poisoned: {e}"))?;
                    chunks = guard.embedding_texts(&path, EmbeddingKind::TranscriptChunk)?;
                    if !chunks.is_empty() {
                        break;
                    }
                }
                let packed = windows(&note.title, &note.note_type, &chunks, JUDGE_TEXT_MAX_CHARS);
                by_path.insert(path.clone(), Arc::new(packed));
            }
            let packed = &by_path[&path];
            if !packed.is_empty() {
                run.chunks.insert(path, packed.clone());
            }
        }
    }
    let attached = runs.iter().flat_map(|run| run.chunks.values());
    tracing::info!(
        notes = by_path.len(),
        pairs = attached.clone().count(),
        max_calls = attached.map(|packed| packed.len()).sum::<usize>(),
        "eval::chunk: windows packed"
    );
    Ok(())
}

/// One pair with windows left to judge.
struct Pending<'a> {
    query: usize,
    path: String,
    windows: Vec<&'a JudgeText>,
}

/// Raise each note grade in the configured target's paired pool to the note's
/// best chunk grade. Cache first; the rest is judged on [`JUDGE_WORKERS`]
/// threads, and every grade is cached as it arrives. A pair stops at the top
/// grade, where no further window can change its maximum. A failed call is
/// never a grade: the other windows are still judged, then the run fails.
pub(super) fn raise(
    queries: &Queries,
    runs: &[QueryRun],
    compare: &[QueryRun],
    note_grades: &[Judgments],
    cache: &JudgmentCache,
    judge: &dyn RelevanceJudge,
    opts: &EvalOpts,
) -> Result<(Vec<Judgments>, ChunkTally)> {
    let mut grades = note_grades.to_vec();
    let mut tally = ChunkTally::default();
    let hashes: Vec<String> = queries.queries.iter().map(|q| stable_hash(&q.query)).collect();
    fn key<'k>(q: (&'k str, &'k str), path: &'k str, w: &'k JudgeText, opts: &'k EvalOpts) -> CacheKey<'k> {
        CacheKey {
            query_id: q.0,
            query_hash: q.1,
            note_path: path,
            content_hash: &w.content_hash,
            judge_model: &opts.judge_model,
        }
    }
    let query_key = |i: usize| (queries.queries[i].id.as_str(), hashes[i].as_str());

    let mut pending: Vec<Pending> = Vec::new();
    for (i, (run, b)) in runs.iter().zip(compare).enumerate() {
        for path in configured_pool(run, b, opts.k as usize) {
            tally.pairs += 1;
            let (Some(grade), Some(packed)) = (grades[i].get_mut(&path), run.chunks.get(&path)) else {
                continue;
            };
            if *grade == MAX_SCORE {
                continue;
            }
            tally.graded += 1;
            let mut unjudged = Vec::new();
            for w in packed.iter() {
                let cached = if opts.rebuild_cache {
                    None
                } else {
                    cache.get(&key(query_key(i), &path, w, opts))?
                };
                match cached {
                    Some(j) => *grade = (*grade).max(j.score),
                    None => unjudged.push(w),
                }
            }
            if *grade < MAX_SCORE && !unjudged.is_empty() {
                pending.push(Pending {
                    query: i,
                    path,
                    windows: unjudged,
                });
            }
        }
    }
    tracing::info!(
        pairs = tally.pairs,
        graded = tally.graded,
        unjudged_pairs = pending.len(),
        max_calls = pending.iter().map(|p| p.windows.len()).sum::<usize>(),
        "eval::chunk: grading"
    );

    let mut missing: Vec<String> = Vec::new();
    let next = AtomicUsize::new(0);
    let (tx, rx) = mpsc::channel();
    std::thread::scope(|scope| -> Result<()> {
        for _ in 0..JUDGE_WORKERS.min(pending.len()) {
            let tx = tx.clone();
            scope.spawn(|| {
                let tx = tx;
                while let Some(p) = pending.get(next.fetch_add(1, Ordering::Relaxed)) {
                    for w in &p.windows {
                        let grade = judge.judge(&queries.queries[p.query].query, &w.title, &w.text);
                        let top = matches!(grade, Ok(MAX_SCORE));
                        // The receiver is gone when the cache failed: buy no more.
                        if tx.send((p, *w, grade)).is_err() {
                            return;
                        }
                        if top {
                            break;
                        }
                    }
                }
            });
        }
        drop(tx);
        for (p, w, grade) in rx {
            tally.calls += 1;
            let (id, _) = query_key(p.query);
            match grade {
                Ok(score) => {
                    let judgment = CachedJudgment {
                        score,
                        truncated: false,
                    };
                    cache.put(&key(query_key(p.query), &p.path, w, opts), judgment)?;
                    let best = grades[p.query].entry(p.path.clone()).or_default();
                    *best = (*best).max(score);
                }
                Err(e) => {
                    tracing::warn!(query = %id, note = %p.path, "chunk judge failed: {e:#}");
                    missing.push(format!("{id} / {}: {e:#}", p.path));
                }
            }
        }
        Ok(())
    })?;
    fail_on_missing("chunk window(s)", &missing)?;

    tally.raised = grades
        .iter()
        .zip(note_grades)
        .map(|(raised, before)| raised.iter().filter(|(path, g)| before.get(*path) != Some(*g)).count())
        .sum();
    Ok((grades, tally))
}

#[cfg(test)]
mod tests;
