//! `sb cortex outdated`: which session notes a later session replaced
//! (`docs/plan/2026-12-27-oracle-measured-experiments.md`, Staleness).
//!
//! A scan takes the candidate pairs from the index, asks every
//! `outdated.judge-models` model about each pair it has not judged yet, and
//! derives `note_outdated` from the stored labels. No note is edited.
//!
//! A judgment is keyed on the text the judge read, so an unchanged pair is
//! never judged twice. A note is flagged only when every model answered and
//! every answer is `outdated`: a failed or unreadable reply is no label, the
//! note stays unflagged, and the next scan asks again.
//!
//! The scan takes no embed lock. It writes only its own two tables, each write
//! is one short transaction, and holding the lock across judge calls would keep
//! the embed tick waiting for minutes.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;

use eyre::{Result, WrapErr, bail};
use serde::Serialize;
use sha2::{Digest, Sha256};
use vault::fabric::ApiKeys;
use vault::search::{JudgmentKey, NoteOutdated, OutdatedLabel, OutdatedNote, OutdatedPair, SearchIndex};

use crate::config::{Config, FabricConfig, OutdatedConfig};
use crate::opts::OutdatedOpts;
use crate::shutdown::StopHandle;

/// The fabric pattern every judge model runs.
const PATTERN: &str = "judge-outdated";

/// The most of one note a judge reads, in characters. A longer note is cut at
/// the end, and its hash covers what is left.
const NOTE_MAX_CHARS: usize = 8_000;

/// Answers whether the newer note replaces the older. `Sync`, because the scan
/// judges from several threads.
pub trait OutdatedJudge: Sync {
    fn judge(&self, model: &str, older: &str, newer: &str) -> Result<OutdatedLabel>;
}

/// The production judge: one fabric call per pair and model.
struct FabricJudge<'a> {
    fabric: &'a FabricConfig,
    timeout_secs: u64,
}

impl OutdatedJudge for FabricJudge<'_> {
    fn judge(&self, model: &str, older: &str, newer: &str) -> Result<OutdatedLabel> {
        let keys = ApiKeys::anthropic(&self.fabric.api_key);
        let cmd = vault::fabric::command(&self.fabric.binary, PATTERN, model, &keys, 0);
        let input = format!("# OLDER NOTE\n{older}\n\n# NEWER NOTE\n{newer}\n");
        // 0 = never cut: `note_text` already bounds each note, and a cut here
        // would take the end of the newer one.
        let reply = vault::fabric::run_command(cmd, PATTERN, &input, 0, self.timeout_secs)?;
        parse_label(&reply)
    }
}

/// Parse a judge reply: a line that is one label and nothing else. A label
/// inside prose is an error, never a guess, and so are two lines that disagree.
pub fn parse_label(reply: &str) -> Result<OutdatedLabel> {
    let mut labels: Vec<OutdatedLabel> = reply.lines().filter_map(|line| line.trim().parse().ok()).collect();
    labels.dedup();
    if let [label] = labels[..] {
        return Ok(label);
    }
    bail!(
        "judge reply is not one label: {:?}",
        reply.chars().take(80).collect::<String>()
    )
}

/// What one scan (or `--clear`) did. `sb` renders it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub struct OutdatedReport {
    /// Candidate pairs in the index.
    pub pairs: usize,
    /// Judge calls this run made, failed ones included.
    pub judge_calls: usize,
    /// Calls that gave no label. Their pairs flag nothing and are asked again
    /// on the next scan.
    pub judge_failures: usize,
    /// Every flagged note and the latest note that replaced it.
    pub outdated: Vec<NoteOutdated>,
    /// Rows `--clear` dropped.
    pub cleared: usize,
    /// The scan stopped at a check point: the labels it bought are stored, and
    /// `note_outdated` is as it was before.
    pub stopped: bool,
}

/// `sb cortex outdated`: one scan, or `--clear`.
pub fn run(config: &Config, opts: &OutdatedOpts, stop: &StopHandle) -> Result<OutdatedReport> {
    let db_path = config.oracle_db_path();
    log::debug!("cortex::outdated::run: clear={} db={}", opts.clear, db_path.display());
    let mut index = SearchIndex::open(&db_path)
        .wrap_err_with(|| format!("failed to open search index at {}", db_path.display()))?;
    if opts.clear {
        let cleared = index.clear_note_outdated()?;
        log::info!("cortex::outdated: cleared {cleared} flag(s); judgments kept");
        return Ok(OutdatedReport {
            cleared,
            ..Default::default()
        });
    }
    let judge = FabricJudge {
        fabric: &config.fabric,
        timeout_secs: config.outdated.timeout_secs,
    };
    scan(&mut index, &config.outdated, &judge, &pattern_version()?, stop)
}

/// The daemon's tick: one scan, or `None` while `outdated.enabled` is false.
pub fn daemon_tick(config: &Config, stop: &StopHandle) -> Result<Option<OutdatedReport>> {
    if !config.outdated.enabled {
        return Ok(None);
    }
    run(config, &OutdatedOpts::default(), stop).map(Some)
}

/// The version a judgment is stored under: a hash of the installed pattern's
/// text, so an edited pattern re-judges without anyone bumping a number.
fn pattern_version() -> Result<String> {
    let path = vault::fabric::resolve_pattern(PATTERN);
    let text = std::fs::read(&path)
        .wrap_err_with(|| format!("cannot read the {PATTERN} pattern at {path}; `sb bootstrap --force` installs it"))?;
    Ok(sha256_hex(&text)[..12].to_string())
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Exactly what a judge reads of one note: title, summary, claims. No path and
/// no date, so neither reaches the judge or the hash.
fn note_text(note: &OutdatedNote) -> String {
    let mut text = format!("{}\n\n{}\n", note.title.trim(), note.summary.trim());
    for claim in note.claims.lines().map(str::trim).filter(|c| !c.is_empty()) {
        text.push_str(&format!("\n- {claim}"));
    }
    text.chars().take(NOTE_MAX_CHARS).collect()
}

/// The identity of an ordered pair of texts: swapping them is another pair.
fn pair_hash(older: &str, newer: &str) -> String {
    let (older, newer) = (sha256_hex(older.as_bytes()), sha256_hex(newer.as_bytes()));
    sha256_hex(format!("{older}\n{newer}").as_bytes())
}

/// A pair's texts, keyed by `pair_hash` in the scan.
type Texts = (String, String);

/// `(pair_hash, judge model)`.
type Asked<'a> = (&'a str, &'a str);

/// One scan over `index`. `judge` answers only for a pair and model with no
/// stored label under `version`.
fn scan(
    index: &mut SearchIndex,
    cfg: &OutdatedConfig,
    judge: &dyn OutdatedJudge,
    version: &str,
    stop: &StopHandle,
) -> Result<OutdatedReport> {
    log::debug!(
        "cortex::outdated::scan: min_weight={} models={:?} version={version}",
        cfg.min_weight,
        cfg.judge_models
    );
    check_models(&cfg.judge_models)?;
    if cfg.workers == 0 {
        bail!("outdated.workers must be at least 1");
    }

    let pairs = index.outdated_pairs(cfg.min_weight)?;
    let mut texts: BTreeMap<String, Texts> = BTreeMap::new();
    let hashed: Vec<(String, OutdatedPair)> = pairs
        .into_iter()
        .map(|pair| {
            let (older, newer) = (note_text(&pair.older), note_text(&pair.newer));
            let hash = pair_hash(&older, &newer);
            texts.insert(hash.clone(), (older, newer));
            (hash, pair)
        })
        .collect();

    let mut labels: HashMap<Asked, OutdatedLabel> = HashMap::new();
    let mut unasked: Vec<Asked> = Vec::new();
    for hash in texts.keys() {
        for model in &cfg.judge_models {
            match index.outdated_label(key(hash, model, version))? {
                Some(label) => {
                    labels.insert((hash, model), label);
                }
                None => unasked.push((hash, model)),
            }
        }
    }
    log::info!(
        "cortex::outdated: {} candidate pair(s), {} judge call(s) to make",
        hashed.len(),
        unasked.len()
    );

    let mut report = OutdatedReport {
        pairs: hashed.len(),
        ..Default::default()
    };
    ask(&unasked, &texts, cfg.workers, judge, stop, |(hash, model), label| {
        report.judge_calls += 1;
        match label {
            Ok(label) => {
                index.put_outdated_label(key(hash, model, version), label, chrono::Utc::now().timestamp())?;
                labels.insert((hash, model), label);
            }
            Err(e) => {
                report.judge_failures += 1;
                log::warn!(
                    "cortex::outdated: {model} gave no label for pair {}: {e:#}",
                    &hash[..12]
                );
            }
        }
        if report.judge_calls.is_multiple_of(50) {
            log::info!("cortex::outdated: {}/{} call(s)", report.judge_calls, unasked.len());
        }
        Ok(())
    })?;
    if stop.is_stopped() {
        report.stopped = true;
        return Ok(report);
    }

    report.outdated = flagged(&hashed, &cfg.judge_models, &labels);
    let written = index.replace_note_outdated(&report.outdated)?;
    log::info!(
        "cortex::outdated: {written} note(s) flagged, {} call(s), {} failed",
        report.judge_calls,
        report.judge_failures
    );
    Ok(report)
}

fn key<'a>(pair_hash: &'a str, judge_model: &'a str, pattern_version: &'a str) -> JudgmentKey<'a> {
    JudgmentKey {
        pair_hash,
        judge_model,
        pattern_version,
    }
}

/// "Every model says so" is true of no models at all, and a blank model runs
/// fabric's default, which can move. Both would flag notes on nothing.
fn check_models(models: &[String]) -> Result<()> {
    if models.is_empty() {
        bail!("outdated.judge-models is empty: name at least one model");
    }
    if models.iter().any(|m| m.trim().is_empty()) {
        bail!("outdated.judge-models holds a blank model");
    }
    if models.iter().collect::<BTreeSet<_>>().len() != models.len() {
        bail!("outdated.judge-models names a model twice");
    }
    Ok(())
}

/// Judge `unasked` on `workers` threads and hand each answer to `on_answer` on
/// this thread, as it arrives. Each call is made once. No call starts after a
/// stop, or after `on_answer` failed.
fn ask<'a>(
    unasked: &[Asked<'a>],
    texts: &BTreeMap<String, Texts>,
    workers: usize,
    judge: &dyn OutdatedJudge,
    stop: &StopHandle,
    mut on_answer: impl FnMut(Asked<'a>, Result<OutdatedLabel>) -> Result<()>,
) -> Result<()> {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let (tx, rx) = mpsc::channel();
        for _ in 0..workers.min(unasked.len()) {
            let (tx, next) = (tx.clone(), &next);
            scope.spawn(move || {
                while !stop.is_stopped()
                    && let Some(&(hash, model)) = unasked.get(next.fetch_add(1, Ordering::Relaxed))
                {
                    let (older, newer) = &texts[hash];
                    if tx.send(((hash, model), judge.judge(model, older, newer))).is_err() {
                        return;
                    }
                }
            });
        }
        drop(tx);
        rx.into_iter().try_for_each(|(asked, label)| on_answer(asked, label))
    })
}

/// The notes every model calls outdated, each with its latest replacement.
/// `pairs` lists an older note's candidates by date, so the last one wins. A
/// replacement that is itself outdated is still the answer: chains stay.
fn flagged(
    pairs: &[(String, OutdatedPair)],
    models: &[String],
    labels: &HashMap<Asked, OutdatedLabel>,
) -> Vec<NoteOutdated> {
    let latest: BTreeMap<&str, &str> = pairs
        .iter()
        .filter(|(hash, _)| {
            models
                .iter()
                .all(|model| labels.get(&(hash.as_str(), model.as_str())) == Some(&OutdatedLabel::Outdated))
        })
        .map(|(_, pair)| (pair.older.path.as_str(), pair.newer.path.as_str()))
        .collect();
    latest
        .into_iter()
        .map(|(path, outdated_by)| NoteOutdated {
            path: path.to_string(),
            outdated_by: outdated_by.to_string(),
        })
        .collect()
}

#[cfg(test)]
mod tests;
