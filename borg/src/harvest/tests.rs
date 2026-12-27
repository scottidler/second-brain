#![allow(clippy::unwrap_used)]
use super::*;
use std::sync::Mutex;
use tempfile::TempDir;

use contract::{BodyMessage, ParseRejection, ParsedExport, SessionRecord, parse_export};
use watermark::{Reappearance, body_hash, thread_body_text};

use crate::config::StagingLayout;
use crate::stages::artifact::FsArtifactStore;

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../config/eval/harvest/golden-2026-07-02.json"
);
const SAME_CWD: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../config/eval/harvest/same-cwd-unrelated.json"
);
const REJECTS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../config/eval/harvest/reject-cases.json");
const SINGLE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../config/eval/harvest/single-repo-session.json"
);

fn load(path: &str) -> SessionExport {
    parse_export(&std::fs::read(path).unwrap_or_else(|e| panic!("read {path}: {e}")))
        .unwrap()
        .export
}

/// In-memory reader so selection/clustering/watermark logic runs without the
/// clyde binary. Records every `export_with_body` id so tests can assert a
/// Skip fetched NO body ("skip WITHOUT re-distilling"). `parse_rejections` are
/// carried out of `export_bulk` alongside the good records, exactly as the real
/// per-record parse boundary does.
struct FakeReader {
    bulk: SessionExport,
    parse_rejections: Vec<ParseRejection>,
    bodies: std::collections::BTreeMap<String, Vec<BodyMessage>>,
    with_body_calls: Mutex<Vec<String>>,
    include_archived_calls: Mutex<Vec<bool>>,
}

impl FakeReader {
    fn new(bulk: SessionExport) -> Self {
        Self {
            bulk,
            parse_rejections: Vec::new(),
            bodies: std::collections::BTreeMap::new(),
            with_body_calls: Mutex::new(Vec::new()),
            include_archived_calls: Mutex::new(Vec::new()),
        }
    }

    fn with_parse_rejections(mut self, rejections: Vec<ParseRejection>) -> Self {
        self.parse_rejections = rejections;
        self
    }

    fn with_body(mut self, id: &str, body: Vec<BodyMessage>) -> Self {
        self.bodies.insert(id.to_string(), body);
        self
    }

    fn body_fetch_count(&self) -> usize {
        self.with_body_calls.lock().unwrap().len()
    }
}

impl reader::ExportReader for FakeReader {
    async fn export_bulk(
        &self,
        _cursor: Option<i64>,
        _since: Option<&str>,
        _limit: Option<usize>,
        include_archived: bool,
    ) -> eyre::Result<ParsedExport> {
        self.include_archived_calls.lock().unwrap().push(include_archived);
        Ok(ParsedExport {
            export: self.bulk.clone(),
            rejections: self.parse_rejections.clone(),
        })
    }

    async fn export_with_body(&self, id: &str) -> eyre::Result<SessionRecord> {
        self.with_body_calls.lock().unwrap().push(id.to_string());
        let mut rec = self
            .bulk
            .sessions
            .iter()
            .find(|s| s.session_id == id)
            .cloned()
            .unwrap_or_else(|| panic!("fake reader has no record for {id}"));
        rec.body = Some(self.bodies.get(id).cloned().unwrap_or_default());
        Ok(rec)
    }
}

fn opts(min_msgs: usize, patterns: &[&str], force: bool) -> HarvestOpts {
    HarvestOpts {
        selection: SelectionConfig::compile(min_msgs, &patterns.iter().map(|s| s.to_string()).collect::<Vec<_>>())
            .unwrap(),
        thread_window: Duration::hours(2),
        force,
        fork: false,
        republished: Default::default(),
    }
}

fn msg(text: &str) -> Vec<BodyMessage> {
    vec![BodyMessage {
        role: Some("user".into()),
        text: Some(text.into()),
        subagent: false,
    }]
}

// ---- Golden fixture (success criterion): exact ids, cluster count, note count.

#[tokio::test]
async fn golden_fixture_selects_expected_ids_and_one_note() {
    let export = load(GOLDEN);
    let reader = FakeReader::new(export.clone());
    let plan = plan_harvest(&reader, export, &opts(6, &[], false), &WatermarkState::default())
        .await
        .unwrap();

    // Exactly one thread / one note.
    assert_eq!(plan.threads.len(), 1, "golden arc -> 1 note");
    let thread = &plan.threads[0];
    assert_eq!(
        thread.member_ids,
        vec![
            "871f6428-92d8-4035-a66c-87f6d1edee83".to_string(),
            "4ae69e3a-6bde-47d3-946d-c9757f810610".to_string(),
        ]
    );
    assert_eq!(thread.primary_id, "871f6428-92d8-4035-a66c-87f6d1edee83");
    assert_eq!(thread.total_msgs, 806);
    assert_eq!(thread.decision, Reappearance::NewNote);

    // The two personal sessions are rejected (skipped-personal / non-repo cwd).
    let mut rejected: Vec<&str> = plan.rejections.iter().map(|r| r.session_id.as_str()).collect();
    rejected.sort();
    assert_eq!(
        rejected,
        vec![
            "4e55a52c-f0be-40eb-88a7-3184c7640738",
            "9521f589-1243-4264-8302-ce28d9e524ff",
        ]
    );
    for r in &plan.rejections {
        assert!(r.record.reason.contains("skipped-personal"), "{}", r.record.reason);
    }
    assert_eq!(plan.new_cursor, 1500);
    // NewNote never fetches a body (that is the publish step).
    assert_eq!(reader.body_fetch_count(), 0);
}

// ---- Same-cwd-unrelated (success criterion): must NOT merge.

#[tokio::test]
async fn same_cwd_unrelated_does_not_merge() {
    let export = load(SAME_CWD);
    let reader = FakeReader::new(export.clone());
    let plan = plan_harvest(&reader, export, &opts(6, &[], false), &WatermarkState::default())
        .await
        .unwrap();
    assert_eq!(plan.threads.len(), 2, "sessions >2h apart stay separate notes");
    assert_eq!(plan.rejections.len(), 0);
}

// ---- harvest-run integrity: duplicate session_id, fail-closed.

#[tokio::test]
async fn duplicate_session_id_byte_identical_collapses_to_one_candidate() {
    // clyde declares `session_id TEXT NOT NULL UNIQUE`, so a well-formed
    // export cannot contain the same id twice - but a byte-identical repeat
    // (the exact same record twice) is harmless and collapses to one
    // candidate rather than failing the run.
    let mut export = load(SINGLE);
    let dup = export.sessions[0].clone();
    export.sessions.push(dup);
    assert_eq!(export.sessions.len(), 2, "export now carries the same record twice");

    let reader = FakeReader::new(export.clone());
    let plan = plan_harvest(&reader, export, &opts(6, &[], false), &WatermarkState::default())
        .await
        .expect("a byte-identical duplicate must not fail the run");
    assert_eq!(
        plan.threads.len(),
        1,
        "the duplicate collapses to exactly one candidate/thread"
    );
    assert_eq!(plan.rejections.len(), 0);
}

#[tokio::test]
async fn duplicate_session_id_with_differing_content_fails_the_run_loudly() {
    // The SAME session_id appearing twice with ANY differing field is an
    // export-contract violation (the schema declares session_id UNIQUE) - a
    // "keep the record with more messages" merge rule was specced and
    // withdrawn, so this must fail closed rather than silently pick one.
    let mut export = load(SINGLE);
    let dup_id = export.sessions[0].session_id.clone();
    let mut differing = export.sessions[0].clone();
    differing.n_msgs += 1;
    export.sessions.push(differing);

    let reader = FakeReader::new(export.clone());
    let err = plan_harvest(&reader, export, &opts(6, &[], false), &WatermarkState::default())
        .await
        .expect_err("a duplicate session_id with differing content must fail the run loudly");
    let msg = format!("{err:#}");
    assert!(msg.contains(&dup_id), "error must name the session id: {msg}");
    assert!(
        msg.contains("UNIQUE"),
        "error must cite the export contract's uniqueness guarantee: {msg}"
    );
    assert!(msg.contains("twice"), "{msg}");
}

// ---- Rejects (success criterion): rejection.yml + rejected receipts row.

#[tokio::test]
async fn reject_cases_each_fail_their_own_gate() {
    let export = load(REJECTS);
    let reader = FakeReader::new(export.clone());
    let plan = plan_harvest(
        &reader,
        export,
        &opts(6, &["security-review"], false),
        &WatermarkState::default(),
    )
    .await
    .unwrap();
    assert_eq!(plan.threads.len(), 0);
    assert_eq!(plan.rejections.len(), 5);

    let reason_for = |suffix: &str| {
        plan.rejections
            .iter()
            .find(|r| r.session_id.ends_with(suffix))
            .map(|r| r.record.reason.clone())
            .unwrap_or_else(|| panic!("no rejection ending {suffix}"))
    };
    assert!(reason_for("dorm").contains("not dormant"));
    assert!(reason_for("perso").contains("skipped-personal"));
    assert!(reason_for("norepo").contains("is not a repo"));
    assert!(reason_for("belowbar").contains("below message threshold"));
    assert!(reason_for("excludedp").contains("excluded by pattern"));
}

#[tokio::test]
async fn write_rejections_leaves_yaml_and_a_rejected_receipts_row() {
    let export = load(REJECTS);
    let reader = FakeReader::new(export.clone());
    let plan = plan_harvest(
        &reader,
        export,
        &opts(6, &["security-review"], false),
        &WatermarkState::default(),
    )
    .await
    .unwrap();

    let staging = TempDir::new().unwrap();
    let store = FsArtifactStore::new(staging.path(), StagingLayout::PerTrace);
    let conn = crate::receipts::open_memory().unwrap();

    write_rejections(&store, &conn, &plan.rejections).unwrap();

    for rej in &plan.rejections {
        // rejection.yml forensic artifact, keyed by the selection-time trace.
        let read_back = store.read_rejection(&rej.trace_id).unwrap();
        let record = read_back.unwrap_or_else(|| panic!("no rejection.yml for {}", rej.trace_id));
        assert_eq!(record.gate, crate::types::GateId::Selection);
        assert_eq!(record.trace, rej.trace_id);
    }

    // Every reject is a `rejected` receipts row keyed by its trace.
    let rejected = crate::receipts::query(
        &conn,
        &crate::receipts::Filter {
            status: Some(vault::receipts::ReceiptStatus::Rejected),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(rejected.len(), plan.rejections.len());
    for row in &rejected {
        assert_eq!(row.kind, "session", "an honest session kind, never lying as text/url");
        assert!(row.failure_reason.is_some());
    }
}

/// A plan over [`REJECTS`], traces freshly generated like every real run.
async fn reject_plan() -> HarvestPlan {
    let export = load(REJECTS);
    plan_harvest(
        &FakeReader::new(export.clone()),
        export,
        &opts(6, &["security-review"], false),
        &WatermarkState::default(),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn a_repeated_reject_dates_its_row_instead_of_adding_one() {
    let staging = TempDir::new().unwrap();
    let store = FsArtifactStore::new(staging.path(), StagingLayout::PerTrace);
    let conn = crate::receipts::open_memory().unwrap();
    let (first, second) = (reject_plan().await.rejections, reject_plan().await.rejections);
    assert!(!first.is_empty());
    assert_ne!(
        first[0].trace_id, second[0].trace_id,
        "each run generates its own traces"
    );

    write_rejections(&store, &conn, &first).unwrap();
    conn.execute("UPDATE receipts SET received_at='2024-01-01T00:00:00Z'", [])
        .unwrap();
    write_rejections(&store, &conn, &second).unwrap();

    let rows = crate::receipts::query(&conn, &crate::receipts::Filter::default()).unwrap();
    let ids = |it: Vec<String>| it.into_iter().collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        ids(rows.iter().map(|r| r.trace_id.clone()).collect()),
        ids(first.iter().map(|r| r.trace_id.clone()).collect()),
        "the first run's rows are the only rows"
    );
    // The harvest drift guard reads this count to tell whether harvest ran.
    let recent = crate::receipts::count_kind_since(
        &conn,
        vault::receipts::ReceiptKind::Session,
        &crate::receipts::hours_ago_iso(1),
    )
    .unwrap();
    assert_eq!(recent as usize, first.len(), "every repeat is dated now");
    for (old, new) in first.iter().zip(&second) {
        assert_eq!(
            store.read_rejection(&old.trace_id).unwrap().unwrap().trace,
            old.trace_id
        );
        assert!(
            store.read_rejection(&new.trace_id).unwrap().is_none(),
            "no second rejection.yml"
        );
    }
}

#[tokio::test]
async fn a_reject_for_a_new_reason_gets_its_own_row() {
    let staging = TempDir::new().unwrap();
    let store = FsArtifactStore::new(staging.path(), StagingLayout::PerTrace);
    let conn = crate::receipts::open_memory().unwrap();
    let first = reject_plan().await.rejections;
    let mut second = reject_plan().await.rejections;
    second[0].record.reason = "another reason".to_string();

    write_rejections(&store, &conn, &first).unwrap();
    write_rejections(&store, &conn, &second).unwrap();

    let rows = crate::receipts::query(&conn, &crate::receipts::Filter::default()).unwrap();
    assert_eq!(rows.len(), first.len() + 1);
    assert!(rows.iter().any(|r| r.trace_id == second[0].trace_id));
}

// ---- Watermark: rerun with unchanged catalog is a no-op.

#[tokio::test]
async fn rerun_with_unchanged_catalog_is_a_no_op() {
    let export = load(SINGLE);
    let primary = "2dda6936-3fb5-47bc-9c88-9306416bdb11";
    let body = msg("the original transcript");

    // First run: NewNote.
    let reader = FakeReader::new(export.clone()).with_body(primary, body.clone());
    let plan1 = plan_harvest(
        &reader,
        export.clone(),
        &opts(6, &[], false),
        &WatermarkState::default(),
    )
    .await
    .unwrap();
    assert_eq!(plan1.threads[0].decision, Reappearance::NewNote);

    // Simulate publish: advance cursor + record the snapshot.
    let mut state = apply_plan_to_state(WatermarkState::default(), &plan1);
    let published_hash = body_hash(&thread_body_text(&[(primary.to_string(), body.clone())]));
    record_published(
        &mut state,
        primary,
        "inbox/2dda6936.md",
        plan1.threads[0].total_msgs,
        &published_hash,
        &plan1.threads[0].trace_id,
    );

    // Second run, identical catalog + a reader that would PANIC-track any body
    // fetch: n-msgs unchanged -> cheap-filter Skip, no fetch, nothing publishable.
    let reader2 = FakeReader::new(export.clone()).with_body(primary, body.clone());
    let plan2 = plan_harvest(&reader2, export, &opts(6, &[], false), &state)
        .await
        .unwrap();
    assert_eq!(plan2.threads[0].decision, Reappearance::Skip { snapshot_update: None });
    assert_eq!(reader2.body_fetch_count(), 0, "cheap filter must not fetch a body");
    assert_eq!(plan2.publishable().count(), 0, "unchanged rerun lands no note");
}

// ---- Watermark: resumed session (body hash changed) -> follow-up.

#[tokio::test]
async fn resumed_session_body_hash_changed_is_follow_up() {
    let export = load(SINGLE);
    let primary = "2dda6936-3fb5-47bc-9c88-9306416bdb11";
    let original = msg("the original transcript");

    // Seed a published snapshot at 70 msgs / original hash.
    let mut state = WatermarkState {
        cursor: Some(1800),
        ..Default::default()
    };
    let original_hash = body_hash(&thread_body_text(&[(primary.to_string(), original.clone())]));
    record_published(
        &mut state,
        primary,
        "inbox/2dda6936.md",
        70,
        &original_hash,
        "hv-orig01",
    );

    // Re-appear with grown n-msgs AND a different body (a resume).
    let mut grown = export.clone();
    grown.sessions[0].n_msgs = 90;
    let resumed_body = msg("the original transcript PLUS a resumed follow-up turn");
    let reader = FakeReader::new(grown.clone()).with_body(primary, resumed_body);

    let plan = plan_harvest(&reader, grown, &opts(6, &[], false), &state)
        .await
        .unwrap();
    assert!(matches!(plan.threads[0].decision, Reappearance::FollowUp { .. }));
    assert_eq!(
        reader.body_fetch_count(),
        1,
        "changed n-msgs triggers the deep-check fetch"
    );
    assert_eq!(plan.publishable().count(), 1, "a follow-up note lands");
}

// ---- Watermark: unchanged body but grown n-msgs -> Skip WITHOUT re-distilling.

#[tokio::test]
async fn unchanged_body_skips_and_advances_without_redistilling() {
    let export = load(SINGLE);
    let primary = "2dda6936-3fb5-47bc-9c88-9306416bdb11";
    let body = msg("the original transcript");

    let mut state = WatermarkState {
        cursor: Some(1800),
        ..Default::default()
    };
    let hash = body_hash(&thread_body_text(&[(primary.to_string(), body.clone())]));
    record_published(&mut state, primary, "inbox/2dda6936.md", 70, &hash, "hv-test01");

    // n-msgs grew (metadata churn) but the body is byte-identical.
    let mut grown = export.clone();
    grown.sessions[0].n_msgs = 90;
    let reader = FakeReader::new(grown.clone()).with_body(primary, body.clone());

    let plan = plan_harvest(&reader, grown, &opts(6, &[], false), &state)
        .await
        .unwrap();
    match &plan.threads[0].decision {
        Reappearance::Skip {
            snapshot_update: Some(e),
        } => assert_eq!(e.n_msgs, 90),
        other => panic!("expected Skip with snapshot advance, got {other:?}"),
    }
    assert_eq!(
        plan.publishable().count(),
        0,
        "no re-distill: an unchanged body never re-publishes"
    );

    // Apply the advance; a third run cheap-filters (90 == 90), no fetch.
    let state2 = apply_plan_to_state(state, &plan);
    assert_eq!(state2.published[primary].n_msgs, 90);
    let mut grown2 = export.clone();
    grown2.sessions[0].n_msgs = 90;
    let reader2 = FakeReader::new(grown2.clone()).with_body(primary, body);
    let plan3 = plan_harvest(&reader2, grown2, &opts(6, &[], false), &state2)
        .await
        .unwrap();
    assert_eq!(plan3.threads[0].decision, Reappearance::Skip { snapshot_update: None });
    assert_eq!(
        reader2.body_fetch_count(),
        0,
        "advanced snapshot -> cheap filter, never re-fetches"
    );
}

// ---- Force re-distills a published, unchanged session.

#[tokio::test]
async fn force_redistills_published_session() {
    let export = load(SINGLE);
    let primary = "2dda6936-3fb5-47bc-9c88-9306416bdb11";
    let body = msg("the original transcript");
    let mut state = WatermarkState::default();
    let hash = body_hash(&thread_body_text(&[(primary.to_string(), body.clone())]));
    record_published(&mut state, primary, "inbox/2dda6936.md", 70, &hash, "hv-test01");

    let reader = FakeReader::new(export.clone()).with_body(primary, body);
    let plan = plan_harvest(&reader, export, &opts(6, &[], true), &state)
        .await
        .unwrap();
    assert!(matches!(plan.threads[0].decision, Reappearance::FollowUp { .. }));
    assert_eq!(
        reader.body_fetch_count(),
        0,
        "force needs no hash - it re-distills regardless"
    );
}

#[tokio::test]
async fn resuming_a_forced_run_skips_only_what_it_already_republished() {
    let ids = [
        "871f6428-92d8-4035-a66c-87f6d1edee83",
        "4ae69e3a-6bde-47d3-946d-c9757f810610",
    ];
    let mut export = load(GOLDEN);
    let mut state = WatermarkState::default();
    for id in ids {
        let n_msgs = export.sessions.iter().find(|s| s.session_id == id).unwrap().n_msgs;
        record_published(&mut state, id, "/v/n.md", n_msgs, "h", "hv-1");
    }
    let mut resumed = opts(6, &[], true);
    resumed.republished.insert(ids[0].to_string());
    let reader = FakeReader::new(export.clone());

    let plan = plan_harvest(&reader, export.clone(), &resumed, &state).await.unwrap();
    let publishable: Vec<&str> = plan.publishable().map(|t| t.primary_id.as_str()).collect();
    assert_eq!(publishable, [ids[1]], "only the unfinished session is forced");

    // The finished session grew after the interrupted run: still a follow-up.
    export
        .sessions
        .iter_mut()
        .find(|s| s.session_id == ids[0])
        .unwrap()
        .n_msgs += 10;
    let reader = FakeReader::new(export.clone()).with_body(ids[0], msg("more was said"));
    let plan = plan_harvest(&reader, export, &resumed, &state).await.unwrap();
    assert_eq!(plan.publishable().count(), 2);
}

#[test]
fn republished_since_counts_only_notes_that_landed_after_the_cutoff() {
    let tmp = TempDir::new().unwrap();
    let conn = receipts::open_at(&tmp.path().join("receipts.db")).unwrap();
    let mut state = WatermarkState::default();
    for (id, trace) in [
        ("old", "hv-old"),
        ("new", "hv-new"),
        ("open", "hv-open"),
        ("gone", "hv-gone"),
    ] {
        record_published(&mut state, id, "/v/n.md", 9, "h", trace);
        if id != "gone" {
            receipts::record_received(&conn, trace, IngestMethod::Harvest, ReceiptKind::Session, "x").unwrap();
        }
        if id == "old" || id == "new" {
            assert!(receipts::mark_succeeded(&conn, trace, "/v/n.md", false).unwrap());
        }
    }
    conn.execute(
        "UPDATE receipts SET terminal_at='2026-07-01T00:00:00Z' WHERE trace_id='hv-old'",
        [],
    )
    .unwrap();
    conn.execute(
        "UPDATE receipts SET terminal_at='2026-07-02T00:00:00Z' WHERE trace_id='hv-new'",
        [],
    )
    .unwrap();

    let done = republished_since(&conn, &state, "2026-07-02T00:00:00Z").unwrap();
    assert_eq!(done, HashSet::from(["new".to_string()]));
}

#[tokio::test]
async fn run_with_dry_run_writes_nothing_and_reports_selection() {
    // `sb borg harvest --dry-run` lists selections/rejections and
    // writes NOTHING. Drives the corrected deterministic golden outcome
    // (2 selected -> 1 thread note, 2 rejected) through the run core.
    let reader = FakeReader::new(load(GOLDEN));
    let mut config = crate::config::Config::default();
    config.harvest.min_msgs = 6; // the golden fixture's selection bar
    let tmp = TempDir::new().unwrap();
    let state_path = tmp.path().join("harvest-state.json");

    let report = run_with(
        &reader,
        &config,
        &state_path,
        RunArgs {
            dry_run: true,
            ..Default::default()
        },
    )
    .await
    .expect("dry-run");

    assert!(report.dry_run);
    assert!(report.outcomes.is_empty(), "dry-run publishes nothing");
    assert_eq!(report.plan.publishable().count(), 1, "one thread note");
    assert_eq!(report.plan.rejections.len(), 2, "two personal/non-repo rejects");
    // Writes nothing: no state JSON, and no body fetches (a fresh catalog is
    // all NewNote, so the deep-check body-fetch path never runs at plan time).
    assert!(!state_path.exists(), "dry-run must not write the state file");
    assert_eq!(reader.body_fetch_count(), 0, "dry-run fetches no bodies");
}

#[tokio::test]
async fn separately_published_sessions_stay_apart() {
    let ids = [
        "871f6428-92d8-4035-a66c-87f6d1edee83",
        "4ae69e3a-6bde-47d3-946d-c9757f810610",
    ];
    let export = load(GOLDEN);
    let mut state = WatermarkState::default();
    for id in ids {
        let n_msgs = export.sessions.iter().find(|s| s.session_id == id).unwrap().n_msgs;
        record_published(&mut state, id, "/v/n.md", n_msgs, "h", "hv-1");
    }
    let reader = FakeReader::new(export.clone());

    let forced = plan_harvest(&reader, export.clone(), &opts(6, &[], true), &state)
        .await
        .unwrap();
    let mut primaries: Vec<&str> = forced.publishable().map(|t| t.primary_id.as_str()).collect();
    primaries.sort_unstable();
    assert_eq!(primaries, [ids[1], ids[0]], "each published session keeps its own note");

    let steady = plan_harvest(&reader, export, &opts(6, &[], false), &state)
        .await
        .unwrap();
    assert_eq!(steady.threads.len(), 2, "a re-offered row does not merge two owners");
    assert_eq!(steady.publishable().count(), 0, "unchanged sessions publish nothing");
}

#[tokio::test]
async fn only_an_explicit_since_reads_archived_sessions() {
    let reader = FakeReader::new(load(GOLDEN));
    let config = crate::config::Config::default();
    let tmp = TempDir::new().unwrap();
    let state_path = tmp.path().join("harvest-state.json");
    let since = Some("2026-07-23".to_string());

    run_with(
        &reader,
        &config,
        &state_path,
        RunArgs {
            since,
            dry_run: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    // First run: no cursor yet, falls back to harvest.initial-since.
    run_with(
        &reader,
        &config,
        &state_path,
        RunArgs {
            dry_run: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    // Steady state: resumes from the stored cursor.
    WatermarkState {
        cursor: Some(42),
        ..Default::default()
    }
    .save(&state_path)
    .unwrap();
    run_with(
        &reader,
        &config,
        &state_path,
        RunArgs {
            dry_run: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert_eq!(*reader.include_archived_calls.lock().unwrap(), [true, false, false]);
}

#[tokio::test]
async fn dry_run_surfaces_parse_rejections_but_writes_no_receipt() {
    // Dry-run persists nothing and advances no watermark, so a parse skip is
    // WARN-only there - the report still surfaces
    // it for the operator's soak review, but no receipt is forced.
    let reader = FakeReader::new(load(GOLDEN)).with_parse_rejections(vec![ParseRejection {
        session_id: Some("malformed-aaaa".to_string()),
        index: 3,
        reason: "malformed session record: invalid type".to_string(),
    }]);
    let mut config = crate::config::Config::default();
    config.harvest.min_msgs = 6;
    let tmp = TempDir::new().unwrap();
    let state_path = tmp.path().join("harvest-state.json");

    let report = run_with(
        &reader,
        &config,
        &state_path,
        RunArgs {
            dry_run: true,
            ..Default::default()
        },
    )
    .await
    .expect("dry-run");

    assert_eq!(report.parse_rejections.len(), 1, "parse skip surfaced in the report");
    assert_eq!(report.parse_rejections[0].session_id.as_deref(), Some("malformed-aaaa"));
    assert!(!state_path.exists(), "dry-run must not advance the watermark");
}

#[tokio::test]
async fn live_run_writes_parse_skip_receipt_before_cursor_advances() {
    // Success criterion: a LIVE-path parse skip lands a durable
    // `received->rejected` receipt keyed by `session_id`, written BEFORE the
    // watermark advances (harvest-completion, Resolved Decision
    // "Per-record parse skip must be DURABLE"). The export carries ZERO good
    // records and ONE parse rejection, so nothing publishable runs - the run
    // reduces to exactly the durable-skip + cursor-advance sequence under test.
    //
    // The ONE shared XDG lock (`crate::harvest::TEST_XDG_LOCK`) serializes this
    // against `harvest::publish::tests`, which redirects the same env var - a
    // per-file lock would let the two race the receipts DB.
    let _guard = crate::harvest::TEST_XDG_LOCK.lock().await;
    let data_home = TempDir::new().unwrap();
    let prior_xdg = std::env::var("XDG_DATA_HOME").ok();
    unsafe { std::env::set_var("XDG_DATA_HOME", data_home.path()) };
    let _xdg_sandbox = crate::receipts::sandbox::enter();

    let staging_dir = TempDir::new().unwrap();
    let mut config = crate::config::Config::default();
    config.staging.root = staging_dir.path().to_path_buf();

    let export = SessionExport {
        schema_version: 1,
        generated_at: None,
        host: None,
        cursor: 4242,
        sessions: Vec::new(),
    };
    let reader = FakeReader::new(export).with_parse_rejections(vec![ParseRejection {
        session_id: Some("malformed-11112222-3333-4444-5555-666677778888".to_string()),
        index: 0,
        reason: "malformed session record: invalid type: string, expected i64".to_string(),
    }]);

    let tmp = TempDir::new().unwrap();
    let state_path = tmp.path().join("harvest-state.json");
    assert!(!state_path.exists(), "no watermark yet");

    let report = run_with(&reader, &config, &state_path, RunArgs::default())
        .await
        .expect("live run");
    assert_eq!(report.parse_rejections.len(), 1);

    // The parse skip is a durable `received->rejected` receipt, keyed by the
    // recovered session_id (carried as `source: clyde://<id>`, matched by the
    // raw_input LIKE filter). It exists NOW - and the cursor advanced, so the
    // receipt was written before the advance (both are in the same live run;
    // the write precedes `state.save` in run_with).
    let conn = crate::receipts::open_default().unwrap();
    let rejected = crate::receipts::query(
        &conn,
        &crate::receipts::Filter {
            status: Some(vault::receipts::ReceiptStatus::Rejected),
            source_like: Some("clyde://malformed-11112222%".to_string()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        rejected.len(),
        1,
        "durable received->rejected receipt for the parse skip"
    );
    assert_eq!(rejected[0].kind, "session");
    assert!(
        rejected[0]
            .failure_reason
            .as_deref()
            .unwrap()
            .contains("malformed session record")
    );

    // The watermark DID advance (state file written with the export cursor) -
    // proving the receipt above was persisted first (ordering is structural in
    // run_with: write_rejections precedes state.save).
    let saved = watermark::WatermarkState::load(&state_path).unwrap();
    assert_eq!(
        saved.cursor,
        Some(4242),
        "cursor advanced after the durable receipt landed"
    );

    match prior_xdg {
        Some(v) => unsafe { std::env::set_var("XDG_DATA_HOME", v) },
        None => unsafe { std::env::remove_var("XDG_DATA_HOME") },
    }
}

// ---- `--force` without `--fork`: a replace.

const SINGLE_ID: &str = "2dda6936-3fb5-47bc-9c88-9306416bdb11";

/// Temp directories for live runs of [`SINGLE`] on the stub distiller.
struct LiveRun {
    vault: TempDir,
    staging: TempDir,
    state: TempDir,
    config: crate::config::Config,
}

impl LiveRun {
    fn new() -> Self {
        crate::pipeline::permits::GENERAL_PERMITS.init(4);
        crate::pipeline::permits::HEAVY_PERMITS.init(2);
        let (vault, staging, state) = (
            TempDir::new().unwrap(),
            TempDir::new().unwrap(),
            TempDir::new().unwrap(),
        );
        let mut config = crate::config::Config::default();
        config.harvest.min_msgs = 6;
        config.vault.root_path = Some(vault.path().to_string_lossy().to_string());
        config.staging.enabled = true;
        config.staging.root = staging.path().to_path_buf();
        config.fabric.binary = crate::stub_fabric::StubFabric::install(staging.path()).binary();
        // Absent on purpose: the loaded vocabulary is cached process-wide.
        config.tags.canonical_path = staging.path().join("no-such-canonical-tags.yml");
        config.tags.mapping_path = staging.path().join("no-such-tag-mapping.yml").display().to_string();
        Self {
            vault,
            staging,
            state,
            config,
        }
    }

    fn state_path(&self) -> std::path::PathBuf {
        self.state.path().join("harvest-state.json")
    }

    /// Harvest [`SINGLE`] with `n_msgs` messages, distilled under `slug`.
    async fn harvest(&self, slug: &str, n_msgs: i64, args: RunArgs) -> HarvestReport {
        self.stub().reply(slug, &format!("Summary of {slug}"));
        let report = self.harvest_as_stubbed(n_msgs, args).await;
        let result = &report.outcomes[0].result;
        assert!(
            matches!(result.status, crate::types::IngestStatus::Completed),
            "{result:?}"
        );
        report
    }

    /// Harvest [`SINGLE`] with whatever the stub returns.
    async fn harvest_as_stubbed(&self, n_msgs: i64, args: RunArgs) -> HarvestReport {
        let mut export = load(SINGLE);
        export.sessions[0].n_msgs = n_msgs;
        let reader = FakeReader::new(export).with_body(SINGLE_ID, msg(&format!("{n_msgs} messages")));
        let report = run_with(&reader, &self.config, &self.state_path(), args).await.unwrap();
        assert_eq!(report.outcomes.len(), 1);
        report
    }

    fn stub(&self) -> crate::stub_fabric::StubFabric {
        crate::stub_fabric::StubFabric::at(&self.config.fabric.binary)
    }

    fn note_of(report: &HarvestReport) -> std::path::PathBuf {
        report.outcomes[0].result.note_path.as_deref().unwrap().into()
    }

    fn notes_in_inbox(&self) -> usize {
        std::fs::read_dir(self.vault.path().join("inbox")).unwrap().count()
    }
}

fn forced() -> RunArgs {
    RunArgs {
        force: true,
        ..Default::default()
    }
}

/// The state file can be lost, or never have recorded the session, while its
/// note exists. The planner then calls the session new, and force still means
/// the note it has.
#[tokio::test]
async fn a_forced_session_missing_from_the_state_is_a_replace() {
    let data_home = TempDir::new().unwrap();
    with_xdg_data_home(data_home.path(), || async {
        let live = LiveRun::new();
        let first = live.harvest("first-slug", 70, RunArgs::default()).await;
        assert!(!first.plan.threads[0].replace, "a nightly harvest never replaces");
        std::fs::remove_file(live.state_path()).unwrap();

        let second = live.harvest("second-slug", 90, forced()).await;

        assert_eq!(second.plan.threads[0].decision, Reappearance::NewNote);
        assert!(second.plan.threads[0].replace);
        assert_eq!(LiveRun::note_of(&second), LiveRun::note_of(&first));
        assert_eq!(live.notes_in_inbox(), 1);
        let raw = std::fs::read_to_string(LiveRun::note_of(&second)).unwrap();
        assert!(raw.contains("Summary of second-slug"), "{raw}");
        // The copy went to the forced run's own trace.
        let staged = live
            .staging
            .path()
            .join(&second.outcomes[0].trace_id)
            .join("attachments");
        let copies = std::fs::read_dir(staged)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("replaced-"))
            .count();
        assert_eq!(copies, 1);
    })
    .await;
}

/// `--resume-from` takes force off a session the interrupted run finished. One
/// that has grown since is an ordinary follow-up: a second note, first one kept.
#[tokio::test]
async fn a_resumed_session_that_grew_is_a_follow_up_and_keeps_its_first_note() {
    let data_home = TempDir::new().unwrap();
    with_xdg_data_home(data_home.path(), || async {
        let live = LiveRun::new();
        let first = LiveRun::note_of(&live.harvest("first-slug", 70, RunArgs::default()).await);
        let before = std::fs::read(&first).unwrap();

        let resumed = RunArgs {
            resume_from: Some("1h".to_string()),
            ..forced()
        };
        let report = live.harvest("second-slug", 90, resumed).await;

        let thread = &report.plan.threads[0];
        assert!(matches!(thread.decision, Reappearance::FollowUp { .. }));
        assert!(
            !thread.replace,
            "force does not reach a session the run already finished"
        );
        assert_ne!(LiveRun::note_of(&report), first);
        assert_eq!(std::fs::read(&first).unwrap(), before, "the first note is untouched");
        assert_eq!(live.notes_in_inbox(), 2);
    })
    .await;
}

/// The refusal's stage reaches the receipt through the whole publish path, and
/// the state still describes the note the session has.
#[tokio::test]
async fn a_degraded_distill_never_overwrites_a_note_in_a_forced_harvest() {
    let data_home = TempDir::new().unwrap();
    with_xdg_data_home(data_home.path(), || async {
        let live = LiveRun::new();
        let first = live.harvest("first-slug", 70, RunArgs::default()).await;
        let note = LiveRun::note_of(&first);
        let entry = || {
            let state = WatermarkState::load(&live.state_path()).unwrap();
            state.published.get(SINGLE_ID).cloned().unwrap()
        };
        let before = (std::fs::read(&note).unwrap(), entry());

        live.stub().fail();
        let report = live.harvest_as_stubbed(90, forced()).await;

        assert!(report.plan.threads[0].replace);
        assert_eq!(publish::count_failed(&report.outcomes), 1);
        let conn = receipts::open_default().unwrap();
        let row = receipts::get(&conn, &report.outcomes[0].trace_id).unwrap().unwrap();
        assert_eq!(row.status, "failed");
        assert_eq!(row.failure_stage.as_deref(), Some("quality-blocked"));
        assert!(row.failure_reason.unwrap().contains("degraded"));
        assert_eq!(std::fs::read(&note).unwrap(), before.0);
        assert_eq!(entry(), before.1);
        assert_eq!(live.notes_in_inbox(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_forced_replace_requires_staging() {
    let reader = FakeReader::new(load(SINGLE));
    let mut config = crate::config::Config::default();
    config.staging.enabled = false;
    let tmp = TempDir::new().unwrap();
    let state_path = tmp.path().join("harvest-state.json");
    for (fork, dry_run) in [(false, false), (false, true), (true, true)] {
        let args = RunArgs {
            fork,
            dry_run,
            ..forced()
        };
        let result = run_with(&reader, &config, &state_path, args).await;
        if fork {
            result.expect("--fork overwrites nothing");
            assert_eq!(reader.include_archived_calls.lock().unwrap().len(), 1);
        } else {
            let err = result.expect_err("no staging, no copy of the note");
            assert!(format!("{err:#}").contains("staging.enabled"), "{err:#}");
            assert!(
                reader.include_archived_calls.lock().unwrap().is_empty(),
                "it must fail before clyde is asked for anything"
            );
        }
    }
}
