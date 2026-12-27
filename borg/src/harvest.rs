//! `sb borg harvest`: the pull-based ingestion source that reads clyde's
//! versioned session-export contract, selects the sessions worth remembering,
//! clusters them into thread notes, and manages the watermark / durable
//! identity that keeps the loop idempotent (design doc
//! `docs/design/2026-07-17-harvest-clyde-sessions.md`).
//!
//! Scope: export reader, selection gate, thread clustering, watermark +
//! re-appearance decisions, and the reject path (a `rejection.yml` + a
//! `rejected` receipts row keyed by a selection-time trace). It does NOT
//! distill or publish - that lives in `publish`. Where a re-appearance decision
//! needs the input body hash, fetching the body IS in scope (it is the identity
//! anchor); distillation is not.
//!
//! Module map:
//! - [`contract`] - the clyde export JSON types + the loud `parse_export` gate
//! - [`reader`] - the ONE coupling surface (shells out to clyde)
//! - [`select`] - the selection gate (`fn -> Result<(), RejectionRecord>`)
//! - [`cluster`] - deterministic `(cwd, git-branch) + gap` thread clustering
//! - [`watermark`] - the state file, exclusive lock, and re-appearance logic
//! - [`publish`] - fetch bodies + door capture + pipeline dispatch
//!   for every publishable `ThreadDecision`, then the post-publish watermark
//!   update
//! - [`identity`] - trace-keyed prior-note resolution (design doc
//!   `docs/design/2026-08-15-harvest-note-identity-trace-keyed-replace.md`),
//!   so a replay or crash recovery rewrites the note already produced instead
//!   of writing a sibling, and the session lookup a `--force` replace uses

pub mod cluster;
pub mod contract;
pub mod identity;
pub mod publish;
pub mod reader;
pub mod select;
pub mod timer;
pub mod watermark;

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{Duration, Utc};
use eyre::{Context, Result, bail};
use rusqlite::Connection;

use crate::config::HarvestConfig;
use crate::receipts;
use crate::stages::artifact::{ArtifactStore, FsArtifactStore};
use crate::trace;
use crate::types::{GateId, IngestMethod, RejectionRecord, StageKind};
use vault::receipts::ReceiptKind;

use cluster::{Thread, cluster_threads, split_by_owner};
use contract::{ParseRejection, SessionExport, SessionRecord};
use reader::ExportReader;
use select::{SelectionConfig, evaluate_selection};
use watermark::{PublishedEntry, Reappearance, WatermarkState, classify_reappearance, needs_body_fetch};

/// Runtime knobs for one harvest planning pass, resolved from `HarvestConfig`
/// (+ the per-invocation `--force`). Compiles the exclusion regexes and parses
/// the thread-window span ONCE, up front, so a malformed value fails loudly
/// before any clyde call rather than mid-loop.
#[derive(Debug)]
pub struct HarvestOpts {
    pub selection: SelectionConfig,
    pub thread_window: Duration,
    pub force: bool,
    /// With `force`: publish a second note and leave the session's own as it is.
    pub fork: bool,
    /// Primary session ids an interrupted `force` run already republished
    /// (`--resume-from`). `force` does not apply to them, so they follow the
    /// ordinary watermark rules.
    pub republished: HashSet<String>,
}

impl HarvestOpts {
    pub fn from_config(config: &HarvestConfig, force: bool, fork: bool) -> Result<Self> {
        log::debug!(
            "harvest::HarvestOpts::from_config: min_msgs={} thread_window={:?} force={force}",
            config.min_msgs,
            config.thread_window
        );
        let selection = SelectionConfig::compile(config.min_msgs, &config.exclude_patterns)?;
        let std_window = humantime::parse_duration(&config.thread_window).with_context(|| {
            format!(
                "harvest.thread-window {:?} is not a valid span (e.g. 2h, 90m)",
                config.thread_window
            )
        })?;
        let thread_window = Duration::from_std(std_window)
            .with_context(|| format!("harvest.thread-window {:?} out of range", config.thread_window))?;
        Ok(Self {
            selection,
            thread_window,
            force,
            fork,
            republished: HashSet::new(),
        })
    }
}

/// A per-thread decision: what harvest WOULD do with this thread this run.
/// `publish` consumes it to fetch bodies, distill, and publish (for `NewNote` /
/// `FollowUp`).
#[derive(Debug, Clone, PartialEq)]
pub struct ThreadDecision {
    /// The note's staging trace (the primary session's selection-time trace).
    pub trace_id: String,
    /// The primary (most-messages) session id - anchors `source:` + watermark.
    pub primary_id: String,
    /// Every member session id, in `created` order.
    pub member_ids: Vec<String>,
    /// Sum of member `n-msgs` - the watermark identity signal.
    pub total_msgs: i64,
    /// New note / follow-up / skip (with an optional in-place snapshot advance).
    pub decision: Reappearance,
    /// Rewrite the session's existing note in place, set from THIS thread's own
    /// `--force` without `--fork`. A session `--resume-from` skips is not
    /// forced, so when it has grown it is a follow-up and keeps its first note.
    pub replace: bool,
    /// Full bulk-metadata records for every member (repo, scope, title,
    /// duration, redaction-count, dates), in `created` order. `publish` needs
    /// these for `SessionMetadata`, the note's frontmatter (`repo:`,
    /// `scope:`/`redacted:` keys - tags-only-classification moved these
    /// off `scope-*`/`redacted-source` tags), and the thread footer, without
    /// re-deriving them from `member_ids`. Carries no `body` (bulk metadata
    /// only) - `publish` fetches transcript bodies separately.
    pub members: Vec<SessionRecord>,
}

/// A declined candidate: its selection-time trace and the full rejection
/// record (which becomes the `rejection.yml` and keys the `rejected` receipts
/// row).
#[derive(Debug, Clone, PartialEq)]
pub struct RejectionOutcome {
    pub session_id: String,
    pub trace_id: String,
    pub record: RejectionRecord,
}

/// The full plan for one harvest run. Side-effect free to compute: writing the
/// reject artifacts and advancing the state are separate, explicit steps
/// ([`write_rejections`], [`apply_plan_to_state`]).
#[derive(Debug, Clone, PartialEq)]
pub struct HarvestPlan {
    pub threads: Vec<ThreadDecision>,
    pub rejections: Vec<RejectionOutcome>,
    /// The export cursor this run consumed - the watermark advances to it.
    pub new_cursor: i64,
}

impl HarvestPlan {
    /// Threads that would land a note this run (new or follow-up).
    pub fn publishable(&self) -> impl Iterator<Item = &ThreadDecision> {
        self.threads.iter().filter(|t| !t.decision.is_skip())
    }
}

/// Plan one harvest run over an already-fetched bulk export. Generates a trace
/// per candidate at selection time (before any body fetch), runs the selection
/// gate, clusters survivors, and resolves each thread's re-appearance against
/// the watermark - fetching a body via `reader` ONLY on the deep-check path
/// (published id whose `n-msgs` changed). Pure with respect to disk: it neither
/// writes receipts/rejections nor saves state.
pub async fn plan_harvest<R: ExportReader>(
    reader: &R,
    export: SessionExport,
    opts: &HarvestOpts,
    state: &WatermarkState,
) -> Result<HarvestPlan> {
    log::debug!(
        "harvest::plan_harvest: cursor={} sessions={} force={}",
        export.cursor,
        export.sessions.len(),
        opts.force
    );

    let new_cursor = export.cursor;
    let mut rejections: Vec<RejectionOutcome> = Vec::new();
    let mut selected: Vec<SessionRecord> = Vec::new();
    let mut trace_by_id: BTreeMap<String, String> = BTreeMap::new();

    // Fail-closed guard against a duplicate `session_id` within one export.
    // clyde's schema declares `session_id TEXT NOT NULL UNIQUE` and the export
    // selects from `sessions` with no fan-out join, so a well-formed export
    // CANNOT contain the same id twice. A byte-identical duplicate (the
    // record equals the first occurrence in every field) collapses to one
    // candidate - harmless, logged at debug. ANY differing field on a repeated
    // id is an export-contract violation: refuse to guess which record is
    // authoritative (a "keep the one with more messages" merge rule was
    // specced and withdrawn - it would silently discard data and mask an
    // upstream export bug rather than surface it).
    let mut seen_sessions: HashMap<String, SessionRecord> = HashMap::new();
    let mut sessions: Vec<SessionRecord> = Vec::with_capacity(export.sessions.len());
    for record in export.sessions {
        match seen_sessions.get(&record.session_id) {
            Some(prior) if prior == &record => {
                log::debug!(
                    "harvest::plan_harvest: duplicate session_id={} in export, byte-identical to \
                     the first occurrence - collapsing to one candidate",
                    record.session_id
                );
            }
            Some(_) => {
                bail!(
                    "clyde session export: session_id {} appears twice with DIFFERING content - \
                     the export contract declares session_id UNIQUE (clyde sessions/src/db.rs); \
                     refusing to guess which record is authoritative rather than silently \
                     discarding one and masking an upstream export bug",
                    record.session_id
                );
            }
            None => {
                seen_sessions.insert(record.session_id.clone(), record.clone());
                sessions.push(record);
            }
        }
    }

    for record in sessions {
        // Trace generated at selection time (before any body fetch) so a
        // rejected candidate has a receipts key and a rejection.yml home.
        let trace_id = trace::generate(IngestMethod::Harvest);
        match evaluate_selection(&record, &opts.selection, &trace_id) {
            Ok(()) => {
                log::trace!(
                    "harvest::plan_harvest: selected session={} trace={trace_id}",
                    record.session_id
                );
                trace_by_id.insert(record.session_id.clone(), trace_id);
                selected.push(record);
            }
            Err(rejection) => {
                log::trace!(
                    "harvest::plan_harvest: rejected session={} trace={trace_id}",
                    record.session_id
                );
                rejections.push(RejectionOutcome {
                    session_id: record.session_id,
                    trace_id,
                    record: *rejection,
                });
            }
        }
    }

    let threads = split_by_owner(cluster_threads(&selected, opts.thread_window)?, |id| {
        state.published.contains_key(id)
    });

    let mut decisions: Vec<ThreadDecision> = Vec::with_capacity(threads.len());
    for thread in &threads {
        let primary = thread.primary();
        let force = opts.force && !opts.republished.contains(&primary.session_id);
        let decision = decide_thread(reader, thread, state, force).await?;
        let trace_id = trace_by_id
            .get(&primary.session_id)
            .cloned()
            .unwrap_or_else(|| trace::generate(IngestMethod::Harvest));
        decisions.push(ThreadDecision {
            trace_id,
            primary_id: primary.session_id.clone(),
            member_ids: thread.member_ids(),
            total_msgs: thread.total_msgs(),
            decision,
            replace: force && !opts.fork,
            members: thread.members.clone(),
        });
    }

    log::debug!(
        "harvest::plan_harvest: threads={} rejections={} new_cursor={new_cursor}",
        decisions.len(),
        rejections.len()
    );
    Ok(HarvestPlan {
        threads: decisions,
        rejections,
        new_cursor,
    })
}

/// Resolve one thread's re-appearance against the watermark. The cheap filter
/// (`n-msgs` unchanged) short-circuits without a body fetch; only a changed
/// `n-msgs` on a published id triggers the body fetch + hash.
async fn decide_thread<R: ExportReader>(
    reader: &R,
    thread: &Thread,
    state: &WatermarkState,
    force: bool,
) -> Result<Reappearance> {
    let primary_id = &thread.primary().session_id;
    let prior = state.published.get(primary_id);
    let total_msgs = thread.total_msgs();
    log::debug!(
        "harvest::decide_thread: primary={primary_id} members={} total_msgs={total_msgs} published={} force={force}",
        thread.members.len(),
        prior.is_some()
    );

    let fresh_hash = if needs_body_fetch(prior, total_msgs, force) {
        Some(fetch_thread_hash(reader, thread).await?)
    } else {
        None
    };
    Ok(classify_reappearance(prior, total_msgs, fresh_hash.as_deref(), force))
}

/// Primary ids whose current note was published at or after `cutoff` (a
/// receipts timestamp): what an interrupted `--force` run already finished.
fn republished_since(conn: &Connection, state: &WatermarkState, cutoff: &str) -> Result<HashSet<String>> {
    let mut done = HashSet::new();
    for (primary_id, entry) in &state.published {
        let Some(trace_id) = entry.trace.as_deref() else {
            continue;
        };
        let landed = receipts::get(conn, trace_id)?.is_some_and(|row| {
            row.status == "succeeded" && row.terminal_at.as_deref().is_some_and(|terminal| terminal >= cutoff)
        });
        if landed {
            done.insert(primary_id.clone());
        }
    }
    log::info!(
        "harvest::republished_since: {} session(s) already republished since {cutoff}",
        done.len()
    );
    Ok(done)
}

/// Fetch every member's body via the reader, render the canonical thread body,
/// and hash it. This is the identity anchor for the deep re-appearance check.
async fn fetch_thread_hash<R: ExportReader>(reader: &R, thread: &Thread) -> Result<String> {
    log::debug!(
        "harvest::fetch_thread_hash: primary={} members={}",
        thread.primary().session_id,
        thread.members.len()
    );
    let mut member_bodies: Vec<(String, Vec<contract::BodyMessage>)> = Vec::with_capacity(thread.members.len());
    for member in &thread.members {
        let full = reader.export_with_body(&member.session_id).await?;
        member_bodies.push((member.session_id.clone(), full.body.unwrap_or_default()));
    }
    let text = watermark::thread_body_text(&member_bodies);
    Ok(watermark::body_hash(&text))
}

/// Convert a per-record [`ParseRejection`] (minted at the clyde-contract parse
/// boundary) into the same [`RejectionOutcome`] shape a selection rejection
/// takes, so both flow through the ONE durable [`write_rejections`] path
/// (`received->rejected` receipt + `rejection.yml`). The receipt is keyed by
/// the recovered `session_id` (via `source: clyde://<id>`); when the id itself
/// was unreadable, the byte-position-equivalent element `index` keys it instead
/// so a skip is never anonymous. Distinct `GateId::Parse` (not `Selection`) so
/// the `rejection.yml` tells the truth about which gate declined.
fn parse_rejection_to_outcome(rej: &ParseRejection) -> RejectionOutcome {
    let trace_id = trace::generate(IngestMethod::Harvest);
    let session_id = rej
        .session_id
        .clone()
        .unwrap_or_else(|| format!("parse-index-{}", rej.index));
    let source = rej.session_id.as_ref().map(|id| format!("clyde://{id}"));
    log::debug!(
        "harvest::parse_rejection_to_outcome: trace={trace_id} session={session_id} index={} source={source:?}",
        rej.index
    );
    RejectionOutcome {
        session_id,
        trace_id: trace_id.clone(),
        record: RejectionRecord {
            trace: trace_id,
            stage: StageKind::Raw,
            gate: GateId::Parse,
            reason: rej.reason.clone(),
            rejected_at: Utc::now().to_rfc3339(),
            raw_artifact: None,
            source,
            domain: None,
            blocklist_updated: false,
            retriable_after: None,
        },
    }
}

/// Commit the reject artifacts: for each rejection, promote a `received`
/// receipts row to `rejected` (`ReceiptStatus::Rejected`, `GateId::Selection`
/// or `GateId::Parse`) and write its `rejection.yml`. Keyed by the
/// selection-time (or parse-time) trace.
///
/// clyde offers a declined session again on later runs. A session already
/// rejected for the same reason keeps its row and trace, dated now, so the
/// table holds one row per session and reason.
///
/// Both writes are attempted per rejection; a failure on one is logged and does
/// not abort the rest (a reject is bookkeeping, never a reason to lose the run).
pub fn write_rejections(store: &FsArtifactStore, conn: &Connection, rejections: &[RejectionOutcome]) -> Result<()> {
    log::debug!("harvest::write_rejections: count={}", rejections.len());
    let mut known = receipts::harvest_rejects(conn)?;
    let mut repeats = 0_usize;
    for rej in rejections {
        let raw_input = rej.record.source.clone().unwrap_or_else(|| rej.session_id.clone());
        let key = (raw_input, rej.record.reason.clone());
        let mut record = rej.record.clone();
        if let Some(trace_id) = known.get(&key) {
            repeats += 1;
            record.trace = trace_id.clone();
            if let Err(e) = receipts::touch_rejected(conn, trace_id) {
                log::error!("harvest::write_rejections: touch_rejected failed trace={trace_id}: {e:#}");
            }
        } else {
            // received -> rejected: the row must exist in 'received' before
            // mark_rejected can transition it (the state machine's guard).
            if let Err(e) =
                receipts::record_received(conn, &rej.trace_id, IngestMethod::Harvest, ReceiptKind::Session, &key.0)
            {
                log::error!(
                    "harvest::write_rejections: record_received failed trace={}: {e:#}",
                    rej.trace_id
                );
                continue;
            }
            match receipts::mark_rejected(conn, &rej.trace_id, &rej.record.reason) {
                Ok(_) => {
                    known.insert(key, rej.trace_id.clone());
                }
                Err(e) => log::error!(
                    "harvest::write_rejections: mark_rejected failed trace={}: {e:#}",
                    rej.trace_id
                ),
            }
        }
        if let Err(e) = store.write_rejection(&record.trace, &record) {
            log::error!(
                "harvest::write_rejections: rejection.yml write failed trace={}: {e:#}",
                record.trace
            );
        }
    }
    log::info!(
        "harvest::write_rejections: {} new, {repeats} already on record",
        rejections.len() - repeats
    );
    Ok(())
}

/// Advance the watermark for one committed run: bump the cursor and apply any
/// in-place snapshot advances from `Skip` decisions (an unchanged re-appear
/// whose `n-msgs` grew). `NewNote` / `FollowUp` snapshots are written by Phase
/// 5 AFTER publish (they need the landed note path), so this step does not
/// touch them.
pub fn apply_plan_to_state(mut state: WatermarkState, plan: &HarvestPlan) -> WatermarkState {
    log::debug!(
        "harvest::apply_plan_to_state: new_cursor={} threads={}",
        plan.new_cursor,
        plan.threads.len()
    );
    state.cursor = Some(plan.new_cursor);
    for thread in &plan.threads {
        if let Reappearance::Skip {
            snapshot_update: Some(entry),
        } = &thread.decision
        {
            log::trace!(
                "harvest::apply_plan_to_state: advancing snapshot for {} n_msgs={}",
                thread.primary_id,
                entry.n_msgs
            );
            state.published.insert(thread.primary_id.clone(), entry.clone());
        }
    }
    state
}

/// Convenience: record a freshly published thread's snapshot (the `publish`
/// wiring seam). Kept here so the published-entry shape lives with the watermark
/// logic rather than being reconstructed in the pipeline. `trace_id` (from the
/// trace-keyed-replace design) is the reader the follow-up
/// back-link resolves through instead of trusting a stale `note_path`.
pub fn record_published(
    state: &mut WatermarkState,
    primary_id: &str,
    note_path: &str,
    total_msgs: i64,
    body_hash: &str,
    trace_id: &str,
) {
    log::debug!(
        "harvest::record_published: primary={primary_id} note_path={note_path} n_msgs={total_msgs} trace={trace_id}"
    );
    state.published.insert(
        primary_id.to_string(),
        PublishedEntry {
            note_path: note_path.to_string(),
            n_msgs: total_msgs,
            body_hash: body_hash.to_string(),
            trace: Some(trace_id.to_string()),
        },
    );
}

/// Staged filename holding a session thread's member records, so
/// `replay --from-stage 2` can re-derive the note from the staged transcript
/// without re-fetching from clyde. This is the concrete "thread export
/// metadata" staged artifact the Data Model calls for (the generic envelope
/// is staged separately from these thread-specific records).
pub const SESSION_REPLAY_META_FILE: &str = "members.yml";

/// The thread-level metadata staged alongside `body.txt`, sufficient to
/// reconstruct [`crate::pipeline::session::process_session`]'s inputs on a
/// stage-2 replay. Full `SessionRecord`s (not just the `SessionPayload` in
/// `distilled.yml`) because the publish path derives scope + redaction tags
/// and the thread footer from them.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SessionReplayMeta {
    pub members: Vec<SessionRecord>,
    pub primary_id: String,
    #[serde(default)]
    pub body_truncated: bool,
}

/// The outcome of one harvest run, returned to the CLI/timer for display.
/// Libraries return typed data; only `sb` prints (borg house rule).
#[derive(Debug)]
pub struct HarvestReport {
    /// Whether this was a dry run (nothing written: no notes, no receipts
    /// mutations, no reject artifacts, no watermark advance).
    pub dry_run: bool,
    /// The computed plan (selections, rejections, and the run's cursor).
    pub plan: HarvestPlan,
    /// Per-record parse rejections skipped at the clyde-contract boundary
    /// (malformed `sessions[]` elements). On a LIVE run each has a durable
    /// `received->rejected` receipt written before the watermark advanced; on a
    /// dry run these are WARN-only (nothing persisted), surfaced here for the
    /// operator's dry-run soak review.
    pub parse_rejections: Vec<ParseRejection>,
    /// One publish outcome per publishable thread. Empty on a dry run.
    pub outcomes: Vec<publish::PublishOutcome>,
}

/// One invocation's overrides, as the CLI collects them.
#[derive(Debug, Clone, Default)]
pub struct RunArgs {
    pub since: Option<String>,
    pub limit: Option<usize>,
    pub force: bool,
    pub fork: bool,
    /// Continue an interrupted `force` run that started at this time: sessions
    /// republished since then are not republished again.
    pub resume_from: Option<String>,
    pub dry_run: bool,
    pub dormant_after: Option<String>,
}

/// The one core harvest run, shared by `sb borg harvest` and the nightly timer
/// ("on-demand and scheduled share one core", design doc Architecture).
/// Acquires the exclusive state lock (loud [`watermark::HarvestLockHeld`] on
/// contention so a timer run and a hand-run never race the cursor), resolves
/// the cursor/since window, fetches the bulk export, plans, and - unless
/// `dry_run` - writes reject artifacts, publishes every publishable thread,
/// and advances the watermark atomically.
///
/// Window precedence (design doc): an explicit `since` (deliberate backfill)
/// wins; else a stored cursor (steady state); else the first-run
/// `harvest.initial-since`. `limit` caps the clyde export page - lossless
/// because clyde's paging is gap-free, so the cursor advances only over the
/// returned rows.
pub async fn run(config: &crate::config::Config, args: RunArgs) -> Result<HarvestReport> {
    let state_path = vault::paths::borg_harvest_state();
    // Dormancy precedence: CLI flag / env override > harvest.dormant-after
    // config (whose default matches clyde's own 7d).
    let dormant_after = args
        .dormant_after
        .clone()
        .unwrap_or_else(|| config.harvest.dormant_after.clone());
    let reader = reader::ClydeExportReader::new(config.harvest.clyde_binary.clone()).with_dormant_after(dormant_after);
    run_with(&reader, config, &state_path, args).await
}

/// The injectable core behind [`run`] (generic over the reader + explicit
/// state path) so it can be driven with a fake reader and a temp state path in
/// tests. `run` supplies the production `ClydeExportReader` and the
/// `vault::paths` state path.
pub async fn run_with<R: ExportReader>(
    reader: &R,
    config: &crate::config::Config,
    state_path: &std::path::Path,
    args: RunArgs,
) -> Result<HarvestReport> {
    log::debug!("harvest::run_with: state_path={} args={args:?}", state_path.display());
    let RunArgs {
        since,
        limit,
        force,
        fork,
        resume_from,
        dry_run,
        dormant_after: _,
    } = args;
    if force && !fork && !config.staging.enabled {
        bail!("harvest: --force overwrites notes and saves each one to staging first, so staging.enabled must be true");
    }
    let mut opts = HarvestOpts::from_config(&config.harvest, force, fork)?;
    let resume_cutoff = resume_from
        .map(|from| receipts::parse_since(&from, Utc::now()).context("--resume-from"))
        .transpose()?;
    // Exclusive lock held for the whole run (RAII drop on return / process
    // exit). A second concurrent invocation fails loudly rather than racing.
    let _lock = watermark::acquire_lock(state_path)?;
    let state = WatermarkState::load(state_path)?;

    let (cursor, since_arg) = if let Some(s) = since.as_deref() {
        (None, Some(s.to_string()))
    } else if let Some(c) = state.cursor {
        (Some(c), None)
    } else {
        (None, Some(config.harvest.initial_since.clone()))
    };
    log::debug!("harvest::run: fetching bulk export cursor={cursor:?} since={since_arg:?} limit={limit:?}");
    // Only a deliberate `--since` backfill reads archived sessions. clyde bumps a
    // session's revision when it archives it, so on a cursor run an old thread's
    // secondary member could come back alone and publish as a duplicate note.
    let include_archived = since.is_some();
    let parsed = reader
        .export_bulk(cursor, since_arg.as_deref(), limit, include_archived)
        .await?;
    let parse_rejections = parsed.rejections;

    if let Some(cutoff) = resume_cutoff {
        opts.republished = republished_since(&receipts::open_default()?, &state, &cutoff)?;
    }
    let plan = plan_harvest(reader, parsed.export, &opts, &state).await?;

    if dry_run {
        // Dry-run persists NOTHING and advances no watermark, so a WARN-only
        // parse skip is safe by construction (already logged in parse_export).
        // No receipt is forced here.
        log::info!(
            "harvest::run: dry-run - {} publishable / {} rejected / {} unparseable (no writes)",
            plan.publishable().count(),
            plan.rejections.len(),
            parse_rejections.len()
        );
        return Ok(HarvestReport {
            dry_run: true,
            plan,
            parse_rejections,
            outcomes: Vec::new(),
        });
    }

    // Live: reject artifacts first (rejection.yml + `rejected` receipts row),
    // then publish, then advance the watermark. The DURABLE ordering guarantee
    // (harvest-completion design, Resolved Decision "Per-record parse skip must
    // be DURABLE"): every parse-skip receipt is written HERE, before
    // `state.save` advances the cursor below - so a skipped record can never be
    // stepped over by an advancing watermark and lost forever. publish_plan
    // writes the NewNote/FollowUp published snapshots; apply_plan_to_state
    // bumps the cursor and applies Skip snapshot advances.
    let store = FsArtifactStore::from_config(&config.staging);
    let conn = receipts::open_default()?;
    let parse_outcomes: Vec<RejectionOutcome> = parse_rejections.iter().map(parse_rejection_to_outcome).collect();
    write_rejections(&store, &conn, &parse_outcomes)?;
    write_rejections(&store, &conn, &plan.rejections)?;

    let (state, outcomes) = publish::publish_plan(reader, config, &plan, state, state_path).await;
    let state = apply_plan_to_state(state, &plan);
    state.save(state_path)?;

    let failed = publish::count_failed(&outcomes);
    log::info!(
        "harvest::run: published {} thread(s), {failed} failed, {} rejected, {} unparseable, cursor -> {}",
        outcomes.len() - failed,
        plan.rejections.len(),
        parse_rejections.len(),
        plan.new_cursor
    );
    Ok(HarvestReport {
        dry_run: false,
        plan,
        parse_rejections,
        outcomes,
    })
}

/// Shared XDG_DATA_HOME serialization lock for harvest tests that redirect the
/// data dir at a tempdir (env-var mutation is not parallel-safe; rust.md
/// "Platform path testing"). ONE lock across `harvest::tests` and
/// `harvest::publish::tests` so those two never redirect XDG - and thus the
/// receipts DB / staging root - concurrently. Held across `.await` while the
/// test drives real async work, so it is a `tokio::sync::Mutex` (a std Mutex
/// across `.await` is a `clippy::await_holding_lock` deny).
#[cfg(test)]
pub(crate) static TEST_XDG_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Run `body` with `XDG_DATA_HOME` pointed at `data_home`, restoring it after.
/// Serialized on the shared XDG test lock because the receipts DB path is
/// resolved from the process environment.
#[cfg(test)]
pub(crate) async fn with_xdg_data_home<F, Fut>(data_home: &std::path::Path, body: F)
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let _guard = crate::harvest::TEST_XDG_LOCK.lock().await;
    let prior = std::env::var("XDG_DATA_HOME").ok();
    unsafe { std::env::set_var("XDG_DATA_HOME", data_home) };
    let _xdg_sandbox = crate::receipts::sandbox::enter();
    body().await;
    match prior {
        Some(v) => unsafe { std::env::set_var("XDG_DATA_HOME", v) },
        None => unsafe { std::env::remove_var("XDG_DATA_HOME") },
    }
}

#[cfg(test)]
mod tests;
