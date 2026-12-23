//! Replay: re-run the ingestion pipeline against existing traces or
//! vault notes. Supports replaying by trace-id, replaying all rejected
//! traces within a time window, and bootstrap-from-vault replay that
//! re-fetches a pre-staging note by reading its frontmatter.

use chrono::{Duration, Utc};
use eyre::{Context, Result, bail};
use std::path::{Path, PathBuf};
use vault::daemon::client::{DaemonClient, DaemonError};

use crate::config::Config;
use crate::stages::artifact::{ArtifactStore, FsArtifactStore};
use crate::types::{IngestKind, IngestMethod, IngestResult, IngestStatus, TraceFilter};

#[derive(Debug, Default)]
pub struct ReplayOptions {
    pub trace_id: Option<String>,
    pub from_stage: u8,
    pub since: Option<String>,
    pub rejected: bool,
    pub bootstrap_from_vault: bool,
    pub note: Option<PathBuf>,
    pub dry_run: bool,
    /// Session replay: rewrite only the note this trace produced, and leave the
    /// session's other notes.
    pub fork: bool,
}

/// Parse a duration expression ("7d", "24h", "30m") into a Duration.
pub fn parse_duration(s: &str) -> Result<Duration> {
    let s = s.trim();
    if s.is_empty() {
        bail!("empty duration");
    }
    // Split off the trailing unit character at a char boundary; the unit is
    // always the last char. `split_at(len - 1)` panicked when the last char
    // was multi-byte (e.g. a malformed "5é"), before the unit check could
    // reject it.
    let split = s.char_indices().next_back().map(|(i, _)| i).unwrap_or(0);
    let (num_part, unit_part) = s.split_at(split);
    let num: i64 = num_part
        .parse()
        .with_context(|| format!("invalid duration number: {s}"))?;
    match unit_part {
        "d" => Ok(Duration::days(num)),
        "h" => Ok(Duration::hours(num)),
        "m" => Ok(Duration::minutes(num)),
        "s" => Ok(Duration::seconds(num)),
        _ => bail!("unknown duration unit in {s}: expected d|h|m|s"),
    }
}

/// Read a vault note's frontmatter and return the `method:` value, if any.
pub fn read_method_from_note(note_path: &Path) -> Result<Option<String>> {
    let text = std::fs::read_to_string(note_path).with_context(|| format!("read note {}", note_path.display()))?;
    let Some(frontmatter) = extract_frontmatter(&text) else {
        return Ok(None);
    };
    for line in frontmatter.lines() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("method:") {
            let value = rest.trim().trim_matches('"').trim_matches('\'').to_string();
            if !value.is_empty() {
                return Ok(Some(value));
            }
        }
    }
    Ok(None)
}

/// Read a vault note's frontmatter and return the `source:` URL, if any.
pub fn read_source_from_note(note_path: &Path) -> Result<String> {
    let text = std::fs::read_to_string(note_path).with_context(|| format!("read note {}", note_path.display()))?;
    let Some(frontmatter) = extract_frontmatter(&text) else {
        bail!("note {} has no YAML frontmatter", note_path.display());
    };
    for line in frontmatter.lines() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("source:") {
            let value = rest.trim().trim_matches('"').trim_matches('\'').to_string();
            if value.is_empty() {
                bail!("note {} has empty source field", note_path.display());
            }
            return Ok(value);
        }
    }
    bail!("note {} has no source: frontmatter field", note_path.display());
}

fn extract_frontmatter(text: &str) -> Option<&str> {
    vault::frontmatter::split_raw(text).map(|(fm, _body)| fm)
}

/// Outcome of a `borg replay` run. The actual per-trace results stream
/// through the `ReplayEvent` callback (sequential HTTP per trace, per
/// architect Alternative 3); the report holds only the mode summary
/// and aggregate counts sb prints at the end if it wants.
#[derive(Debug)]
pub struct ReplayReport {
    pub mode: ReplayMode,
    pub dry_run: bool,
    pub attempted: usize,
    pub succeeded: usize,
    pub failed: usize,
    /// Outdated session traces a bulk replay left alone ([`OutdatedTrace`]).
    /// They count in `attempted`, never in `failed`.
    pub skipped: usize,
}

/// A stage-2 replay without `--fork` was asked for a trace that did not produce
/// the session's current note, so it would overwrite that note with another
/// transcript. A typed error, so a bulk replay can tell it from a failure.
#[derive(Debug)]
pub struct OutdatedTrace {
    pub trace_id: String,
    /// The session's current note.
    pub note: PathBuf,
    /// The trace that note records. `None` when it has no `trace:`, which
    /// proves nothing about where it came from.
    pub current: Option<String>,
}

impl std::fmt::Display for OutdatedTrace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            trace_id,
            note,
            current,
        } = self;
        let note = note.display();
        match current {
            Some(current) => write!(
                f,
                "trace {trace_id} is outdated: the session's current note came from trace {current} ({note}); \
                 replay {current}, or pass --fork to publish {trace_id} as a second note"
            ),
            None => write!(
                f,
                "trace {trace_id} cannot be shown to be current: the session's note records no trace ({note}); \
                 pass --fork to publish {trace_id} as a second note, or rewrite the note with \
                 `sb borg harvest --force`"
            ),
        }
    }
}

impl std::error::Error for OutdatedTrace {}

#[derive(Debug)]
pub enum ReplayMode {
    Bootstrap,
    Trace,
    Matching { count: usize },
}

/// Live-progress event emitted by `replay::run`. Variants are typed so
/// no pre-formatted text crosses the lib boundary.
#[derive(Debug)]
pub enum ReplayEvent {
    BootstrapHeader {
        note_path: PathBuf,
        source: String,
        method: String,
    },
    TraceHeader {
        trace_id: String,
        source: String,
    },
    MatchingHeader {
        count: usize,
    },
    NoMatches,
    DryRunBootstrap {
        source: String,
    },
    DryRunTrace,
    ResultOk {
        title: Option<String>,
    },
    ResultDuplicate {
        original_date: String,
    },
    ResultFailed {
        reason: String,
    },
    ResultQueued,
    ResultOther {
        description: String,
    },
    MatchingItemError {
        trace_id: String,
        error: String,
    },
    /// A bulk replay left an outdated trace alone.
    MatchingItemSkipped(OutdatedTrace),
}

/// Dispatch a replay based on the options provided. Streams progress
/// events through `progress`; returns the typed `ReplayReport` once the
/// dispatch finishes (or pass `|_| {}` to ignore events).
pub async fn run(
    config: Config,
    opts: ReplayOptions,
    mut progress: impl FnMut(&ReplayEvent) + Send,
) -> Result<ReplayReport> {
    // Highest priority: bootstrap-from-vault
    if opts.bootstrap_from_vault {
        let Some(note_path) = opts.note.as_ref() else {
            bail!("--bootstrap-from-vault requires --note <path>");
        };
        return bootstrap_note(&config, note_path, opts.dry_run, &mut progress).await;
    }

    // Next: specific trace
    if let Some(trace_id) = &opts.trace_id {
        return replay_trace_top(
            &config,
            trace_id,
            opts.from_stage,
            opts.dry_run,
            opts.fork,
            &mut progress,
        )
        .await;
    }

    // Next: filter over traces in the store
    if opts.rejected || opts.since.is_some() {
        return replay_matching(&config, &opts, &mut progress).await;
    }

    bail!("replay: must provide a trace_id, --since, --rejected, or --bootstrap-from-vault --note");
}

async fn bootstrap_note(
    config: &Config,
    note_path: &Path,
    dry_run: bool,
    progress: &mut (impl FnMut(&ReplayEvent) + ?Sized),
) -> Result<ReplayReport> {
    let source =
        read_source_from_note(note_path).with_context(|| format!("extract source from {}", note_path.display()))?;
    let method = read_method_from_note(note_path)?.unwrap_or_else(|| "cli".to_string());
    progress(&ReplayEvent::BootstrapHeader {
        note_path: note_path.to_path_buf(),
        source: source.clone(),
        method: method.clone(),
    });
    if dry_run {
        progress(&ReplayEvent::DryRunBootstrap { source });
        return Ok(ReplayReport {
            mode: ReplayMode::Bootstrap,
            dry_run: true,
            attempted: 1,
            succeeded: 0,
            failed: 0,
            skipped: 0,
        });
    }
    let note = capture_note_from_note(note_path)?;
    let result = reingest_via_daemon(config, &source, &method, note.as_deref()).await?;
    let (succeeded, failed) = emit_result_event(progress, &result.status, &result.title);
    Ok(ReplayReport {
        mode: ReplayMode::Bootstrap,
        dry_run: false,
        attempted: 1,
        succeeded,
        failed,
        skipped: 0,
    })
}

fn emit_result_event(
    progress: &mut (impl FnMut(&ReplayEvent) + ?Sized),
    status: &IngestStatus,
    title: &Option<String>,
) -> (usize, usize) {
    match status {
        IngestStatus::Completed => {
            progress(&ReplayEvent::ResultOk { title: title.clone() });
            (1, 0)
        }
        IngestStatus::Duplicate { original_date } => {
            progress(&ReplayEvent::ResultDuplicate {
                original_date: original_date.clone(),
            });
            (1, 0)
        }
        IngestStatus::Failed { reason } => {
            progress(&ReplayEvent::ResultFailed { reason: reason.clone() });
            (0, 1)
        }
        IngestStatus::Queued => {
            progress(&ReplayEvent::ResultQueued);
            (0, 0)
        }
    }
}

/// Grace added to the pipeline hard timeout before replay gives up polling a
/// trace's terminal state - a trace cannot legitimately stay non-terminal past
/// `hard_timeout + watchdog grace`, so polling beyond that means the daemon
/// crashed; stop rather than hang replay forever.
const POLL_GRACE_SECS: u64 = 90;
/// Interval between `/trace/{id}` polls.
const POLL_INTERVAL_SECS: u64 = 2;

/// The `/ingest` body a replay POSTs. `note` rides only when there is one, so a
/// bare-URL replay is byte-identical to what it was before `--note` existed.
fn replay_body(url: &str, method: &str, note: Option<&str>) -> serde_json::Value {
    let mut body = serde_json::json!({
        "url": url,
        "tags": [],
        "force": true,
        "method": method,
    });
    if let Some(note) = note {
        body["note"] = serde_json::Value::String(note.to_string());
    }
    body
}

/// The capture note a replay of `trace_id` must re-send: the note Stage 0
/// recorded in the envelope (a failed trace never published, so intake is the
/// only record), else the `capture-note:` of the note the trace published.
fn replay_note(config: &Config, envelope: &crate::types::Envelope, trace_id: &str) -> Result<Option<String>> {
    if let Some(note) = crate::stages::raw::envelope_capture_note(envelope) {
        return Ok(Some(note));
    }
    published_capture_note(config, trace_id)
}

/// The capture note a re-POST of `trace_id` must carry, by the same rule a
/// replay uses ([`replay_note`]): the staged envelope's note, else the
/// published note's `capture-note:`. `sb borg eval --remediate` sends it so
/// the re-distill sees the operator's stated intent.
pub fn capture_note_for(config: &Config, trace_id: &str) -> Result<Option<String>> {
    log::debug!("replay::capture_note_for: trace={trace_id}");
    let store = FsArtifactStore::from_config(&config.staging);
    if config.staging.enabled && store.has_trace(trace_id)? {
        let envelope = store.read_envelope(trace_id)?;
        return replay_note(config, &envelope, trace_id);
    }
    published_capture_note(config, trace_id)
}

/// `capture-note:` of the vault note `trace_id` published, if one exists.
fn published_capture_note(config: &Config, trace_id: &str) -> Result<Option<String>> {
    let vault_root = config.vault_root()?;
    let notes = vault::note::scan_vault(&vault_root, &vault::config::ScanConfig::default())
        .with_context(|| format!("replay: scan vault {} for trace {trace_id}", vault_root.display()))?;
    let index = vault::identity::NoteIndex::build(&notes);
    let Some(note) = index.resolve_trace(trace_id) else {
        return Ok(None);
    };
    capture_note_from_note(&vault_root.join(&note.path))
}

/// Read the `capture-note:` frontmatter value of a published note.
fn capture_note_from_note(note_path: &Path) -> Result<Option<String>> {
    let fields = crate::pipeline::read_preserved_fields(note_path)?;
    Ok(fields.into_iter().find_map(|(key, value)| match value {
        crate::pipeline::FieldValue::Scalar(s) if key == crate::markdown::CAPTURE_NOTE_KEY => Some(s),
        _ => None,
    }))
}

async fn reingest_via_daemon(config: &Config, url: &str, method: &str, note: Option<&str>) -> Result<IngestResult> {
    let daemon = DaemonClient::new(&config.hotkey, config.server.auth_token.as_deref())?;
    let body = replay_body(url, method, note);
    let response = daemon
        .post_json("/ingest", &body)
        .await
        .with_context(|| format!("reingest HTTP call to {}", daemon.addr()))?;
    let result: IngestResult = daemon.json("/ingest", response).await?;

    // The daemon dispatches the pipeline in the background and answers
    // `Queued` immediately. Poll `/trace/{id}` for the terminal state so the
    // caller gets real success/failure counts AND so replay paces one entry
    // at a time (the documented sequential pacing - without the poll it
    // silently became enqueue-everything).
    match (&result.status, result.trace_id.as_deref()) {
        (IngestStatus::Queued, Some(trace_id)) => match poll_trace_terminal(config, &daemon, trace_id).await? {
            PollOutcome::Terminal(terminal) => Ok(terminal),
            PollOutcome::CeilingReached => Ok(ceiling_failure(trace_id)),
        },
        _ => Ok(result),
    }
}

/// How [`poll_trace_terminal`] ended: the trace reached a terminal state, or
/// the polling ceiling elapsed first (the trace may still be queued or
/// running on the daemon). Kept apart so a caller can tell "the run failed"
/// from "I stopped waiting".
#[derive(Debug)]
pub(crate) enum PollOutcome {
    Terminal(IngestResult),
    CeilingReached,
}

/// The `Failed` result replay and reingest report when the polling ceiling
/// elapses: the reason both have always printed for it.
pub(crate) fn ceiling_failure(trace_id: &str) -> IngestResult {
    IngestResult {
        status: IngestStatus::Failed {
            reason: "trace did not reach a terminal state within the polling ceiling".to_string(),
        },
        trace_id: Some(trace_id.to_string()),
        ..Default::default()
    }
}

/// A failed trace's reason as the client reports it: the stage, then the
/// failure's own text when the daemon sends it (a paused YouTube breaker is
/// only visible in the text).
pub(crate) fn failed_trace_reason(stage: Option<String>, reason: Option<String>) -> String {
    match (stage, reason) {
        (Some(stage), Some(reason)) => format!("{stage}: {reason}"),
        (stage, reason) => stage.or(reason).unwrap_or_else(|| "failed".to_string()),
    }
}

/// Poll `GET /trace/{trace_id}` until the receipts row reaches a terminal
/// state, or the polling ceiling (`hard_timeout + POLL_GRACE_SECS`) elapses.
/// Shared by replay (`reingest_via_daemon`) and `crate::reingest`.
pub(crate) async fn poll_trace_terminal(config: &Config, daemon: &DaemonClient, trace_id: &str) -> Result<PollOutcome> {
    poll_trace_terminal_within(daemon, trace_id, polling_ceiling(config), poll_interval()).await
}

/// The default ceiling: the pipeline's hard timeout plus [`POLL_GRACE_SECS`].
pub(crate) fn polling_ceiling(config: &Config) -> std::time::Duration {
    std::time::Duration::from_secs(config.pipeline.hard_timeout_secs + POLL_GRACE_SECS)
}

/// The default gap between `/trace/{id}` polls.
pub(crate) fn poll_interval() -> std::time::Duration {
    std::time::Duration::from_secs(POLL_INTERVAL_SECS)
}

/// [`poll_trace_terminal`] with the ceiling and interval named, so a caller
/// (and a test) can bound the wait without the pipeline's hard timeout.
pub(crate) async fn poll_trace_terminal_within(
    daemon: &DaemonClient,
    trace_id: &str,
    ceiling: std::time::Duration,
    interval: std::time::Duration,
) -> Result<PollOutcome> {
    let path = format!("/trace/{trace_id}");
    let start = std::time::Instant::now();
    loop {
        let polled = match daemon.get(&path, &[], None).await {
            Ok(resp) => daemon.json::<crate::routes::TraceStateResponse>(&path, resp).await,
            Err(e) => Err(e),
        };
        match polled {
            Ok(body) => {
                match body.status.as_deref() {
                    Some("succeeded") => {
                        return Ok(PollOutcome::Terminal(IngestResult {
                            status: IngestStatus::Completed,
                            note_path: body.note_path,
                            trace_id: Some(trace_id.to_string()),
                            ..Default::default()
                        }));
                    }
                    Some("failed") => {
                        let reason = failed_trace_reason(body.failure_stage, body.failure_reason);
                        return Ok(PollOutcome::Terminal(IngestResult {
                            status: IngestStatus::Failed { reason },
                            trace_id: Some(trace_id.to_string()),
                            ..Default::default()
                        }));
                    }
                    // Still `received`; keep polling.
                    _ => {}
                }
            }
            // A 200 whose body is not a trace state is a contract break, not a
            // transient: stop instead of polling to the ceiling.
            Err(e @ DaemonError::Parse { .. }) => return Err(e).context("parse /trace response"),
            Err(e) => log::warn!("poll /trace/{trace_id} failed: {e}"),
        }
        if start.elapsed() > ceiling {
            log::error!("poll /trace/{trace_id}: terminal state not reached within ceiling; daemon may have crashed");
            return Ok(PollOutcome::CeilingReached);
        }
        tokio::time::sleep(interval).await;
    }
}

async fn replay_trace_top(
    config: &Config,
    trace_id: &str,
    from_stage: u8,
    dry_run: bool,
    fork: bool,
    progress: &mut (impl FnMut(&ReplayEvent) + ?Sized),
) -> Result<ReplayReport> {
    let (succeeded, failed) = replay_one(config, trace_id, from_stage, dry_run, fork, progress).await?;
    Ok(ReplayReport {
        mode: ReplayMode::Trace,
        dry_run,
        attempted: 1,
        succeeded,
        failed,
        skipped: 0,
    })
}

/// Replay a single trace and stream events. Returns (succeeded, failed)
/// counts (1/0, 0/1, or 0/0 for dry-run/queued).
/// A scratch (`sb borg distill`) trace published no note; replaying it would
/// re-POST its URL to `/ingest` and publish one. Refuse before any daemon call.
/// A host with no receipts DB has no scratch trace, so the check is skipped
/// rather than creating an empty DB there.
fn refuse_scratch(trace_id: &str) -> Result<()> {
    #[cfg(test)]
    crate::receipts::sandbox::assert_active("replay::refuse_scratch");
    let path = vault::receipts::receipts_db_path()?;
    let exists = path
        .try_exists()
        .with_context(|| format!("check for the receipts DB at {}", path.display()))?;
    log::debug!("refuse_scratch: trace={trace_id} db={} exists={exists}", path.display());
    if !exists {
        return Ok(());
    }
    let conn = crate::receipts::open_at(&path).context("open receipts DB to check for a scratch trace")?;
    if crate::receipts::get(&conn, trace_id)?.is_some_and(|r| r.scratch) {
        bail!("replay: trace {trace_id} is a scratch distill run; it has no note to replay (re-run `sb borg distill`)");
    }
    Ok(())
}

async fn replay_one(
    config: &Config,
    trace_id: &str,
    from_stage: u8,
    dry_run: bool,
    fork: bool,
    progress: &mut (impl FnMut(&ReplayEvent) + ?Sized),
) -> Result<(usize, usize)> {
    refuse_scratch(trace_id)?;
    if !config.staging.enabled {
        bail!("replay: staging.enabled must be true");
    }
    let store = FsArtifactStore::from_config(&config.staging);
    if !store.has_trace(trace_id)? {
        bail!("replay: trace {trace_id} not found in staging");
    }
    let envelope = store.read_envelope(trace_id)?;

    // Stage-2 replay (re-distill from staged artifacts, NO re-fetch) is wired
    // for the session/harvest kind ONLY: a `clyde://`
    // source cannot be re-POSTed to the daemon the way a URL source can, so it
    // re-derives directly from the staged transcript + member records. Every
    // other kind's `--from-stage > 0` stays explicitly unsupported.
    if from_stage == 2 && matches!(envelope.kind, IngestKind::Session) {
        return replay_session_stage2(config, &store, trace_id, dry_run, fork, progress).await;
    }
    if from_stage > 0 {
        bail!(
            "replay: --from-stage {from_stage} is only supported for session traces \
             (harvest, --from-stage 2); trace {trace_id} is kind={}. Skip the flag to \
             re-run from Stage 0 (full re-fetch).",
            envelope.kind
        );
    }
    let source = String::from_utf8(store.read_body(trace_id)?).context("read body as utf-8")?;
    let source = source.trim().to_string();
    progress(&ReplayEvent::TraceHeader {
        trace_id: trace_id.to_string(),
        source: source.clone(),
    });
    if dry_run {
        progress(&ReplayEvent::DryRunTrace);
        return Ok((0, 0));
    }
    let method = envelope.method.to_string();
    let note = replay_note(config, &envelope, trace_id)?;
    let result = reingest_via_daemon(config, &source, &method, note.as_deref()).await?;
    Ok(emit_result_event(progress, &result.status, &result.title))
}

/// Fail with [`OutdatedTrace`] unless `trace_id` produced the session's current
/// note, or the session has none. The watermark describes the current note and a
/// replay never updates it, so replaying another trace would leave it wrong.
fn refuse_outdated(config: &Config, trace_id: &str, primary_id: &str) -> Result<()> {
    let vault_root = config.vault_root()?;
    let source = format!("clyde://{primary_id}");
    let Some(note) = crate::harvest::identity::session_notes(&vault_root, &source)?.current else {
        log::debug!("refuse_outdated: trace={trace_id} source={source} has no current note");
        return Ok(());
    };
    let current = vault::note::parse_note(&vault_root, &note)
        .with_context(|| format!("read the trace of the session's current note {}", note.display()))?
        .frontmatter
        .trace;
    log::debug!(
        "refuse_outdated: trace={trace_id} current={current:?} note={}",
        note.display()
    );
    if current.as_deref() == Some(trace_id) {
        return Ok(());
    }
    Err(OutdatedTrace {
        trace_id: trace_id.to_string(),
        note,
        current,
    }
    .into())
}

/// Stage-2 replay for a harvest session trace: re-derive the note from the
/// staged transcript (`body.txt`) + member records (`members.yml`), without
/// touching clyde. Produces a STRUCTURALLY equivalent note (same
/// `source:`/`trace:`, valid `Distilled`, bounds respected) - byte-identity is
/// not asserted because the distiller is an LLM pass.
///
/// Takes the SAME exclusive harvest state lock the nightly `sb borg harvest`
/// run holds for its whole run (`harvest::run_with`) - a session-trace replay
/// touches the same durable harvest identity a live run owns, so a manual
/// replay and a timer run must not race. A URL replay never calls this
/// function and so never takes this lock (the lock is for SESSION
/// traces only). `acquire_lock` is `try_lock_exclusive` (never waits), so
/// this fails instantly and loudly with `HarvestLockHeld` naming the lock path
/// rather than blocking or racing.
async fn replay_session_stage2(
    config: &Config,
    store: &FsArtifactStore,
    trace_id: &str,
    dry_run: bool,
    fork: bool,
    progress: &mut (impl FnMut(&ReplayEvent) + ?Sized),
) -> Result<(usize, usize)> {
    let state_path = vault::paths::borg_harvest_state();
    let _lock = crate::harvest::watermark::acquire_lock(&state_path)?;

    let body = String::from_utf8(store.read_body(trace_id)?).context("read staged body as utf-8")?;
    progress(&ReplayEvent::TraceHeader {
        trace_id: trace_id.to_string(),
        source: format!("clyde session thread ({} transcript bytes)", body.len()),
    });
    let raw = store
        .read_attachment(trace_id, crate::harvest::SESSION_REPLAY_META_FILE)?
        .ok_or_else(|| {
            eyre::eyre!(
                "replay: trace {trace_id} has no {} (staged before replay metadata was recorded, or not a harvest \
                 session note); cannot re-derive from stage 2",
                crate::harvest::SESSION_REPLAY_META_FILE
            )
        })?;
    let meta: crate::harvest::SessionReplayMeta =
        serde_yaml::from_slice(&raw).context("parse staged session replay metadata (members.yml)")?;
    if !fork {
        refuse_outdated(config, trace_id, &meta.primary_id)?;
    }
    if dry_run {
        progress(&ReplayEvent::DryRunTrace);
        return Ok((0, 0));
    }

    // A replay rewrites the session's current note in place (`replace`). With
    // `--fork`, `ResolveIntent::Replay` resolves the note this trace produced
    // by identity (trace + source + body hash) and writes THAT path. Either
    // way, a session whose note was deleted republishes as a new note.
    // `follows_prior: None` - a stage-2 replay carries no `ThreadDecision` (it
    // never went through `harvest::publish`), so it cannot know a fresh prior
    // entry to back-link. A note that was originally published as a
    // follow-up already carries its own `follows:` frontmatter; the handler
    // carries that forward from the note being replaced rather than dropping
    // it, so `follows:` survives a replace.
    let result = crate::pipeline::session::process_session(
        &body,
        &meta.members,
        &meta.primary_id,
        meta.body_truncated,
        Vec::new(),
        IngestMethod::Harvest,
        crate::harvest::identity::ResolveIntent::Replay,
        None,
        !fork,
        config,
        trace_id,
    )
    .await;
    Ok(emit_result_event(progress, &result.status, &result.title))
}

async fn replay_matching(
    config: &Config,
    opts: &ReplayOptions,
    progress: &mut (impl FnMut(&ReplayEvent) + ?Sized),
) -> Result<ReplayReport> {
    if !config.staging.enabled {
        bail!("replay: staging.enabled must be true");
    }
    let store = FsArtifactStore::from_config(&config.staging);
    let since = opts
        .since
        .as_deref()
        .map(parse_duration)
        .transpose()?
        .map(|d| (Utc::now() - d).to_rfc3339());
    let filter = TraceFilter {
        rejected_only: opts.rejected,
        since,
        ..TraceFilter::default()
    };
    let matches = store.list_traces(&filter)?;
    if matches.is_empty() {
        progress(&ReplayEvent::NoMatches);
        return Ok(ReplayReport {
            mode: ReplayMode::Matching { count: 0 },
            dry_run: opts.dry_run,
            attempted: 0,
            succeeded: 0,
            failed: 0,
            skipped: 0,
        });
    }
    progress(&ReplayEvent::MatchingHeader { count: matches.len() });
    let mut attempted = 0usize;
    let mut succeeded_total = 0usize;
    let mut failed_total = 0usize;
    let mut skipped = 0usize;
    for trace_id in &matches {
        attempted += 1;
        match replay_one(config, trace_id, opts.from_stage, opts.dry_run, opts.fork, progress).await {
            Ok((s, f)) => {
                succeeded_total += s;
                failed_total += f;
            }
            Err(e) => match e.downcast::<OutdatedTrace>() {
                Ok(outdated) => {
                    log::info!("replay: skipped: {outdated}");
                    progress(&ReplayEvent::MatchingItemSkipped(outdated));
                    skipped += 1;
                }
                Err(e) => {
                    progress(&ReplayEvent::MatchingItemError {
                        trace_id: trace_id.clone(),
                        error: format!("{e:#}"),
                    });
                    failed_total += 1;
                }
            },
        }
    }
    Ok(ReplayReport {
        mode: ReplayMode::Matching { count: matches.len() },
        dry_run: opts.dry_run,
        attempted,
        succeeded: succeeded_total,
        failed: failed_total,
        skipped,
    })
}

#[cfg(test)]
mod tests;
