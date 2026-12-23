//! Drive every publishable `ThreadDecision` from `plan_harvest`
//! through body fetch -> door capture -> pipeline dispatch -> watermark
//! update. This is the harvest-side half of the publish path (per-house
//! pattern: `trace::generate` already ran at selection time, so this module
//! picks up at `intake::record_received_with_sidecar` -> `process_content`);
//! the pipeline-side half (`ContentKind::Session` handling: distill, render,
//! atomic publish) lives in `pipeline::session`.

use std::path::Path;

use eyre::{Context, Result};
use futures::stream::{self, StreamExt};

use crate::config::Config;
use crate::intake;
use crate::pipeline;
use crate::stages::artifact::ArtifactStore;
use crate::types::{ContentKind, IngestMethod, IngestResult, IngestStatus};
use vault::intake::IntakeKind;
use vault::receipts::FailureStage;

use super::contract::BodyMessage;
use super::identity::ResolveIntent;
use super::reader::ExportReader;
use super::watermark::{self, Reappearance, WatermarkState};
use super::{HarvestPlan, ThreadDecision};

/// Outcome of driving one thread through publish. The caller (the CLI)
/// uses this for reporting; the mutated `WatermarkState` returned alongside
/// is the durable side effect the caller must persist.
#[derive(Debug)]
pub struct PublishOutcome {
    pub primary_id: String,
    pub trace_id: String,
    pub result: IngestResult,
}

/// A note that landed, and what the watermark must record about it.
struct Landed {
    primary_id: String,
    trace_id: String,
    note_path: String,
    total_msgs: i64,
    body_hash: String,
}

/// Drive every publishable thread in `plan` through fetch -> pipeline dispatch
/// -> watermark update, returning the updated state alongside a per-thread
/// outcome in plan order. Up to `harvest.concurrency` threads run at once. One
/// thread's failure does not abort the run (mirrors `write_rejections`'s
/// per-item best-effort policy).
///
/// Only this loop touches `state`, so concurrent threads cannot lose each
/// other's entries. Each landed thread is saved to `state_path` as soon as it
/// finishes; the cursor advances once, at end of run, in
/// [`super::apply_plan_to_state`].
pub async fn publish_plan<R: ExportReader>(
    reader: &R,
    config: &Config,
    plan: &HarvestPlan,
    mut state: WatermarkState,
    state_path: &Path,
) -> (WatermarkState, Vec<PublishOutcome>) {
    let publishable: Vec<&ThreadDecision> = plan.publishable().collect();
    let concurrency = config
        .harvest
        .concurrency
        .resolve_at_least(1)
        .min(config.pipeline.max_concurrent_traces);
    log::info!(
        "harvest::publish::publish_plan: publishable={} concurrency={concurrency}",
        publishable.len()
    );
    let mut outcomes = Vec::with_capacity(publishable.len());
    let mut finished = stream::iter(publishable.into_iter().enumerate())
        .map(|(position, thread)| async move {
            (
                position,
                publish_thread(reader, config, thread, plan.retire_prior).await,
            )
        })
        .buffer_unordered(concurrency);
    while let Some((position, (outcome, landed))) = finished.next().await {
        if let Some(landed) = landed {
            save_landed(&mut state, state_path, &landed);
        }
        outcomes.push((position, outcome));
    }
    outcomes.sort_by_key(|(position, _)| *position);
    let outcomes: Vec<PublishOutcome> = outcomes.into_iter().map(|(_, outcome)| outcome).collect();
    log::debug!(
        "harvest::publish::publish_plan: done outcomes={} published={}",
        outcomes.len(),
        state.published.len()
    );
    (state, outcomes)
}

/// Record a landed note in the watermark and save it now, so a crash later in
/// the run does not lose it. The cursor has not advanced yet, so a crash never
/// steps it past an unpublished thread. Best-effort: the note already landed,
/// so a save error is logged, not turned into a failed outcome.
fn save_landed(state: &mut WatermarkState, state_path: &Path, landed: &Landed) {
    super::record_published(
        state,
        &landed.primary_id,
        &landed.note_path,
        landed.total_msgs,
        &landed.body_hash,
        &landed.trace_id,
    );
    if let Err(e) = state.save(state_path) {
        log::error!(
            "harvest::publish::save_landed: durable watermark save failed after publishing primary={} trace={}: \
             {e:#} - a crash before the next successful save could re-detect this thread as unpublished",
            landed.primary_id,
            landed.trace_id
        );
    }
}

/// Publish one thread, converting any error into a `Failed` outcome (and a
/// door-side receipts failure record) rather than propagating - see
/// [`publish_plan`]'s per-thread isolation policy.
async fn publish_thread<R: ExportReader>(
    reader: &R,
    config: &Config,
    thread: &ThreadDecision,
    retire_prior: bool,
) -> (PublishOutcome, Option<Landed>) {
    log::debug!(
        "harvest::publish::publish_thread: primary={} trace={} members={}",
        thread.primary_id,
        thread.trace_id,
        thread.member_ids.len()
    );
    match publish_thread_inner(reader, config, thread, retire_prior).await {
        Ok((result, landed)) => (
            PublishOutcome {
                primary_id: thread.primary_id.clone(),
                trace_id: thread.trace_id.clone(),
                result,
            },
            landed,
        ),
        Err(e) => {
            let reason = format!("{e:#}");
            log::error!(
                "harvest::publish::publish_thread: primary={} trace={} failed: {reason}",
                thread.primary_id,
                thread.trace_id
            );
            // No door capture ran (the failure happened before or during
            // it), so upsert-then-fail rather than relying on
            // `process_content`'s terminal chokepoint, which never ran.
            intake::record_failure_at_door(
                IngestMethod::Harvest,
                &thread.trace_id,
                FailureStage::FetchFailed,
                &reason,
            );
            let outcome = PublishOutcome {
                primary_id: thread.primary_id.clone(),
                trace_id: thread.trace_id.clone(),
                result: IngestResult {
                    status: IngestStatus::Failed { reason },
                    trace_id: Some(thread.trace_id.clone()),
                    method: Some(IngestMethod::Harvest),
                    failure_stage: Some(FailureStage::FetchFailed),
                    ..Default::default()
                },
            };
            (outcome, None)
        }
    }
}

async fn publish_thread_inner<R: ExportReader>(
    reader: &R,
    config: &Config,
    thread: &ThreadDecision,
    retire_prior: bool,
) -> Result<(IngestResult, Option<Landed>)> {
    // Fetch every member's parsed body. Planning only fetches a body for the
    // deep re-appearance check (a `NewNote`/cheap-filter `Skip` decision has
    // none yet, and a `FollowUp`'s fetch result wasn't propagated onto
    // `ThreadDecision`), so this always re-fetches - deterministically, from
    // the same reader/ids planning already validated.
    let mut member_bodies: Vec<(String, Vec<BodyMessage>)> = Vec::with_capacity(thread.members.len());
    let mut body_truncated = false;
    for member in &thread.members {
        let fetched = reader
            .export_with_body(&member.session_id)
            .await
            .with_context(|| format!("harvest publish: fetch body for session {}", member.session_id))?;
        body_truncated |= fetched.body_truncated;
        member_bodies.push((member.session_id.clone(), fetched.body.unwrap_or_default()));
    }
    let body_text = watermark::thread_body_text(&member_bodies);
    let body_hash = watermark::body_hash(&body_text);

    // Door capture: sidecar + `received` receipts row, BEFORE dispatch
    // (`borg/AGENTS.md` invariant 1 - "every door calls
    // record_received_with_sidecar() synchronously before any pipeline
    // work"). `raw_input` is the concatenated parsed body, matching
    // `ReceiptKind::Session`'s contract ("never Text - a lying identifier").
    intake::record_received_with_sidecar(
        config,
        IngestMethod::Harvest,
        IntakeKind::Session,
        &intake::preview_text(&body_text),
        body_text.as_bytes(),
        &thread.trace_id,
    )
    .with_context(|| format!("harvest publish: door capture for trace {}", thread.trace_id))?;

    // Publish intent, threaded from the planner's re-appearance decision
    // (trace-keyed-replace design). `NewNote` gets the crash-recovery
    // fallback; `FollowUp` - which is also what `--force` produces
    // (`classify_reappearance` returns it before consulting the body hash) -
    // never resolves a prior note, because a follow-up is a brand new note.
    let intent = match &thread.decision {
        Reappearance::NewNote => ResolveIntent::NewNote,
        Reappearance::FollowUp { .. } => ResolveIntent::FollowUp,
        // `publishable()` filters `Skip` out before this loop ever runs, so
        // this arm is a caller bug. Fail closed (never replace) and say so.
        Reappearance::Skip { .. } => {
            log::error!(
                "harvest::publish::publish_thread_inner: Skip decision reached publish for primary={} trace={} \
                 - treating as FollowUp so nothing is overwritten",
                thread.primary_id,
                thread.trace_id
            );
            ResolveIntent::FollowUp
        }
    };
    // The follow-up back-link source:
    // `ThreadDecision.decision` already carries the prior `PublishedEntry` for
    // exactly the `FollowUp` case - `None` for `NewNote`/the fail-closed `Skip`
    // arm above, since neither continues a prior note.
    let follows_prior = match &thread.decision {
        Reappearance::FollowUp { prior } => Some(prior.clone()),
        Reappearance::NewNote | Reappearance::Skip { .. } => None,
    };
    let content = ContentKind::Session {
        body: body_text,
        members: thread.members.clone(),
        primary_id: thread.primary_id.clone(),
        body_truncated,
        intent,
        follows_prior,
        retire_prior,
    };
    // `force` stays false here regardless of `--force`: `--force` (design
    // doc API) means "re-distill this in-scope published id", which planning
    // already expresses as a `FollowUp` decision - a brand new note, never an
    // overwrite of the prior one (notes are immutable once published). The
    // pipeline's own `force` parameter means "overwrite a same-filename
    // collision in place", a distinct and narrower concept this loop never
    // wants.
    let result = pipeline::process_content(
        content,
        Vec::new(),
        IngestMethod::Harvest,
        false,
        config,
        &pipeline::PublishPolicy::Vault,
        Some(thread.trace_id.clone()),
        None,
    )
    .await;

    let mut landed = None;
    // Only a landed note advances the watermark; a `Failed` result already
    // has its terminal `failed` receipts row from `process_content`'s
    // chokepoint, and must NOT be recorded as published.
    if let IngestStatus::Completed = result.status
        && let Some(note_path) = result.note_path.as_deref()
    {
        landed = Some(Landed {
            primary_id: thread.primary_id.clone(),
            trace_id: thread.trace_id.clone(),
            note_path: note_path.to_string(),
            total_msgs: thread.total_msgs,
            body_hash,
        });

        // Stage the thread's member records so `replay --from-stage 2` can
        // re-derive the note from the staged transcript without re-fetching
        // from clyde. Best-effort: a stage-write failure must not fail an
        // already-landed publish (the note is the durable artifact; replay is
        // a convenience).
        let store = crate::stages::artifact::FsArtifactStore::from_config(&config.staging);
        let meta = super::SessionReplayMeta {
            members: thread.members.clone(),
            primary_id: thread.primary_id.clone(),
            body_truncated,
        };
        match serde_yaml::to_string(&meta) {
            Ok(yaml) => {
                if let Err(e) =
                    store.write_attachment(&thread.trace_id, super::SESSION_REPLAY_META_FILE, yaml.as_bytes())
                {
                    log::warn!(
                        "harvest::publish: failed to stage {} for {}: {e:#}",
                        super::SESSION_REPLAY_META_FILE,
                        thread.trace_id
                    );
                }
            }
            Err(e) => log::warn!(
                "harvest::publish: serialize {} for {}: {e:#}",
                super::SESSION_REPLAY_META_FILE,
                thread.trace_id
            ),
        }
    }
    Ok((result, landed))
}

#[cfg(test)]
mod tests;
