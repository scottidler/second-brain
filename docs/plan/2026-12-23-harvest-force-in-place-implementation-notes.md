# Implementation notes: `sb borg harvest --force` updates notes in place

## Phase 1: A working distiller in the session tests
### Design decisions
- One stub for both test worlds: `borg/tests/common/fabric.rs` (`StubFabric`), reached by lib tests as `crate::stub_fabric` through a `#[cfg(test)] #[path]` module in `borg/src/lib.rs`, and by integration tests as `common::fabric`. It names no `borg` type, so both compile it.
- The stub binary is a symlink to the checked-in `borg/tests/fixtures/stub-fabric.sh`: executing a script the test just wrote can fail with "text file busy" while a parallel test forks, which would degrade a distill at random.
- The reply is `reply.yml` beside the symlink: `StubFabric::reply(slug, summary)` changes what the next distill returns, `StubFabric::fail()` removes it.
- `publish_session` (`session/tests.rs`) replies with the test's `title` as the slug, so the existing "different slug" tests still inject a different slug.
- The stub emits no tags, so tag-union assertions see only the prior tags.
- `replay_lands_same_note.rs` injects the slug through the stub instead of rewriting `members.yml`, and asserts the replayed note carries the stub's summary.
- Proof the new test bites: with `dir=$(dirname "$0")` in `stub-fabric.sh` replaced by `exit 1`, `stub_fabric_distills_without_a_fallback` failed at its `fallback-reason: null` assertion with `fallback-reason: fabric-error` staged. Script restored.

### Deviations
- The doc names `slides_fabric` as the pattern (script written by the test); the stub is a checked-in script behind a symlink, for the reason above.
- Added `a_failing_stub_fabric_degrades_the_distill`, not listed in the doc: it covers the failing helper and keeps it from being dead code.
- `process_session_inner_names_file_from_title_slug_on_distiller_fallback` points back at a missing binary: it tests the fallback.

### Tradeoffs
- `#[path]` include vs a `test-util` feature on `borg`: the include needs no `Cargo.toml` change and adds nothing to a production build.

### Open questions
- The stub has one reply at a time. An end-to-end test that wants a different slug per session, with one failing inside a single `publish_plan`, needs the script to pick its reply from the transcript on stdin.
- The stub does not count calls; a test asserting the distiller is never called needs that added.
- `borg/src/pipeline/session/tests.rs` is at 1446 of the 1500-line limit.

## Phase 2: Update the note in place
### Design decisions
- `process_session_inner` (`pipeline/session.rs`) resolves with `resolve_prior_note` before the model for everything but a replace; a replace calls `identity::session_notes` under `NOTE_WRITE_LOCK`. Both feed one `target`, so the merge code has one path. The Phase 3 refusal goes between the `follows_prior` warning and `save_replaced_note`.
- `save_replaced_note` runs for a replace and for every `ResolveIntent::Replay` (so `replay --fork` too), never for nightly crash recovery. It reads the target, writes the copy, logs its path, then confirms the target is still there.
- `distilled.yml` is written right after the copy, for every session publish. A write failure is still only a warning, as before.
- `session_notes` treats a present `superseded-by:` key as superseded whatever its value, so a malformed one can never be a target.
- `remove_extras` returns nothing: the note already landed, so a failure is an error in the log.
- The staging check is in `harvest::run_with`, before the state lock and before clyde is asked for anything. It applies to `--dry-run` too, like `replay`.
- `force` is gone from `process_session` and `process_session_inner`: naming a new note was its only use.
- `StubFabric::move_during_distill` moves a file while the stub distiller runs, so the "note moved during the distill" test needs no sleep.
- The three harvest tests run the real `run_with` on the stub, so they also cover the planner to pipeline wiring of `replace`.

### Deviations
- `harvest_publish_path_force_overwrites_bare_slug_in_place` is deleted with the argument it tested. `a_replay_with_no_note_left_never_takes_an_occupied_filename` asserts the opposite behavior.
- "The `notes/` copy wins" is its own test, `a_replace_prefers_the_promoted_copy_over_the_one_in_the_inbox`, not part of `a_replace_finds_a_note_that_moved_during_the_distill`.
- `a_replace_that_retires_the_older_notes_writes_no_follows_link` is renamed `a_replace_writes_no_follows_link`.
- Comments that described the old fork behavior are corrected in the lines this phase touched. `borg/AGENTS.md` and the help text stay as they were, for Phase 4.

### Tradeoffs
- `session_notes` recognises the inbox as `inbox/` under the vault root, as cortex does, and ignores `vault.inbox-path`. That keeps the doc's signature; with a differently named inbox the only loss is the third tie-break.
- A replace no longer opens the receipts DB before the model call, so a broken DB does not stop it: its lookup does not use the DB.

### Proof that the tests bite
Each change was removed on its own and `cargo test -p borg --lib -p sb -- pipeline::session harvest:: replay` run. The tests that failed:
- Lookup moved before the model call: `a_replace_finds_a_note_that_moved_during_the_distill`.
- Old trace-and-hash lookup for a replace: that test, `a_replace_keeps_the_path_and_everything_borg_does_not_own`, `a_force_reharvest_without_fork_replaces_the_prior_note`, `a_replace_prefers_the_promoted_copy_over_the_one_in_the_inbox`, and seven more.
- Fresh filename instead of the target's path: `a_replace_keeps_the_path_and_everything_borg_does_not_own`, `a_force_reharvest_without_fork_replaces_the_prior_note`, and ten more.
- `date:`, `status:`, tags or other keys not carried (four separate runs): `a_replace_keeps_the_path_and_everything_borg_does_not_own` each time.
- `follows:` written on a replace: `a_replace_writes_no_follows_link`.
- No copy saved: `a_replace_saves_the_note_it_overwrites`, `a_replace_that_cannot_save_the_note_changes_nothing`.
- Copy skipped for `replay --fork`: `a_replace_saves_the_note_it_overwrites`.
- `distilled.yml` written before the copy, or a failed copy ignored: `a_replace_that_cannot_save_the_note_changes_nothing`.
- Any `type:` accepted, or superseded notes accepted: `a_replace_ignores_notes_that_are_not_the_sessions_own`, `session_notes_leaves_out_other_types_and_never_picks_a_superseded_note`.
- Each ordering rule removed (`date`, `ingested`, inbox, path): `session_notes_picks_the_newest_date_then_ingested_then_promoted_then_path`. The inbox rule also fails `a_replace_prefers_the_promoted_copy_over_the_one_in_the_inbox`.
- Vault scan error swallowed: `session_notes_fails_on_a_vault_it_cannot_read`.
- Old bare-slug overwrite, or an occupied path treated as success: `a_replay_with_no_note_left_never_takes_an_occupied_filename`.
- Extras left in place: `a_replace_ignores_notes_that_are_not_the_sessions_own`. A removal failure returned as an error: `a_replace_that_cannot_remove_an_extra_still_lands`.
- `replace` set per run instead of per thread: `a_resumed_session_that_grew_is_a_follow_up_and_keeps_its_first_note`.
- `replace` only for a session in the harvest state, or not passed to the pipeline: `a_forced_session_missing_from_the_state_is_a_replace`.
- Staging check removed, or applied to `--fork` too: `a_forced_replace_requires_staging`.

### Open questions
- `write_atomic_new` covers nightly new notes and follow-ups too, as the doc says. If a session's slug and its `slug--<id8>` name are both taken (the third note of one session with the same slug), the publish now fails and is recorded `failed`. Before, it overwrote the second note silently. The cursor still advances, so that session is not retried until it grows.
- Two lines have no test that fails without them. The existence check after the copy: its window is inside one function. The filter that skips an extra already gone: in tests the removal ignores missing files by itself.

### Phase 2 addendum (orchestrator review)
- Supersedes the open question about both filenames being taken: `harvest_publish_path` (`borg/src/pipeline/session.rs`) now returns `<slug>--<id8>--<trace>.md` as a third name, so a nightly third note is neither dropped nor written over the second. The doc's "No target" section records it. All three names taken is still an error.

## Phase 3: Refuse degraded results and outdated replays
### Design decisions
- `refuse_degraded` (`borg/src/pipeline/session.rs`) builds the refusal as an `Ok(IngestResult)` with `Failed` and `QualityBlocked`, not an `Err`: `process_session` stamps every `Err` as `publish-failed`. `process_content` then writes the stage to the receipt unchanged.
- The check sits inside the block that saves the copy, so "there is a target and (replace or `ResolveIntent::Replay`)" is one condition for both. Nightly crash recovery never enters it.
- The reason names the cause (`fabric-error`, or `enumeration-shortfall` when there is no fallback reason), the note, and the staged file. If staging the file fails, the reason names no file.
- The outdated check is `refuse_outdated` (`borg/src/replay.rs`), under the harvest lock, so no harvest can change the current note between the check and the write.
- Its refusal is a typed error, `OutdatedTrace`, like `HarvestLockHeld`. A named trace returns it as an error; a bulk replay catches it, emits `ReplayEvent::MatchingItemSkipped` and counts `ReplayReport.skipped`.
- A current note with no `trace:` key is refused too. Nothing shows which trace made it, and the doc's rule is that a replay only rewrites the note its trace produced. The message offers `--fork` and `sb borg harvest --force`.
- `harvest::publish::count_failed` feeds both the header (`render_published_header`, `sb/src/cli/borg/render.rs`) and the log line. The header always shows the failed count, `0 failed` included.
- `StubFabric::calls` counts every run of the stub, whatever its arguments.
- "Session pipeline completed" is now "finished": the line also logs for a refusal.
- `a_degraded_distill_never_overwrites_a_note` covers the three publishes at the handler; `a_degraded_distill_never_overwrites_a_note_in_a_forced_harvest` (`borg/src/harvest/tests.rs`) covers the receipt and the harvest state through `run_with`. One name filter runs both.

### Deviations
- A stage-2 `--dry-run` now reads `members.yml` and runs the outdated check, so it no longer promises a replay that would be refused. A trace with no `members.yml` therefore errors on a dry run, as it does live.
- Three tests the doc does not list: `a_refusal_that_cannot_stage_the_distillation_still_refuses`, `a_bulk_replay_skips_the_outdated_trace_and_replays_the_current_one`, `a_replay_refuses_when_the_current_note_records_no_trace`.

### Tradeoffs
- Naming one outdated trace exits 1, like the other replay refusals (scratch trace, no staging, no `members.yml`), instead of exit 0 with a `failed` line: nothing ran. A degraded result still exits 0, as a failed thread does today, and so does a bulk run with skips.
- The check adds one vault scan per stage-2 replay, before the model call. The post-model lookup stays, because cortex can move the note meanwhile.

### Proof that the tests bite
Each change was removed or altered on its own in one instrumented build, and `pipeline::session harvest replay` (borg) and `harvest` (sb) were run for each. With no alteration, everything passed. The tests that failed:
- No refusal: `a_degraded_distill_never_overwrites_a_note`, its `_in_a_forced_harvest` twin, `a_refusal_that_cannot_stage_the_distillation_still_refuses`.
- Refusal for a replace only, not `replay --fork`: `a_degraded_distill_never_overwrites_a_note`, `a_refusal_that_cannot_stage_the_distillation_still_refuses`.
- Refusal reaching crash recovery: `crash_recovery_still_completes_when_degraded`.
- Refusal with no target: `a_degraded_distill_still_publishes_a_new_session` and two older tests.
- A failed tag classifier counted as degraded: `a_failed_tag_classifier_does_not_block_a_replace` and 16 more.
- Refusal returned as an `Err`: the same three as "no refusal", the harvest one on its receipt.
- A staging failure propagated: `a_refusal_that_cannot_stage_the_distillation_still_refuses`.
- `refused-distilled.yml` not written, the copy saved first, or `distilled.yml` written first (three runs): `a_degraded_distill_never_overwrites_a_note` each time.
- Harvest state updated for a failed thread: `a_degraded_distill_never_overwrites_a_note_in_a_forced_harvest`.
- No outdated check, or a distill before it: `replaying_an_outdated_trace_changes_nothing`, `a_bulk_replay_skips_the_outdated_trace_and_replays_the_current_one`, `a_replay_refuses_when_the_current_note_records_no_trace`.
- Bulk counting it as failed: the first two of those. Dry run answered before the check: the first.
- A note with no trace accepted: `a_replay_refuses_when_the_current_note_records_no_trace`.
- No current note refused, or the check applied to `--fork`: `a_bulk_replay_skips_the_outdated_trace_and_replays_the_current_one`.
- `count_failed` returning 0: `the_harvest_header_counts_failures_apart_from_published_threads` and the forced-harvest test. The old header: the former.

### Open questions
- The log line in `borg/src/harvest.rs` has no test; it shares `count_failed` with the header, which does.

## Phase 4: End-to-end test, help text and docs
### Design decisions
- `borg/tests/force_updates_in_place.rs` runs three sessions through `plan_harvest` and `publish_plan` twice. The sessions are days apart so each is its own thread, and no session gets a second note, so the installed `rkvr` is never called.
- The stub picks its reply from the transcript on stdin: `StubFabric::reply_for(marker, slug, summary)` and `StubFabric::fail_for(marker)` (`borg/tests/common/fabric.rs`, `borg/tests/fixtures/stub-fabric.sh`). Without a matching marker it answers from `reply.yml` as before.
- The test sandboxes `XDG_DATA_HOME` with `common::XdgSandbox` and sets `BORG_DISABLE_NOTIFICATIONS`.
- `plan_label` (`sb/src/cli/borg/render.rs`) reads `ThreadDecision::replace` before the decision, so a replace is labelled `[replace]` whether it was planned as a follow-up or as new.
- The replay `--fork` help was wrong (it spoke of a fresh note beside the older ones) and now says what it does: rewrite the note the trace produced, or publish a new one, and leave the others.
- `borg/AGENTS.md`: contract 11 is corrected and the replace rules are a new contract 12.
- The `follows:` comment in `replay.rs` said it survives a replace. It does not (a replace writes none), so the comment now says only `--fork` carries it.

### Deviations
- A `--force` session that has never been published also prints `[replace]` in a dry run. The doc defines a replace as `--force` without `--fork`, and a dry run does not scan the vault, so it cannot tell whether a note exists.

### Tradeoffs
- Marker files in the stub vs one reply file per call order: threads run concurrently, so call order is not fixed.

### Proof that the tests bite
Each change was removed on its own, then the source restored.
- Fresh filename instead of the target's path (`process_session_inner`): `a_forced_harvest_updates_every_note_where_it_is` failed at "a forced harvest renames and adds nothing".
- Refusal disabled: the same test failed at "exactly one session fails", with no failed session.
- The `replace` arm removed from `plan_label`: `the_dry_run_labels_a_replace_as_a_replace` failed with `follow-up` where `replace` was expected.

### Open questions
- None.

## Audit fixes (panel round 2)

### Design decisions
- `session_notes` (`borg/src/harvest/identity.rs`) takes the trace the harvest state records and prefers the note that carries it. A forced harvest passes the entry it was planned from, a replay loads the state file.
- `OutdatedTrace` moved to `harvest::identity`, because the check now also runs in `process_session_inner`, under the write lock.
- A replay with no note in the vault falls back to the receipt's note path only when that note is outside the vault. Supersedes the Phase 2 tradeoff that says a differently placed inbox loses only a tie-break.
- `render_note` (`borg/src/markdown.rs`) quotes a carried key that needs it. This also fixes replays, which wrote broken frontmatter for such a key before this work.
- A publish that is not a replace or a replay stages `distilled.yml` right after the model call, as v0.22.11 did.
- A bulk replay prints its totals: `replay: 3 replayed, 2 skipped, 1 failed`.

### Deviations
- The audit fixes are one commit after Phase 4, not folded into the phase commits.
- `follows_survives_a_replace` is renamed `follows_survives_a_replay_with_fork`, which is what it tests.

### Tradeoffs
- Quoting keys in the shared renderer vs. only in the session handler: every caller writes keys through the same loop, and a key that needs no quotes is unchanged.

### Proof that the tests bite
Each fix was removed on its own and the session, harvest, replay and markdown tests run. The unaltered control passed.
- Recorded trace ignored: `session_notes_picks_the_recorded_trace_over_a_newer_note`, `a_forced_harvest_after_a_fork_keeps_the_recorded_notes_path`, `a_bulk_replay_skips_the_outdated_trace_and_replays_the_current_one`. Not passed by the session handler: the last two. Not passed by the replay: the last one.
- No second check under the lock: `a_replay_never_overwrites_a_note_another_trace_wrote_meanwhile`.
- No receipt fallback: `a_replay_finds_its_note_in_an_inbox_outside_the_vault`.
- `distilled.yml` written late: `a_new_notes_distillation_is_staged_before_the_note_is_written`, and four more.
- Key not quoted: `a_replace_keeps_the_path_and_everything_borg_does_not_own`.
- Totals swapped: `a_bulk_replay_ends_with_its_totals`.

### Open questions
None.
