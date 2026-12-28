use eyre::{Context, Result};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::time::Instant;
use vault::systemd::{EnvVar, Hardening, KillMode, Restart, RestartPolicy, ServiceUnit, UnitType, render_service};
use vault::watcher::{VaultWatcher, WatcherConfig};

use crate::config::{Config, DaemonConfig, VaultConfig};
use crate::opts::DaemonOpts;
use crate::shutdown::StopHandle;
use crate::vault::Note;

/// Fingerprint of a single sweep's apply results.
/// Used to detect oscillation between consecutive sweeps.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct SweepFingerprint {
    /// Sorted list of (action, sorted file paths) for actions that applied changes.
    results: Vec<(String, Vec<String>)>,
}

impl SweepFingerprint {
    fn is_empty(&self) -> bool {
        self.results.is_empty() || self.results.iter().all(|(_, files)| files.is_empty())
    }

    fn add(&mut self, action: &str, mut files: Vec<String>) {
        files.sort();
        files.dedup();
        if !files.is_empty() {
            self.results.push((action.to_string(), files));
        }
    }
}

/// Outcome of a `sb cortex daemon` invocation. `Installed`/`Uninstalled`/`Status`
/// carry pre-rendered lines for sb to print. `LoopExited` indicates the
/// long-running watcher loop exited cleanly (ctrl-C or SIGTERM); sb stays quiet.
#[derive(Debug, Default)]
pub struct DaemonOutcome {
    pub lines: Vec<String>,
}

/// Run the daemon based on subcommand options.
pub async fn run(vault_root: &Path, config: &Config, opts: &DaemonOpts) -> Result<DaemonOutcome> {
    if opts.install {
        Ok(DaemonOutcome {
            lines: install_systemd_service(vault_root, config)?,
        })
    } else if opts.uninstall {
        Ok(DaemonOutcome {
            lines: uninstall_systemd_service()?,
        })
    } else if opts.status {
        Ok(DaemonOutcome { lines: show_status()? })
    } else if opts.stop {
        // The daemon stops on SIGTERM; there is no IPC channel to signal it
        // from here. Return the instruction as outcome lines so sb PRINTS it -
        // a bare log line never reached the user running `sb cortex daemon --stop`.
        Ok(DaemonOutcome {
            lines: vec![
                "cortex has no stop IPC; stop the running daemon with one of:".to_string(),
                "  systemctl --user stop cortex   (if installed as a systemd unit)".to_string(),
                "  pkill -TERM -f 'sb cortex daemon'   (if started manually)".to_string(),
            ],
        })
    } else {
        // Default: start watching (--start or no flags). Long-running; logs
        // every transition; returns an empty outcome on clean shutdown.
        start_watching(vault_root, config).await?;
        Ok(DaemonOutcome::default())
    }
}

/// Checks that read the daemon's environment, run once before the watcher
/// starts. An empty jev key (`tags.classifier` or its fallback) only WARNs:
/// the other classifier slot still tags notes, and classify holds a note back
/// only when both return `Low`.
fn validate_daemon_start(config: &Config) -> Result<()> {
    if let Some(warning) = config.tags.classifier.empty_jev_key_warning() {
        log::warn!("{warning}");
    }
    Ok(())
}

/// Start filesystem watcher and run actions on changes using async tokio::select! loop.
async fn start_watching(vault_root: &Path, config: &Config) -> Result<()> {
    // First thing, before the startup sweep: from here on SIGTERM/SIGINT set the
    // stop flag instead of killing the process, so work can stop at a check point.
    let stop = crate::shutdown::StopHandle::listen();
    crate::startup::validate_canonical_assets()?;
    validate_daemon_start(config)?;
    let daemon_config = &config.daemon;
    let poll_interval = Duration::from_secs(daemon_config.poll_interval);

    let action_names: Vec<&str> = daemon_config.configured_actions();
    let any_enabled = daemon_config.actions.values().any(|a| a.enable);

    log::info!("starting daemon, watching: {}", vault_root.display());
    log::info!(
        "debounce: {}s, actions: {}{}",
        daemon_config.debounce_secs,
        action_names.join(", "),
        if any_enabled { " (auto-apply enabled)" } else { "" },
    );

    // Flag to suppress watcher events during auto-apply (prevents feedback loops)
    let applying = Arc::new(AtomicBool::new(false));

    // Shared VaultWatcher from the vault crate
    let watcher_config = WatcherConfig {
        debounce_secs: daemon_config.debounce_secs,
        ignore_dirs: config.vault.ignore.clone(),
    };
    let (watcher, mut watch_rx) = VaultWatcher::start(vault_root, watcher_config, Some(Arc::clone(&applying)))?;

    log::info!("daemon started: {}", vault_root.display());

    // Timers
    let mut sweep_interval = tokio::time::interval(poll_interval);
    sweep_interval.tick().await; // consume the immediate first tick

    // Scheduled intel timers
    let intel_enabled = daemon_config.is_enabled("intel");
    let daily_dur = match (&daemon_config.daily_at, intel_enabled) {
        (Some(time_str), true) => {
            let dur = duration_until_next(time_str);
            log::info!(
                "daily intel scheduled at {time_str} (in {:.0}m)",
                dur.as_secs_f64() / 60.0
            );
            dur
        }
        _ => Duration::MAX, // inert
    };
    let daily = tokio::time::sleep(daily_dur);
    tokio::pin!(daily);

    let weekly_dur = match (&daemon_config.weekly_at, intel_enabled) {
        (Some(schedule_str), true) => {
            let dur = duration_until_next(schedule_str);
            log::info!(
                "weekly intel scheduled for {schedule_str} (in {:.1}h)",
                dur.as_secs_f64() / 3600.0
            );
            dur
        }
        _ => Duration::MAX, // inert
    };
    let weekly = tokio::time::sleep(weekly_dur);
    tokio::pin!(weekly);

    // Periodic embed tick. Most ticks find zero stale
    // rows and return in <1 ms; the load only spikes when borg has
    // just ingested new content. The cadence is decoupled from the
    // sweep cadence because embed is a CPU-bound batch operation and
    // the sweep cadence is governed by debounce_secs.
    let mut embed_interval = tokio::time::interval(crate::embed::daemon_cadence(config));
    embed_interval.tick().await; // consume the immediate first tick

    // load the embedding model once at daemon startup and
    // hand it to every tick by reference. The previous per-tick
    // load-and-drop pattern leaked ~30 MB/tick of allocator scratch
    // (shakedown: 1.2 -> 2.8 GB over 50 min); the long-lived model
    // bounds it.
    // Degrade, do not crash-loop: if the embedding model fails to load, the
    // embed tick is disabled for this process but every other governance
    // action (lint/link/sweep/cold/graph/intel) still runs. The `?` here used
    // to take the whole daemon down repeatedly on a model-load failure.
    // A stop that landed during the load exits here, before the startup sweep.
    let embed_model = match tokio::task::block_in_place(|| {
        model_load::load_unless_stopped(&stop, || crate::embed::load_daemon_model(config))
    }) {
        StartupModel::Ready(model) => model,
        StartupModel::Stopped => {
            drop(watcher);
            return Ok(());
        }
    };

    // Which embed kind leads the next tick: one left waiting on the tick
    // allowance runs first on a fresh one, so it cannot starve.
    let mut embed_carry = crate::embed::EmbedCarry::default();

    // Doc 3 cold-note sweep tick. Default cadence is one week; the
    // report is a checklist for review, not a polling watchdog. The
    // cold sweep is a pure consumer of the index oracle materializes;
    // cortex writes nothing to the `notes` table here, just the report
    // file at system/views/cold-notes.md.
    let mut cold_interval = tokio::time::interval(Duration::from_secs(daemon_config.cold_interval_secs));
    cold_interval.tick().await; // consume the immediate first tick

    // Graph-augmented-memory edge pass. Runs on its own cadence, ordered
    // AFTER the embed tick so semantic edges see fresh vectors. The pass takes
    // the same embed file lock, so it cannot interleave with an embed write;
    // `last_run_at` persists in SQLite
    // (`cortex/src/graph.rs`), so a restart resumes incrementally; only a
    // never-run index gets a full rebuild.
    let mut graph_interval = tokio::time::interval(Duration::from_secs(config.graph.graph_interval_secs));
    graph_interval.tick().await; // consume the immediate first tick

    // Typed-`fact` backfill pass. The graph tick above is
    // deterministic-only by design; this is the in-process schedule on which the
    // LLM fact layer (triple extraction + consolidation) refreshes. In-process
    // so it serializes against the embed/graph ticks on the shared embed lock
    // rather than colliding the way a separate-process timer would. Weekly by
    // default; LLM-bound and bounded by `graph.fact_max_per_run`.
    let mut fact_interval = tokio::time::interval(Duration::from_secs(config.graph.fact_interval_secs));
    fact_interval.tick().await; // consume the immediate first tick

    // Association-sweep tick (cortex-association-sweep design):
    // a NEW periodic interval arm, deliberately NOT folded into the
    // on-change `configured_actions` loop - a merge is soft-retiring
    // (destructive-ish), so it must run on its own slow cadence, never on
    // every debounced watcher event. Gated by `is_enabled("association")`,
    // default OFF (the action is absent from `DaemonConfig::default()`'s
    // action map); the tick still fires on cadence but no-ops when disabled,
    // matching the embed-model-load-failure `continue` pattern below.
    let mut association_interval = tokio::time::interval(Duration::from_secs(config.actions.association.interval_secs));
    association_interval.tick().await; // consume the immediate first tick

    let mut topics_interval = tokio::time::interval(Duration::from_secs(config.topics.interval_secs));
    topics_interval.tick().await; // consume the immediate first tick

    let mut outdated_interval = tokio::time::interval(Duration::from_secs(config.outdated.interval_secs));
    outdated_interval.tick().await; // consume the immediate first tick

    // LLM entity-discovery pass. Daily by default; LLM-bound and
    // bounded by `entities.max_per_run`, so it never fans unbounded calls.
    let mut entities_interval = tokio::time::interval(Duration::from_secs(config.entities.discover_interval_secs));
    entities_interval.tick().await; // consume the immediate first tick

    // Run a full sweep on startup.
    // block_in_place isolates the blocking CPU+I/O sweep from the tokio worker thread, letting
    // the watcher and timers continue to run; once rayon lands inside scan_vault, this
    // wrap is the boundary between the async runtime and the rayon worker pool.
    log::info!("running initial full sweep");
    applying.store(true, Ordering::Relaxed);
    let mut last_fingerprint =
        tokio::task::block_in_place(|| configured_actions(vault_root, config, daemon_config, &[], &stop));
    applying.store(false, Ordering::Relaxed);
    // True once two consecutive periodic sweeps produced the IDENTICAL non-empty
    // fingerprint (same actions, same files) - genuine oscillation. A real user
    // edit clears it so periodic sweeps resume.
    let mut oscillating = false;

    loop {
        // `biased` with shutdown first: after a long tick several arms are
        // ready at once, and the default random pick can run more ticks
        // before it ever picks the stop signal.
        tokio::select! {
            biased;
            () = stop.stopped() => {
                log::info!("received shutdown signal; shutting down daemon");
                break;
            }
            Some(change) = watch_rx.recv() => {
                // VaultWatcher already debounced and filtered - process immediately
                let pending: Vec<PathBuf> = change.changed_paths.iter()
                    .map(|p| p.strip_prefix(vault_root).unwrap_or(p).to_path_buf())
                    .collect();
                log::info!("processing changes: {} file(s)", pending.len());
                for path in &pending {
                    log::info!("  changed: {}", path.display());
                }
                applying.store(true, Ordering::Relaxed);
                let fingerprint = tokio::task::block_in_place(|| {
                    configured_actions(vault_root, config, daemon_config, &pending, &stop)
                });
                applying.store(false, Ordering::Relaxed);
                // Real user edit - clear oscillation latch and re-baseline.
                oscillating = false;
                last_fingerprint = fingerprint;
                // Reset sweep interval after processing changes
                sweep_interval.reset();
            }
            _ = sweep_interval.tick() => {
                // Periodic full sweep with REAL cycle detection: compare this
                // sweep's fingerprint to the previous one. Oscillation is the
                // SAME fixes on the SAME files two sweeps running - not merely
                // "a fix was applied once" (the old placeholder-fingerprint bug
                // that froze periodic sweeps after any single fix).
                if oscillating {
                    log::warn!("oscillation latched: skipping periodic sweep (classify only) until a watcher event");
                    // classify is idempotent (marks cortex-classified: true), so it
                    // can never oscillate and must keep promoting new inbox notes.
                    tokio::task::block_in_place(|| classify_only(vault_root, config, daemon_config, &stop));
                } else {
                    log::info!("running periodic sweep");
                    applying.store(true, Ordering::Relaxed);
                    let fingerprint = tokio::task::block_in_place(|| {
                        configured_actions(vault_root, config, daemon_config, &[], &stop)
                    });
                    applying.store(false, Ordering::Relaxed);
                    if !fingerprint.is_empty() && fingerprint == last_fingerprint {
                        let actions_desc: Vec<_> = fingerprint.results.iter().map(|(a, f)| format!("{a}: {} files", f.len())).collect();
                        log::warn!("oscillation detected: identical fixes two sweeps in a row {actions_desc:?}; backing off periodic sweeps until a watcher event");
                        oscillating = true;
                    }
                    last_fingerprint = fingerprint;
                }
            }
            () = &mut daily => {
                // Scheduled daily intel
                log::info!("running scheduled daily intel");
                let opts = crate::opts::IntelOpts {
                    mode: crate::intel::IntelMode::Daily,
                    output: None,
                    as_of: None,
                };
                // Wrap in the `applying` guard just like the periodic sweep so
                // the digest write does not fire the watcher, land after the
                // flag flips false, and clear the oscillation latch (the
                // scheduled arms were previously unguarded - a self-write here
                // was one of the paths that re-triggered the watcher).
                applying.store(true, Ordering::Relaxed);
                let intel_result = tokio::task::block_in_place(|| crate::intel::run(vault_root, config, &opts, &stop));
                applying.store(false, Ordering::Relaxed);
                if let Err(e) = intel_result {
                    log::error!("scheduled daily intel failed: {e}");
                }
                // Reschedule for next day
                if let Some(time_str) = &daemon_config.daily_at {
                    let next = duration_until_next(time_str);
                    log::info!("daily intel rescheduled: next in {}s", next.as_secs());
                    daily.as_mut().reset(Instant::now() + next);
                }
            }
            () = &mut weekly => {
                // Scheduled weekly intel
                log::info!("running scheduled weekly intel");
                let opts = crate::opts::IntelOpts {
                    mode: crate::intel::IntelMode::Weekly,
                    output: None,
                    as_of: None,
                };
                // Wrap in the `applying` guard just like the periodic sweep (see
                // the daily arm above) so the review write cannot re-trigger the
                // watcher and clear the oscillation latch.
                applying.store(true, Ordering::Relaxed);
                let intel_result = tokio::task::block_in_place(|| crate::intel::run(vault_root, config, &opts, &stop));
                applying.store(false, Ordering::Relaxed);
                if let Err(e) = intel_result {
                    log::error!("scheduled weekly intel failed: {e}");
                }
                // Reschedule for next week
                if let Some(schedule_str) = &daemon_config.weekly_at {
                    let next = duration_until_next(schedule_str);
                    log::info!("weekly intel rescheduled: next in {}s", next.as_secs());
                    weekly.as_mut().reset(Instant::now() + next);
                }
            }
            _ = embed_interval.tick() => {
                // Embed tick. block_in_place because the
                // embed loop runs SQLite IO + embedding CPU inference
                // (when there are stale rows); we don't want to starve
                // the watcher or the scheduled-intel timers if the
                // embedder is currently chewing on a batch.
                let Some(model) = embed_model.as_deref() else {
                    // Model failed to load at startup; embed tick is disabled
                    // for this process. Other actions keep running.
                    continue;
                };
                match tokio::task::block_in_place(|| crate::embed::daemon_tick_with_model(vault_root, config, model, &stop, &mut embed_carry)) {
                    Ok(stats) if stats.scanned > 0 => {
                        log::info!(
                            "daemon embed tick: scanned={} embedded={} skipped_empty={} failed={}",
                            stats.scanned, stats.embedded, stats.skipped_empty, stats.failed,
                        );
                    }
                    Ok(_) => {
                        // Idle tick - nothing to embed. Stay quiet to keep the log readable.
                    }
                    Err(e) => log::error!("daemon embed tick failed: {e}"),
                }
            }
            _ = topics_interval.tick() => {
                // Topic assign tick; block_in_place like the embed arm above.
                match tokio::task::block_in_place(|| crate::topics::daemon_tick(config, &|| stop.is_stopped())) {
                    Ok(crate::topics::TickOutcome::Assigned { generation, assigned, removed }) if assigned + removed > 0 => {
                        log::info!("daemon topics tick: generation={generation} assigned={assigned} removed={removed}");
                    }
                    Ok(_) => {}
                    Err(e) => log::error!("daemon topics tick failed: {e}"),
                }
            }
            _ = outdated_interval.tick() => {
                // Staleness scan, off by default; block_in_place because a new
                // pair costs blocking Fabric calls.
                match tokio::task::block_in_place(|| crate::outdated::daemon_tick(config, &stop)) {
                    Ok(Some(report)) if report.judge_calls > 0 || report.stopped => log::info!(
                        "daemon outdated tick: pairs={} judge_calls={} judge_failures={} outdated={} stopped={}",
                        report.pairs, report.judge_calls, report.judge_failures, report.outdated.len(), report.stopped,
                    ),
                    Ok(_) => {}
                    Err(e) => log::error!("daemon outdated tick failed: {e:#}"),
                }
            }
            _ = graph_interval.tick() => {
                // Graph edge pass. block_in_place because the build runs
                // SQLite IO + brute-force cosine (when notes changed); it must
                // not starve the watcher/timers. Ordered after the embed tick
                // via cadence so semantic edges see fresh vectors.
                match tokio::task::block_in_place(|| crate::graph::daemon_tick(vault_root, config, &stop)) {
                    Ok(stats) if stats.notes_processed > 0 || stats.stopped => log::info!(
                        "daemon graph tick: full_rebuild={} notes={} semantic={} wikilink={} shared_tag={} metadata={} repo_member={} creator_member={} source_member={} stopped={}",
                        stats.full_rebuild, stats.notes_processed, stats.semantic, stats.wikilink, stats.shared_tag, stats.metadata,
                        stats.repo_member, stats.creator_member, stats.source_member, stats.stopped,
                    ),
                    Ok(_) => {
                        // Idle tick - no changed notes. Stay quiet.
                    }
                    Err(e) => log::error!("daemon graph tick failed: {e}"),
                }
            }
            _ = fact_interval.tick() => {
                // Scheduled typed-`fact` backfill. block_in_place
                // because it runs blocking Fabric subprocess calls (triple
                // extraction) + SQLite IO; bounded by graph.fact_max_per_run.
                // Takes the embed lock in-process so it cannot collide with the
                // embed/graph ticks.
                match tokio::task::block_in_place(|| crate::graph::fact_backfill(vault_root, config, &stop)) {
                    Ok(stats) => log::info!(
                        "daemon fact tick: facts_written={} noise_removed={} contradictions={} bridges_added={} stopped={}",
                        stats.facts_written, stats.noise_removed, stats.contradictions, stats.bridges_added, stats.stopped,
                    ),
                    Err(e) => log::error!("daemon fact tick failed: {e}"),
                }
            }
            _ = association_interval.tick() => {
                // Association-sweep tick (cortex-association-sweep
                // design). Disabled by default; the tick still fires
                // on cadence but is a no-op unless explicitly enabled, so
                // flipping the config on takes effect within one cadence
                // window with no daemon restart required.
                if !daemon_config.is_enabled("association") {
                    continue;
                }
                // block_in_place: opens its own SQLite connection and takes
                // the shared embed lock (same shape as the graph tick), so it
                // must not starve the watcher/timers while doing blocking IO.
                match tokio::task::block_in_place(|| crate::association::daemon_tick(vault_root, config)) {
                    Ok(report) => {
                        let outcomes = report.outcomes();
                        let merges = outcomes
                            .iter()
                            .filter(|o| matches!(o, crate::association::AssociationOutcome::Merge { .. }))
                            .count();
                        let cross_links = outcomes.len() - merges;
                        if outcomes.is_empty() {
                            log::debug!("daemon association tick: nothing to associate");
                        } else {
                            log::info!(
                                "daemon association tick: merges={merges} cross_links={cross_links}",
                            );
                        }
                    }
                    Err(e) => log::error!("daemon association tick failed: {e}"),
                }
            }
            _ = entities_interval.tick() => {
                // Entity-discovery tick. block_in_place because the
                // pass runs blocking Fabric subprocess calls; bounded by
                // entities.max_per_run.
                match tokio::task::block_in_place(|| crate::entities::daemon_tick(vault_root, config, &stop)) {
                    Ok(report) if report.proposals > 0 || report.stopped => log::info!(
                        "daemon entities tick: scanned={} proposals={} stopped={}",
                        report.notes_scanned, report.proposals, report.stopped,
                    ),
                    Ok(_) => {
                        // No new proposals. Stay quiet.
                    }
                    Err(e) => log::error!("daemon entities tick failed: {e}"),
                }
            }
            _ = cold_interval.tick() => {
                // Doc 3 cold-note sweep tick. block_in_place because
                // daemon_cold_tick opens a SQLite connection and does a
                // single SELECT + atomic write; bounded and fast, but
                // blocking. Matches the embed-tick shape so the
                // daemon's select! arms stay symmetric.
                log::info!("running periodic cold-note sweep");
                match tokio::task::block_in_place(|| crate::sweep::daemon_cold_tick(vault_root, config)) {
                    Ok(stats) => log::info!(
                        "daemon cold sweep: scanned={} surfaced={} pinned_excluded={}",
                        stats.scanned, stats.surfaced, stats.pinned_excluded,
                    ),
                    Err(e) => log::error!("daemon cold sweep failed: {e}"),
                }
            }
        }
    }

    drop(watcher);
    Ok(())
}

/// Run classify only - used during cycle detection since classify is inherently idempotent
/// (notes are marked cortex-classified: true and never reprocessed).
fn classify_only(vault_root: &Path, config: &Config, daemon_config: &DaemonConfig, stop: &StopHandle) {
    if !daemon_config.configured_actions().contains(&"classify") {
        return;
    }
    let opts = crate::opts::ClassifyOpts {
        apply: true,
        path: None,
        force: false,
        review_only: false,
        retag: Vec::new(),
    };
    match crate::classify::run(vault_root, config, &opts, stop) {
        Ok((_report, written)) => {
            if !written.is_empty() {
                log::info!("classify (cycle-exempt): wrote {} note(s)", written.len());
                log::info!("[daemon] classify: wrote {} note(s)", written.len());
            }
        }
        Err(e) => log::error!("classify action failed: {e}"),
    }
}

/// Run the configured on-change actions, returning a fingerprint of what was applied.
/// Production entry point: always scans with the real `crate::vault::scan_vault`.
/// See `configured_actions_with_scanner` for the single-scan-per-cycle logic and
/// the injectable scanner seam tests use to count scan calls.
fn configured_actions(
    vault_root: &Path,
    config: &Config,
    daemon_config: &DaemonConfig,
    changed_files: &[PathBuf],
    stop: &StopHandle,
) -> SweepFingerprint {
    configured_actions_with_scanner(
        vault_root,
        config,
        daemon_config,
        changed_files,
        stop,
        crate::vault::scan_vault,
    )
}

/// Run the configured on-change actions, returning a fingerprint of what was applied.
///
/// Design doc `2026-07-05-cortex-daemon-oscillation-loop.md`: scan the
/// vault ONCE at the top of the cycle via the injected `scan` and share the
/// resulting `&[Note]` across every action that reads vault-wide state, instead
/// of each action independently re-scanning (previously up to 6+ redundant
/// `scan_vault` calls per cycle over 2500+ notes).
///
/// RESCAN BOUNDARY RULE (explicit, not "behavior unchanged"): a `dirty` flag
/// tracks whether any action run so far in THIS cycle actually wrote to disk.
/// Before any subsequent action consumes the shared note list, if `dirty` is
/// set the list is rescanned and the flag cleared; if not, the cached list is
/// reused. This reproduces the unshared-scan behavior exactly - every action
/// always saw the freshest on-disk state, because every action always
/// re-scanned unconditionally - while skipping the rescan whenever nothing
/// changed. `classify` runs first by design (it MOVES notes to their final
/// locations via promotion), so a non-empty `promoted` list marks the cache
/// dirty before any reader (lint/link/broken-links/duplicates/
/// quality/sweep) runs.
///
/// Scoped to the actions that actually read vault-wide `&[Note]` state today:
/// classify, lint, link, broken-links, duplicates, quality, sweep.
/// `intel` and `state` are deliberately NOT wired into the shared cache here -
/// `intel` keeps its own independent scan (its idempotency/skip-regeneration
/// logic is intel's own concern, and folding it in risks a
/// regression there); `state` never calls `scan_vault` at all. If `intel`
/// writes during a cycle that also runs a cache-consuming action, the cache is
/// conservatively marked dirty (see the `"intel"` arm) so a later reader in
/// the same cycle cannot see a stale list.
///
/// STOP CHECK POINTS: `stop` is checked before every action, and again after
/// a rescan, so no action starts once the flag is set and no rescan runs for
/// an action that will not. classify and lint's naming applier also check
/// inside their own loops. Every other action, intel's daily digest included
/// (one LLM call, no fallback), is checked around only.
fn configured_actions_with_scanner<S>(
    vault_root: &Path,
    config: &Config,
    daemon_config: &DaemonConfig,
    changed_files: &[PathBuf],
    stop: &StopHandle,
    mut scan: S,
) -> SweepFingerprint
where
    S: FnMut(&Path, &VaultConfig) -> Result<Vec<Note>>,
{
    let mut action_names: Vec<&str> = daemon_config.configured_actions();
    // Ensure classify runs first - it moves files, other actions need the final locations
    action_names.sort_by_key(|a| if *a == "classify" { 0 } else { 1 });
    log::info!("running configured actions: {:?}", action_names);
    log::debug!(
        "configured_actions_with_scanner: vault_root={} action_count={} changed_file_count={}",
        vault_root.display(),
        action_names.len(),
        changed_files.len()
    );
    let mut fingerprint = SweepFingerprint::default();

    // Single scan at the top of the cycle - the shared-scan seam.
    let mut notes: Vec<Note> = match scan(vault_root, &config.vault) {
        Ok(n) => n,
        Err(e) => {
            log::error!("failed to scan vault at top of action cycle: {e}");
            return fingerprint;
        }
    };
    // The cache is fresh as of the scan above; nothing has written yet.
    let mut dirty = false;

    for action in &action_names {
        if stopped_before(stop, action) {
            return fingerprint;
        }
        // Rescan boundary: a prior action in this cycle wrote to disk, so the
        // cached `notes` is stale for every reader from here on until refreshed.
        if dirty {
            match scan(vault_root, &config.vault) {
                Ok(n) => notes = n,
                Err(e) => {
                    log::error!("failed to rescan vault mid-cycle: {e}; continuing with the last-known note list");
                }
            }
            dirty = false;
            if stopped_before(stop, action) {
                return fingerprint;
            }
        }

        match *action {
            "classify" => {
                // Classify runs first - moves inbox notes to notes/ before other actions
                let opts = crate::opts::ClassifyOpts {
                    apply: true,
                    path: None,
                    force: false,
                    review_only: false,
                    retag: Vec::new(),
                };
                match crate::classify::run_with_notes(&notes, vault_root, config, &opts, stop) {
                    Ok((_report, written)) => {
                        // Fingerprint the paths classify ACTUALLY wrote - the
                        // lint/sweep shape - never a `"promoted"`
                        // substring sniff of violation messages. That old sniff
                        // ignored the two other write paths (`mark_needs_review`
                        // for no-signal/low-confidence inbox notes and catch-up
                        // enrichment for tag-less notes/), so those writes
                        // fired the daemon watcher while being invisible to the
                        // fingerprint - reopening the oscillation defect through
                        // the classify arm.
                        if !written.is_empty() {
                            log::info!("classify: wrote {} note(s)", written.len());
                            log::info!("[daemon] classify: wrote {} note(s)", written.len());
                            fingerprint.add("classify", written);
                            // classify MOVES/rewrites notes - every reader after it
                            // in this cycle needs the final state. Rescan boundary.
                            dirty = true;
                        }
                    }
                    Err(e) => log::error!("classify action failed: {e}"),
                }
            }
            "lint" => {
                let auto = daemon_config.is_enabled("lint");
                let opts = crate::opts::LintOpts {
                    apply: auto,
                    format: crate::opts::LintFormat::Human,
                    rule: Vec::new(),
                    path: None,
                };
                match crate::lint_with_notes(&notes, vault_root, config, &opts, stop) {
                    Ok((report, lint_apply)) => {
                        if auto {
                            // Fingerprint ONLY the paths the four appliers actually
                            // wrote (`LintApplyReport.written_paths`) - NEVER
                            // `report.violations` paths. Most violations
                            // (`tags.non-canonical`, `frontmatter.date-format`,
                            // etc.) carry `fix: None` and are never written; a
                            // detections-based fingerprint is byte-identical every
                            // cycle and permanently latches oscillation detection.
                            if !lint_apply.written_paths.is_empty() {
                                log::info!(
                                    "lint: applied fixes to {} file(s) ({} unfixable violation(s) remain)",
                                    lint_apply.written_paths.len(),
                                    lint_apply.remaining_violations
                                );
                                fingerprint.add("lint", lint_apply.written_paths);
                                // lint's four appliers rewrite notes in place - the
                                // next reader in this cycle needs those bytes.
                                dirty = true;
                            } else if lint_apply.remaining_violations > 0 {
                                log::info!(
                                    "[daemon] lint: {} violation(s), none writable this cycle",
                                    lint_apply.remaining_violations
                                );
                            }
                        } else if !report.is_empty() {
                            log::info!("[daemon] lint: {} violation(s)", report.violations.len());
                        }
                    }
                    Err(e) => log::error!("lint action failed: {e}"),
                }
            }
            "broken-links" => {
                // Read-only lint - no apply path, so it never dirties the cache.
                match ::vault::note::attachment_paths(vault_root) {
                    Ok(attachments) => {
                        let report =
                            crate::links::lint_broken_links(&notes, &notes, &attachments, &config.actions.broken_links);
                        if !report.is_empty() {
                            log::info!("[daemon] broken-links: {} violation(s)", report.violations.len());
                        }
                    }
                    Err(e) => log::error!("broken-links action failed: attachment scan: {e:#}"),
                }
            }
            "link" => {
                let auto = daemon_config.is_enabled("link");
                if auto {
                    // Lint first to check if there's work, then apply only if needed -
                    // a cheap gate to skip the apply pass entirely when there is
                    // nothing to check. The gate's suggestion paths are NEVER the
                    // fingerprint: `find_mention` (detection) and
                    // `insert_first_wikilink` (mutation) can disagree, so a
                    // suggestion can be unappliable and never actually write.
                    let lint_opts = crate::opts::LinkOpts {
                        apply: false,
                        scan: crate::opts::ScanScope::All,
                    };
                    match crate::link_with_notes(&notes, vault_root, config, &lint_opts) {
                        Ok(report) if !report.is_empty() => {
                            let apply_opts = crate::opts::LinkOpts {
                                apply: true,
                                scan: crate::opts::ScanScope::All,
                            };
                            match crate::link_with_notes(&notes, vault_root, config, &apply_opts) {
                                Ok(applied_report) => {
                                    // `applied_report.applied_paths` is `apply_linking`'s
                                    // real written-path return - the ONLY thing that may
                                    // feed the fingerprint here.
                                    if !applied_report.applied_paths.is_empty() {
                                        log::info!(
                                            "link: applied wikilink fixes to {} file(s)",
                                            applied_report.applied_paths.len()
                                        );
                                        log::info!(
                                            "[daemon] link: applied wikilink fixes to {} file(s)",
                                            applied_report.applied_paths.len()
                                        );
                                        fingerprint.add("link", applied_report.applied_paths);
                                        // apply_linking rewrote notes in place.
                                        dirty = true;
                                    }
                                }
                                Err(e) => log::error!("link apply failed: {e}"),
                            }
                        }
                        Ok(_) => {}
                        Err(e) => log::error!("link lint failed: {e}"),
                    }
                } else {
                    let opts = crate::opts::LinkOpts {
                        apply: false,
                        scan: crate::opts::ScanScope::All,
                    };
                    match crate::link_with_notes(&notes, vault_root, config, &opts) {
                        Ok(report) if !report.is_empty() => {
                            log::info!("[daemon] link: {} suggestion(s)", report.violations.len());
                        }
                        Ok(_) => {}
                        Err(e) => log::error!("link action failed: {e}"),
                    }
                }
            }
            "duplicates" => {
                let auto = daemon_config.is_enabled("duplicates");
                if auto {
                    match crate::duplicates::apply_duplicates(vault_root, &notes, &config.actions.duplicates) {
                        Ok(paths) if !paths.is_empty() => {
                            log::info!("auto-applied duplicates: {} fix(es)", paths.len());
                            log::info!("[daemon] auto-applied duplicates: {} fix(es)", paths.len());
                            fingerprint.add("duplicates", paths);
                            dirty = true;
                        }
                        Ok(_) => {}
                        Err(e) => log::error!("duplicates apply failed: {e}"),
                    }
                } else {
                    let report = crate::duplicates::lint_duplicates(&notes, &config.actions.duplicates);
                    if !report.is_empty() {
                        log::info!("[daemon] duplicates: {} violation(s)", report.violations.len());
                    }
                }
            }
            "quality" => {
                let auto = daemon_config.is_enabled("quality");
                if auto {
                    match crate::quality::apply_quality(vault_root, &notes, &config.actions.quality) {
                        Ok(paths) if !paths.is_empty() => {
                            log::info!("auto-applied quality: {} fix(es)", paths.len());
                            log::info!("[daemon] auto-applied quality: {} fix(es)", paths.len());
                            fingerprint.add("quality", paths);
                            dirty = true;
                        }
                        Ok(_) => {}
                        Err(e) => log::error!("quality apply failed: {e}"),
                    }
                } else {
                    let report = crate::quality::lint_quality(&notes, &config.actions.quality);
                    if !report.is_empty() {
                        log::info!("[daemon] quality: {} violation(s)", report.violations.len());
                    }
                }
            }
            "intel" => {
                let opts = crate::opts::IntelOpts {
                    mode: crate::intel::IntelMode::Daily,
                    output: None,
                    as_of: None,
                };
                // intel keeps its own independent scan_vault call - deliberately
                // NOT wired into the shared cache (see the function doc comment).
                // It CAN write the digest note, so conservatively mark the shared
                // cache dirty on success: `daemon_config.configured_actions()`
                // order comes from a HashMap and is not guaranteed, so intel may
                // run before a cache-consuming reader in this very cycle.
                match crate::intel::run(vault_root, config, &opts, stop) {
                    Ok(report) if report.stopped => {}
                    Ok(_) => dirty = true,
                    Err(e) => log::error!("intel action failed: {e}"),
                }
            }
            "journal" => {
                if daemon_config.is_enabled("journal") {
                    match crate::journal::ensure(vault_root, chrono::Local::now().date_naive()) {
                        Ok(crate::journal::Ensured::Created(path)) => {
                            log::info!("[daemon] journal: created {}", path.display());
                            dirty = true;
                        }
                        Ok(crate::journal::Ensured::Exists(_)) => {}
                        Err(e) => log::error!("journal action failed: {e:#}"),
                    }
                }
            }
            "state" => {
                // Never touches vault notes (writes only its own manifest cache
                // under `config.state.cache_dir`) - never dirties the shared cache.
                let opts = crate::opts::StateOpts {
                    refresh: true,
                    diff: false,
                };
                if let Err(e) = crate::state::run(vault_root, config, &opts) {
                    log::error!("state action failed: {e}");
                }
            }
            "sweep" => {
                let auto = daemon_config.is_enabled("sweep");
                if auto {
                    // Run migration (rewrite non-canonical tags)
                    match crate::sweep::migrate(vault_root, &notes, &config.sweep, false) {
                        Ok(paths) if !paths.is_empty() => {
                            log::info!("sweep: migrated tags in {} note(s)", paths.len());
                            log::info!("[daemon] sweep: migrated tags in {} note(s)", paths.len());
                            fingerprint.add("sweep", paths);
                            dirty = true;
                        }
                        Ok(_) => {}
                        Err(e) => log::error!("sweep migrate failed: {e}"),
                    }
                }
                // Always scan for proposals (even if not auto-applying). Matches
                // unshared-scan behavior: proposals are scanned from the SAME
                // pre-migrate note list migrate() just read (migrate() does not
                // mutate `notes` in place - only the on-disk bytes), not a
                // freshly rescanned one.
                match crate::sweep::scan_proposals(vault_root, &notes, &config.sweep, &config.staging_root) {
                    // Write UNCONDITIONALLY. The file is a rendered view of one
                    // scan window, so an empty scan must clear it; the
                    // `!proposals.is_empty()` gate this replaces would have left
                    // the last non-empty result in place forever.
                    Ok(scan) => {
                        log::info!(
                            "sweep: {} tag(s) needing review (staged arm: scanned={} traces={})",
                            scan.proposals.len(),
                            scan.staged_scanned,
                            scan.staged_traces
                        );
                        if let Err(e) = crate::sweep::write_proposals(&config.sweep, scan.proposals, scan.staged_window)
                        {
                            log::error!("sweep: failed to write proposals: {e}");
                        }
                    }
                    Err(e) => log::error!("sweep proposals scan failed: {e}"),
                }
            }
            "association" => {
                // Deliberately a no-op here: `daemon.actions.association.enable`
                // is read by the SEPARATE `association_interval` tick above via
                // `is_enabled("association")`, never by this on-change loop - a
                // merge/cross-link pass must run on its own slow cadence, not on
                // startup or every debounced watcher event
                // (cortex-association-sweep design). This arm exists
                // solely so registering the action in `daemon.actions` does not
                // fall through to the `unknown daemon action` warning below.
            }
            other => {
                log::warn!("unknown daemon action: {other}");
            }
        }
    }

    log::info!("daemon action cycle complete: {} changed file(s)", changed_files.len());
    fingerprint
}

/// The action-cycle stop check point: true, with a log line naming the action
/// that will not run, once the stop flag is set.
fn stopped_before(stop: &StopHandle, action: &str) -> bool {
    let stopped = stop.is_stopped();
    if stopped {
        log::info!("action cycle stopped at a check point before {action}; the remaining actions do not run");
    }
    stopped
}

/// Describe `cortex.service` and render it through `vault::systemd`. Pure -
/// no filesystem or environment access beyond the args - so
/// `install_systemd_service` and its tests share one seam: tests assert on the
/// returned string instead of touching the real `~/.config/systemd/user/`.
///
/// `data_dir` is the sb data namespace (`<xdg data>/sb`) and `config_path` the
/// cortex.yml to pin with `--config` (`None` omits the flag); the caller
/// resolves both.
///
/// Emits the secret-bootstrap `ExecStartPre` + `EnvironmentFile` and the
/// rayon cap from `config.daemon` when configured
/// (cortex-daemon-oscillation-loop design doc: the live unit had drifted to
/// carry both by hand because this template omitted them). Both are optional
/// - a host with neither still gets a valid, complete unit.
fn render_systemd_unit(
    home: &Path,
    binary: &Path,
    vault_root: &Path,
    data_dir: &Path,
    config_path: Option<&Path>,
    timeout_stop_sec: u64,
    config: &Config,
) -> String {
    log::debug!(
        "render_systemd_unit: vault_root={} data_dir={} config_path={:?} timeout_stop_sec={timeout_stop_sec} log_level={} rayon_threads={} env_bootstrap={}",
        vault_root.display(),
        data_dir.display(),
        config_path,
        config.log_level,
        config.daemon.rayon_threads,
        config.daemon.env_bootstrap.is_some(),
    );

    let mut exec_start = vec![binary.display().to_string(), "cortex".to_string()];
    if let Some(path) = config_path {
        exec_start.push("--config".to_string());
        exec_start.push(path.display().to_string());
    }
    exec_start.extend([
        "--vault".to_string(),
        vault_root.display().to_string(),
        "--log-level".to_string(),
        config.log_level.clone(),
        "daemon".to_string(),
        "--start".to_string(),
    ]);

    let mut extra_env = Vec::new();
    if config.daemon.rayon_threads > 0 {
        extra_env.push(EnvVar {
            comment: Some("Cap rayon's global thread pool (candle's gemm degree reads the same var)".to_string()),
            name: "RAYON_NUM_THREADS".to_string(),
            value: config.daemon.rayon_threads.to_string(),
        });
    }

    let unit = ServiceUnit {
        description: "cortex - Obsidian vault governance daemon (second-brain)".to_string(),
        after: vec!["default.target".to_string()],
        wants: Vec::new(),
        start_limit: None,
        unit_type: UnitType::Simple,
        env_bootstrap: config.daemon.env_bootstrap.clone(),
        home: home.to_path_buf(),
        path_comment: None,
        extra_env,
        exec_start,
        restart: Some(Restart {
            policy: RestartPolicy::OnFailure,
            sec: 5,
        }),
        timeout_stop_sec: Some(timeout_stop_sec),
        // `mixed`: SIGTERM reaches cortex only, so an in-flight Fabric child
        // finishes (bounded by its timeout) instead of being killed into a
        // failure that classify would write as `needs-review`.
        kill_mode: Some(KillMode::Mixed),
        success_exit_status: Vec::new(),
        // Cortex writes under the sb data namespace too (the oracle DB it is
        // the sole embeddings writer for lives at `~/.local/share/sb/oracle/`),
        // so the unit must name it alongside the vault or
        // `ProtectHome=read-only` blocks every embed write.
        hardening: Hardening::Strict {
            rw_paths: vec![vault_root.to_path_buf(), data_dir.to_path_buf()],
        },
        wanted_by: Some("default.target".to_string()),
    };
    render_service(&unit)
}

/// The `cortex.service` text `--install` writes, resolved from ambient state
/// (home, current binary, sb data dir, cortex.yml). `sb doctor` calls this
/// too, so drift is measured against exactly what an install would write now.
pub fn desired_systemd_unit(vault_root: &Path, config: &Config) -> Result<String> {
    log::debug!("desired_systemd_unit: vault_root={}", vault_root.display());
    let home = dirs::home_dir().ok_or_else(|| eyre::eyre!("Cannot determine home directory"))?;
    let binary = std::env::current_exe().context("failed to get current executable path")?;
    let data_dir = vault::paths::xdg_data_dir()
        .ok_or_else(|| eyre::eyre!("xdg_data_dir() returned None (set HOME or XDG_DATA_HOME)"))?
        .join("sb");
    service_unit(
        vault_root,
        config,
        &home,
        &binary,
        &data_dir,
        &vault::paths::cortex_config(),
    )
}

/// The unit text for a service that loads `service_config_path`. Its
/// `TimeoutStopSec` comes from that file, the same one the install guard
/// validates, so an install run with a different `--config` cannot render a
/// timeout the guard never checked. Everything else renders from `config`.
fn service_unit(
    vault_root: &Path,
    config: &Config,
    home: &Path,
    binary: &Path,
    data_dir: &Path,
    service_config_path: &Path,
) -> Result<String> {
    let service_config = Config::load_service_config(service_config_path)?;
    let config_path = service_config_path.exists().then_some(service_config_path);
    Ok(render_systemd_unit(
        home,
        binary,
        vault_root,
        data_dir,
        config_path,
        service_config.daemon.stop_timeout_secs,
        config,
    ))
}

/// Install a systemd user service for the daemon. Returns the lines sb
/// should print (paths written, follow-up systemctl commands).
fn install_systemd_service(vault_root: &Path, config: &Config) -> Result<Vec<String>> {
    log::debug!("install_systemd_service: vault_root={}", vault_root.display());
    ensure_stop_budget(&vault::paths::cortex_config())?;
    let mut lines = Vec::new();
    let service_dir = vault::systemd::user_unit_dir()?;

    std::fs::create_dir_all(&service_dir).context("failed to create systemd user dir")?;

    let service = desired_systemd_unit(vault_root, config)?;

    let service_path = service_dir.join("cortex.service");
    std::fs::write(&service_path, &service)?;
    lines.push(format!("Installed: {}", service_path.display()));
    log::debug!("install_systemd_service: wrote unit -> {}", service_path.display());

    // NOTE: no cortex-daily / cortex-weekly intel timers are installed. The
    // long-running daemon (`daemon --start`) schedules daily/weekly intel
    // in-process via tokio timers (see the `daily`/`weekly` arms of the select!
    // loop above). Installing systemd timers too ran intel TWICE - once in the
    // daemon and once as a separate oneshot process. `uninstall` still removes
    // any timers a prior install left behind.

    lines.push(String::new());
    lines.push("Run:".to_string());
    lines.push("  systemctl --user daemon-reload".to_string());
    lines.push("  systemctl --user enable --now cortex".to_string());
    lines.push("  (daily/weekly intel is scheduled inside the daemon - no separate timers)".to_string());

    Ok(lines)
}

/// Uninstall the systemd user service and timer units. Returns the lines sb
/// should print.
fn uninstall_systemd_service() -> Result<Vec<String>> {
    let service_dir = vault::systemd::user_unit_dir()?;

    let units = [
        "cortex.service",
        "cortex-daily.service",
        "cortex-daily.timer",
        "cortex-weekly.service",
        "cortex-weekly.timer",
    ];

    let mut lines = Vec::new();
    let mut removed = false;
    for unit in &units {
        let path = service_dir.join(unit);
        if path.exists() {
            std::fs::remove_file(&path)?;
            lines.push(format!("Removed: {}", path.display()));
            removed = true;
        }
    }

    if removed {
        lines.push("Run: systemctl --user daemon-reload".to_string());
    } else {
        lines.push("No service files found".to_string());
    }

    Ok(lines)
}

/// Show daemon status by shelling out to `systemctl --user status cortex --no-pager`,
/// mirroring borg's `--status` pattern. Returns the lines sb should print.
fn show_status() -> Result<Vec<String>> {
    let service_path = vault::systemd::user_unit_dir()?.join("cortex.service");

    if !service_path.exists() {
        return Ok(vec![
            "Daemon not installed. Run: sb cortex daemon --install".to_string(),
        ]);
    }

    let output = std::process::Command::new("systemctl")
        .args(["--user", "status", "cortex", "--no-pager"])
        .output()
        .context("Failed to run systemctl")?;
    // systemctl status returns non-zero when the unit is inactive/failed; the
    // stdout text is still what the user wants to read.
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<String> = stdout.lines().map(|s| s.to_string()).collect();
    if lines.is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Ok(stderr.lines().map(|s| s.to_string()).collect())
    } else {
        Ok(lines)
    }
}

/// Convert a human-friendly schedule string to a cron expression.
///
/// Supported formats:
///   "M-F 07:00"       -> "0 7 * * 1-5"
///   "Mon-Fri 07:00"   -> "0 7 * * 1-5"
///   "Sat-Sun 10:00"   -> "0 10 * * 0,6"
///   "Sun 22:00"       -> "0 22 * * 0"
///   "Mon 09:30"       -> "30 9 * * 1"
///   "07:00"           -> "0 7 * * *"
pub fn schedule_to_cron(schedule: &str) -> String {
    let parts: Vec<&str> = schedule.split_whitespace().collect();
    let (day_part, time_part) = if parts.len() >= 2 {
        (Some(parts[0]), parts[1])
    } else {
        (None, parts.first().copied().unwrap_or("00:00"))
    };

    let time_parts: Vec<&str> = time_part.split(':').collect();
    let hour = time_parts.first().copied().unwrap_or("0");
    let minute = time_parts.get(1).copied().unwrap_or("0");

    let dow = match day_part {
        None => "*".to_string(),
        Some(d) => day_spec_to_cron(d),
    };

    format!("{minute} {hour} * * {dow}")
}

/// Convert a day specifier to cron day-of-week field.
///
/// Supports: single days (Mon, Tue, Sun), ranges (M-F, Mon-Fri, Sat-Sun),
/// and common abbreviations.
fn day_spec_to_cron(spec: &str) -> String {
    // Check for range (e.g., "M-F", "Mon-Fri", "Sat-Sun")
    if let Some((start, end)) = spec.split_once('-') {
        let start_num = day_to_cron_num(start);
        let end_num = day_to_cron_num(end);
        if start_num <= end_num {
            format!("{start_num}-{end_num}")
        } else {
            // Wrap around (e.g., Fri-Mon -> 5,6,0,1)
            let mut days: Vec<u8> = Vec::new();
            let mut d = start_num;
            loop {
                days.push(d);
                if d == end_num {
                    break;
                }
                d = (d + 1) % 7;
            }
            days.iter().map(|d| d.to_string()).collect::<Vec<_>>().join(",")
        }
    } else {
        day_to_cron_num(spec).to_string()
    }
}

/// Map day name/abbreviation to cron number (0=Sun, 1=Mon, ..., 6=Sat).
fn day_to_cron_num(day: &str) -> u8 {
    match day.to_lowercase().as_str() {
        "m" | "mon" | "monday" => 1,
        "t" | "tu" | "tue" | "tuesday" => 2,
        "w" | "wed" | "wednesday" => 3,
        "th" | "thu" | "thursday" => 4,
        "f" | "fri" | "friday" => 5,
        "sa" | "sat" | "saturday" => 6,
        "su" | "sun" | "sunday" => 0,
        _ => 0,
    }
}

/// Compute Duration until the next occurrence of a human-friendly schedule.
///
/// Uses croner to parse the translated cron expression and find the next match.
pub fn duration_until_next(schedule: &str) -> Duration {
    let cron_expr = schedule_to_cron(schedule);
    let cron = match croner::Cron::from_str(&cron_expr) {
        Ok(c) => c,
        Err(e) => {
            log::error!("invalid schedule expression: schedule={schedule}, cron={cron_expr}, error={e}");
            return Duration::MAX;
        }
    };

    let now = chrono::Local::now();
    match cron.find_next_occurrence(&now, false) {
        Ok(next) => {
            let dur: chrono::Duration = next - now;
            dur.to_std().unwrap_or(Duration::from_secs(3600))
        }
        Err(e) => {
            log::error!("could not find next occurrence: schedule={schedule}, error={e}");
            Duration::MAX
        }
    }
}

mod model_load;
use model_load::StartupModel;
mod stop_budget;
use stop_budget::ensure_stop_budget;

#[cfg(test)]
mod jev;
#[cfg(test)]
mod tests;
