use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};

fn jt(title: &str) -> JudgeText {
    JudgeText {
        title: title.to_string(),
        note_type: "article".to_string(),
        text: format!("body of {title}"),
        content_hash: format!("h-{title}"),
        truncated: false,
    }
}

fn ranked(pairs: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
    pairs
        .iter()
        .map(|(label, list)| (label.to_string(), list.iter().map(|s| s.to_string()).collect()))
        .collect()
}

fn texts(pairs: &[(&str, &str)]) -> BTreeMap<String, JudgeText> {
    pairs
        .iter()
        .map(|(path, title)| (path.to_string(), jt(title)))
        .collect()
}

/// Two-query fixture: q1's graph-hybrid surfaces a relevant note (`d`) that
/// hybrid and the ablation miss (so graph-hybrid lifts and the fact layer is
/// "touched"); q2 is identical across modes (no lift, no fact touch) and carries
/// a calibration label the judge agrees with.
fn fixture() -> (Queries, Vec<QueryRun>) {
    let queries = Queries {
        queries: vec![
            EvalQuery {
                id: "q1".into(),
                query: "alpha".into(),
                tags: None,
                strata: BTreeSet::new(),
                calibration: None,
                ..EvalQuery::default()
            },
            EvalQuery {
                id: "q2".into(),
                query: "beta".into(),
                tags: None,
                strata: BTreeSet::new(),
                calibration: Some(BTreeMap::from([("notes/a.md".to_string(), 3u8)])),
                ..EvalQuery::default()
            },
        ],
    };
    let runs = vec![
        QueryRun {
            ranked: ranked(&[
                ("bm25", &["notes/a.md", "notes/b.md"]),
                ("vector", &["notes/a.md", "notes/c.md"]),
                ("hybrid", &["notes/a.md", "notes/b.md"]),
                ("graph", &["notes/a.md", "notes/d.md"]),
                ("graph-hybrid", &["notes/a.md", "notes/d.md"]),
                (ABLATION_LABEL, &["notes/a.md", "notes/b.md"]),
            ]),
            texts: texts(&[
                ("notes/a.md", "A"),
                ("notes/b.md", "B"),
                ("notes/c.md", "C"),
                ("notes/d.md", "D"),
            ]),
            latency_ms: BTreeMap::from([("vector".to_string(), 30.0), (CONFIGURED_LABEL.to_string(), 120.0)]),
            rerank: Some(RerankRun::Ran),
            ..QueryRun::default()
        },
        QueryRun {
            ranked: ranked(&[
                ("bm25", &["notes/a.md", "notes/e.md"]),
                ("vector", &["notes/a.md", "notes/e.md"]),
                ("hybrid", &["notes/a.md", "notes/e.md"]),
                ("graph", &["notes/a.md", "notes/e.md"]),
                ("graph-hybrid", &["notes/a.md", "notes/e.md"]),
                (ABLATION_LABEL, &["notes/a.md", "notes/e.md"]),
            ]),
            texts: texts(&[("notes/a.md", "A"), ("notes/e.md", "E")]),
            latency_ms: BTreeMap::from([("vector".to_string(), 10.0), (CONFIGURED_LABEL.to_string(), 80.0)]),
            rerank: Some(RerankRun::Ran),
            ..QueryRun::default()
        },
    ];
    (queries, runs)
}

fn judge() -> MockJudge {
    MockJudge::new(0)
        .with("alpha", "A", 3)
        .with("alpha", "B", 0)
        .with("alpha", "C", 2)
        .with("alpha", "D", 2)
        .with("beta", "A", 3)
        .with("beta", "E", 2)
}

fn unwrap_report(outcome: EvalOutcome) -> EvalReport {
    match outcome {
        EvalOutcome::Report(r) => *r,
        EvalOutcome::CalibrationSheet(_) => panic!("expected a report, got a calibration sheet"),
    }
}

#[test]
fn evaluate_produces_all_mode_rows_and_graph_lift() {
    let (queries, runs) = fixture();
    let cache = cache::JudgmentCache::open_memory().expect("cache");
    let opts = EvalOpts::default();
    let report = unwrap_report(evaluate(&queries, &runs, None, &cache, &judge(), &opts).expect("evaluate"));

    assert_eq!(report.total_queries, 2);
    // five standard modes + ablation + the live configured pipeline
    assert_eq!(report.modes.len(), 7);
    let labels: Vec<&str> = report.modes.iter().map(|m| m.mode.as_str()).collect();
    assert_eq!(
        labels,
        vec![
            "bm25",
            "vector",
            "hybrid",
            "graph",
            "graph-hybrid",
            ABLATION_LABEL,
            CONFIGURED_LABEL
        ]
    );

    // q1: graph-hybrid surfaces the relevant `d` that hybrid misses -> positive lift.
    assert!(
        report.lift_ndcg > 0.0,
        "expected graph-hybrid nDCG lift, got {}",
        report.lift_ndcg
    );
    // every pooled note judged: q1 {a,b,c,d}=4 + q2 {a,e}=2
    assert_eq!(report.total_judgments, 6);
}

#[test]
fn evaluate_reports_fact_ablation_coverage() {
    let (queries, runs) = fixture();
    let cache = cache::JudgmentCache::open_memory().expect("cache");
    let report =
        unwrap_report(evaluate(&queries, &runs, None, &cache, &judge(), &EvalOpts::default()).expect("evaluate"));
    // only q1's graph-hybrid differs from its ablation -> 1 of 2 queries touched.
    assert_eq!(report.ablation.queries_touching_fact, 1);
    assert_eq!(report.ablation.total_queries, 2);
    assert!(!report.ablation.inconclusive);
    // fact edge brought in relevant `d` -> graph-hybrid beats the no-fact ablation.
    assert!(report.ablation.ndcg_lift_vs_ablation > 0.0);
}

#[test]
fn evaluate_computes_calibration_panel() {
    let (queries, runs) = fixture();
    let cache = cache::JudgmentCache::open_memory().expect("cache");
    let report =
        unwrap_report(evaluate(&queries, &runs, None, &cache, &judge(), &EvalOpts::default()).expect("evaluate"));
    let c = report.calibration.expect("calibration present (q2 has a label)");
    assert_eq!(c.pairs, 1); // one labeled pair: human 3 vs judge 3
    assert!((c.exact_pct - 1.0).abs() < 1e-9);
    assert!(c.trustworthy);
}

#[test]
fn evaluate_caches_judgments_across_runs() {
    let (queries, runs) = fixture();
    let cache = cache::JudgmentCache::open_memory().expect("cache");
    let opts = EvalOpts::default();
    // First run populates the cache.
    let _ = evaluate(&queries, &runs, None, &cache, &judge(), &opts).expect("run1");
    // Second run with a judge that would return different scores; cache should win
    // (so the report matches the first run's judgments, not the new judge).
    let other = MockJudge::new(0); // everything irrelevant if consulted
    let report = unwrap_report(evaluate(&queries, &runs, None, &cache, &other, &opts).expect("run2"));
    // graph lift still present because cached judgments (D=2 etc.) were reused.
    assert!(report.lift_ndcg > 0.0, "cache should preserve first-run judgments");
}

#[test]
fn emit_calibration_writes_sheet_and_short_circuits() {
    let (queries, runs) = fixture();
    let cache = cache::JudgmentCache::open_memory().expect("cache");
    let tmp = tempfile::NamedTempFile::new().expect("tmp");
    let opts = EvalOpts {
        emit_calibration: Some(tmp.path().to_path_buf()),
        ..EvalOpts::default()
    };
    match evaluate(&queries, &runs, None, &cache, &judge(), &opts).expect("evaluate") {
        EvalOutcome::CalibrationSheet(p) => assert_eq!(p, tmp.path()),
        EvalOutcome::Report(_) => panic!("expected a calibration sheet"),
    }
    let written = std::fs::read_to_string(tmp.path()).expect("read sheet");
    // q2 is the calibration query; its pool {a,e} -> 2 rows with a `human` field.
    assert!(written.contains("query_id: q2"));
    assert!(written.contains("human:"));
}

/// The production relevance judge carries
/// `oracle.yml`'s `llm.api-keys` into the fabric child it runs.
#[test]
fn fabric_judge_exports_the_configured_key_map_on_its_fabric_child() {
    let dir = tempfile::tempdir().expect("tempdir");
    let anthropic = dir.path().join("anthropic");
    let gemini = dir.path().join("gemini");
    std::fs::write(&anthropic, "anthropic-from-config").expect("write");
    std::fs::write(&gemini, "gemini-from-config").expect("write");
    let yaml = format!(
        "llm:\n  api-keys:\n    anthropic: {}\n    gemini: {}\n",
        anthropic.display(),
        gemini.display()
    );
    let config: Config = serde_yaml::from_str(&yaml).expect("parse oracle.yml");
    let judge = fabric_judge(&config, &EvalOpts::default());
    assert_eq!(judge.api_keys, config.llm.api_keys);
    let cmd = judge.command();
    let env = |name: &str| {
        cmd.get_envs()
            .find(|(k, _)| *k == std::ffi::OsStr::new(name))
            .and_then(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()))
    };
    assert_eq!(env("ANTHROPIC_API_KEY").as_deref(), Some("anthropic-from-config"));
    assert_eq!(env("GEMINI_API_KEY").as_deref(), Some("gemini-from-config"));
}

/// A relevance judge that fails every call.
struct BrokenJudge;

impl RelevanceJudge for BrokenJudge {
    fn judge(&self, _query: &str, _title: &str, _text: &str) -> Result<u8> {
        eyre::bail!("fabric -p judge-relevance failed: no key")
    }
}

/// A judge failure fails the run instead of being skipped (which scored the
/// note 0 on every list that held it). Inverts the old
/// `judge_errors_are_counted_and_reported`.
#[test]
fn judge_errors_fail_the_run() {
    let (queries, runs) = fixture();
    let cache = cache::JudgmentCache::open_memory().expect("cache");
    let err = match evaluate(&queries, &runs, None, &cache, &BrokenJudge, &EvalOpts::default()) {
        Ok(_) => panic!("a judge failure must fail the run"),
        Err(e) => format!("{e:#}"),
    };
    assert!(err.contains("6 pooled note(s) have no judgment"), "{err}");
    assert!(err.contains("no key"), "the judge's error is named: {err}");
}

/// A pooled note with no judge text (in neither arm's index) is a missing
/// judgment too.
#[test]
fn pooled_note_without_judge_text_fails_the_run() {
    let (queries, mut runs) = fixture();
    runs[0].texts.remove("notes/d.md");
    let cache = cache::JudgmentCache::open_memory().expect("cache");
    let err = match evaluate(&queries, &runs, None, &cache, &judge(), &EvalOpts::default()) {
        Ok(_) => panic!("an unjudgeable pooled note must fail the run"),
        Err(e) => format!("{e:#}"),
    };
    assert!(err.contains("q1 / notes/d.md: no judge text"), "{err}");
}

/// Each target's latency comes from that target's own samples, and only the
/// configured target carries a rerank tally.
#[test]
fn evaluate_reports_latency_and_rerank_per_target() {
    let (queries, runs) = fixture();
    let cache = cache::JudgmentCache::open_memory().expect("cache");
    let report =
        unwrap_report(evaluate(&queries, &runs, None, &cache, &judge(), &EvalOpts::default()).expect("evaluate"));
    let row = |label: &str| report.modes.iter().find(|m| m.mode == label).expect(label);

    let vector = row("vector");
    assert_eq!(
        (vector.latency.p50_ms, vector.latency.p95_ms, vector.latency.n),
        (10.0, 30.0, 2)
    );
    assert_eq!(vector.rerank, None);
    // bm25 has no samples in the fixture.
    assert_eq!(row("bm25").latency.n, 0);

    let configured = row(CONFIGURED_LABEL);
    assert_eq!((configured.latency.p50_ms, configured.latency.p95_ms), (80.0, 120.0));
    assert_eq!(
        configured.rerank,
        Some(RerankTally {
            ran: 2,
            ..RerankTally::default()
        })
    );
    assert!(report.render().contains("ran 2/2"));
}

/// A rerank-on run whose stage was latched off is reported as not run, never
/// as rerank on.
#[test]
fn evaluate_flags_a_latched_off_rerank() {
    let (queries, mut runs) = fixture();
    for run in &mut runs {
        run.rerank = Some(RerankRun::Disabled);
    }
    let cache = cache::JudgmentCache::open_memory().expect("cache");
    let out = unwrap_report(evaluate(&queries, &runs, None, &cache, &judge(), &EvalOpts::default()).expect("evaluate"))
        .render();
    assert!(out.contains("NOT RUN 2/2"), "{out}");
    assert!(out.contains("NOT a rerank-on result"), "{out}");
    assert!(!out.contains("ran 2/2"), "{out}");
}

/// [`MockJudge`] that counts its calls.
struct CountingJudge {
    inner: MockJudge,
    calls: AtomicUsize,
}

impl RelevanceJudge for CountingJudge {
    fn judge(&self, query: &str, title: &str, text: &str) -> Result<u8> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.inner.judge(query, title, text)
    }
}

/// The read-after line is built from grades the run already has: it adds no
/// judge call and moves no other line.
#[test]
fn read_after_counts_pooled_reads_without_judging_or_moving_a_row() {
    let run = |queries: &Queries, runs: &[QueryRun]| {
        let cache = cache::JudgmentCache::open_memory().expect("cache");
        let judge = CountingJudge {
            inner: judge(),
            calls: AtomicUsize::new(0),
        };
        let report =
            unwrap_report(evaluate(queries, runs, None, &cache, &judge, &EvalOpts::default()).expect("evaluate"));
        (report, judge.calls.load(Ordering::Relaxed))
    };
    let (mut queries, runs) = fixture();
    let (plain, plain_calls) = run(&queries, &runs);
    // `a` grades 3, `b` grades 0, `c` grades 2; no target pooled the last.
    queries.queries[0].reads = ["notes/a.md", "notes/b.md", "notes/c.md", "notes/unpooled.md"]
        .map(String::from)
        .into();
    queries.queries[1].zero_hit = true;
    let (labelled, calls) = run(&queries, &runs);

    assert_eq!(calls, plain_calls);
    assert_eq!(
        labelled.read_after,
        ReadAfter {
            pairs: 4,
            graded: 3,
            relevant: 2
        }
    );
    let others = |r: &EvalReport| -> Vec<String> {
        r.render()
            .lines()
            .filter(|l| !l.starts_with("read-after"))
            .map(str::to_string)
            .collect()
    };
    assert_eq!(others(&labelled), others(&plain));
}

// ---- paired A/B ----------------------------------------------------------

fn paired_opts() -> EvalOpts {
    EvalOpts {
        compare_config: Some(PathBuf::from("/arm/b.yml")),
        ..EvalOpts::default()
    }
}

fn unwrap_paired(outcome: EvalOutcome) -> (EvalReport, PairedReport) {
    let report = unwrap_report(outcome);
    let paired = report.paired.clone().expect("a paired run carries the paired table");
    (report, paired)
}

/// Six queries so both splits hold several; each runs `vector` and `configured`.
/// Arm A puts the relevant note `r` second; `b_first` decides, per query,
/// whether arm B lifts it to first.
fn paired_fixture(b_first: &[bool]) -> (Queries, Vec<QueryRun>, Vec<QueryRun>) {
    let n = b_first.len();
    let queries = Queries {
        queries: (0..n)
            .map(|i| EvalQuery {
                id: format!("p{i}"),
                query: format!("query {i}"),
                tags: None,
                strata: BTreeSet::new(),
                calibration: None,
                ..EvalQuery::default()
            })
            .collect(),
    };
    let arm = |lift: &dyn Fn(usize) -> bool| -> Vec<QueryRun> {
        (0..n)
            .map(|i| {
                let configured: &[&str] = if lift(i) {
                    &["notes/r.md", "notes/x.md"]
                } else {
                    &["notes/x.md", "notes/r.md"]
                };
                QueryRun {
                    ranked: ranked(&[
                        ("vector", &["notes/x.md", "notes/r.md"]),
                        (CONFIGURED_LABEL, configured),
                    ]),
                    texts: BTreeMap::new(),
                    latency_ms: BTreeMap::from([("vector".to_string(), 10.0), (CONFIGURED_LABEL.to_string(), 50.0)]),
                    rerank: Some(RerankRun::Off),
                    ..QueryRun::default()
                }
            })
            .collect()
    };
    let mut a = arm(&|_| false);
    let b = arm(&|i| b_first[i]);
    for run in &mut a {
        run.texts = texts(&[("notes/r.md", "R"), ("notes/x.md", "X"), ("notes/z.md", "Z")]);
    }
    (queries, a, b)
}

/// Relevant `r` (3), irrelevant `x`, and `z`, which only an added target
/// surfaces, also relevant.
fn paired_judge(n: usize) -> MockJudge {
    (0..n).fold(MockJudge::new(0), |j, i| {
        let q = format!("query {i}");
        j.with(&q, "R", 3).with(&q, "X", 0).with(&q, "Z", 3)
    })
}

fn row<'a>(p: &'a PairedReport, target: &str, split: Split) -> &'a PairedRow {
    p.rows
        .iter()
        .find(|r| r.target == target && r.split == split)
        .unwrap_or_else(|| panic!("no {target}/{} row", split.label()))
}

#[test]
fn compare_same_arm_zero_delta() {
    let lifts = [true, false, true, true, false, true];
    let (queries, a, _) = paired_fixture(&lifts);
    let b = a.clone();
    let cache = cache::JudgmentCache::open_memory().expect("cache");
    let outcome = evaluate(
        &queries,
        &a,
        Some(&b),
        &cache,
        &paired_judge(lifts.len()),
        &paired_opts(),
    )
    .expect("evaluate");
    let (_, paired) = unwrap_paired(outcome);
    assert_eq!(paired.rows.len(), mode_labels().len() * 2, "every target, both splits");
    for r in &paired.rows {
        assert_eq!(r.delta, 0.0, "{} {}", r.target, r.split.label());
        assert_eq!(r.ci, (0.0, 0.0), "{} {}", r.target, r.split.label());
        assert_eq!(r.verdict, Verdict::Insufficient, "zero variance never ships");
    }
    let rendered = paired.render();
    assert!(rendered.contains("+0.0000"), "{rendered}");
}

#[test]
fn compare_target_set_does_not_rebase() {
    let lifts = [true, false, true, true, false, true, true, false];
    let n = lifts.len();
    let (queries, a, b) = paired_fixture(&lifts);
    let cache = cache::JudgmentCache::open_memory().expect("cache");
    let base = evaluate(&queries, &a, Some(&b), &cache, &paired_judge(n), &paired_opts()).expect("base");
    let (base_report, base_paired) = unwrap_paired(base);

    // Add a target (`graph`) on both arms that surfaces a relevant note no
    // other target holds.
    let add = |runs: &[QueryRun]| -> Vec<QueryRun> {
        runs.iter()
            .cloned()
            .map(|mut r| {
                r.ranked.insert("graph".into(), vec!["notes/z.md".into()]);
                r
            })
            .collect()
    };
    let (a2, b2) = (add(&a), add(&b));
    let grown = evaluate(&queries, &a2, Some(&b2), &cache, &paired_judge(n), &paired_opts()).expect("grown");
    let (grown_report, grown_paired) = unwrap_paired(grown);

    for split in Split::ALL {
        for target in ["vector", CONFIGURED_LABEL] {
            let (before, after) = (row(&base_paired, target, split), row(&grown_paired, target, split));
            assert_eq!(
                (before.ndcg_a, before.ndcg_b, before.delta, before.ci, before.n),
                (after.ndcg_a, after.ndcg_b, after.delta, after.ci, after.n),
                "{target}/{} paired numbers moved when a target was added",
                split.label()
            );
        }
    }
    assert!(
        row(&base_paired, CONFIGURED_LABEL, Split::of("p0")).delta > 0.0,
        "the fixture's configured target has a real delta to protect"
    );

    // The legacy single-arm report shares one pool across targets, so the
    // added target's relevant note re-bases every other target.
    let legacy = |r: &EvalReport, label: &str| r.modes.iter().find(|m| m.mode == label).expect(label).means.ndcg;
    for target in ["vector", CONFIGURED_LABEL] {
        assert!(
            legacy(&grown_report, target) < legacy(&base_report, target),
            "legacy {target} should re-base: {} -> {}",
            legacy(&base_report, target),
            legacy(&grown_report, target)
        );
    }
}

#[test]
fn compare_missing_judgment_fails() {
    let lifts = [true, false, true, true];
    let (queries, a, mut b) = paired_fixture(&lifts);
    // A note only arm B surfaces, so only the paired pool holds it.
    b[1].ranked.insert("vector".into(), vec!["notes/z.md".into()]);
    let cache = cache::JudgmentCache::open_memory().expect("cache");
    let judge = paired_judge(lifts.len()).failing("query 1", "Z");
    let err = match evaluate(&queries, &a, Some(&b), &cache, &judge, &paired_opts()) {
        Ok(_) => panic!("a dropped judgment must fail the paired run"),
        Err(e) => format!("{e:#}"),
    };
    assert!(err.contains("1 pooled note(s) have no judgment"), "{err}");
    assert!(err.contains("p1 / notes/z.md"), "{err}");
}

#[test]
fn compare_target_on_one_arm_only_fails() {
    let (queries, a, mut b) = paired_fixture(&[true, false]);
    b[0].ranked.remove("vector");
    let cache = cache::JudgmentCache::open_memory().expect("cache");
    assert!(evaluate(&queries, &a, Some(&b), &cache, &paired_judge(2), &paired_opts()).is_err());
}

#[test]
fn single_arm_run_has_no_paired_table() {
    let (queries, runs) = fixture();
    let cache = cache::JudgmentCache::open_memory().expect("cache");
    let report =
        unwrap_report(evaluate(&queries, &runs, None, &cache, &judge(), &EvalOpts::default()).expect("evaluate"));
    assert!(report.paired.is_none());
    assert!(!report.render().contains("paired A/B"));
}

/// `n` queries whose relevant note `r` sits at a rank that varies by query, so
/// deltas vary. `configured`: arm B always lifts `r` to first. `vector`: arm B
/// sinks it on every fourth query and lifts it on the rest.
fn varied_fixture(n: usize) -> (Queries, Vec<QueryRun>, Vec<QueryRun>) {
    let (queries, mut a, mut b) = paired_fixture(&vec![true; n]);
    for (i, (ra, rb)) in a.iter_mut().zip(b.iter_mut()).enumerate() {
        let second = ["notes/x.md", "notes/r.md"].map(String::from).to_vec();
        let third = ["notes/x.md", "notes/y.md", "notes/r.md"].map(String::from).to_vec();
        ra.texts.insert("notes/y.md".into(), jt("Y"));
        let configured = if i % 2 == 0 { &second } else { &third };
        ra.ranked.insert(CONFIGURED_LABEL.into(), configured.clone());
        let vector = if i % 4 == 0 { third } else { vec!["notes/r.md".to_string()] };
        rb.ranked.insert("vector".into(), vector);
    }
    (queries, a, b)
}

/// Tag the queries `member` picks with the session stratum.
fn tag_session(queries: &mut Queries, member: impl Fn(usize) -> bool) {
    for (i, q) in queries.queries.iter_mut().enumerate() {
        if member(i) {
            q.strata.insert("session".to_string());
        }
    }
}

/// Everything a paired row states, floats as bits.
type RowBits = (String, Split, [u64; 6], usize, Verdict);

fn row_bits(r: &PairedRow) -> RowBits {
    let floats = [r.ndcg_a, r.ndcg_b, r.delta, r.ci.0, r.ci.1, r.mdd.unwrap_or(0.0)];
    (r.target.clone(), r.split, floats.map(f64::to_bits), r.n, r.verdict)
}

/// The expected bits were printed by the code before the per-type rows existed
/// (commit d0866be), over this same fixture.
#[test]
fn per_type_rows_leave_every_paired_row_bit_identical() {
    let golden: [(&str, Split, [u64; 6]); 4] = [
        (
            "vector",
            Split::Tune,
            [
                0x3fe430939835353f,
                0x3fed555555555555,
                0x3fd249837a40402d,
                0x3fc49306f480805d,
                0x3fd79ed8cf959583,
                0x3fc422d79e0762ff,
            ],
        ),
        (
            "vector",
            Split::Confirm,
            [
                0x3fe430939835353f,
                0x3feaaaaaaaaaaaab,
                0x3fc9e85c49d5d5b3,
                0x3fb3d0b893abab65,
                0x3fd4f42e24eaead8,
                0x3fc9786ac0a424f6,
            ],
        ),
        (
            CONFIGURED_LABEL,
            Split::Tune,
            [
                0x3fe1bee82a162b85,
                0x3ff0000000000000,
                0x3fdc822fabd3a8f5,
                0x3fda69e5dfb90e57,
                0x3fde9a7977ee4395,
                0x3fabe6b498f42678,
            ],
        ),
        (
            CONFIGURED_LABEL,
            Split::Confirm,
            [
                0x3fe271ab6e1f09ba,
                0x3ff0000000000000,
                0x3fdb1ca923c1ec8c,
                0x3fd9045f57a751ec,
                0x3fdd34f2efdc872c,
                0x3fabe6b498f42678,
            ],
        ),
    ];
    let (mut queries, a, b) = varied_fixture(24);
    tag_session(&mut queries, |i| i % 3 == 0);
    let cache = cache::JudgmentCache::open_memory().expect("cache");
    let outcome = evaluate(&queries, &a, Some(&b), &cache, &paired_judge(24), &paired_opts()).expect("evaluate");
    let (_, paired) = unwrap_paired(outcome);

    assert_eq!(
        paired.rows.len(),
        mode_labels().len() * 2,
        "stratum rows live in their own list"
    );
    assert!(!paired.strata.is_empty(), "the per-type rows are present");
    let scored: Vec<RowBits> = paired.rows.iter().filter(|r| r.n > 0).map(row_bits).collect();
    let want: Vec<RowBits> = golden
        .into_iter()
        .map(|(target, split, bits)| (target.to_string(), split, bits, 12, Verdict::Ship))
        .collect();
    assert_eq!(scored, want);
}

/// Every delta is positive at both sizes; only the paired n differs. The
/// all-query row keeps today's rule and ships at 29.
#[test]
fn stratum_of_29_is_insufficient_and_30_ships() {
    for (members, want) in [(29, Verdict::Insufficient), (30, Verdict::Ship)] {
        let (mut queries, a, b) = varied_fixture(100);
        let confirm: Vec<usize> = (0..100)
            .filter(|i| Split::of(&format!("p{i}")) == Split::Confirm)
            .take(members)
            .collect();
        assert_eq!(confirm.len(), members, "the fixture holds enough confirm queries");
        tag_session(&mut queries, |i| confirm.contains(&i));
        let cache = cache::JudgmentCache::open_memory().expect("cache");
        let outcome = evaluate(&queries, &a, Some(&b), &cache, &paired_judge(100), &paired_opts()).expect("evaluate");
        let (_, paired) = unwrap_paired(outcome);
        let stratum = paired
            .strata
            .iter()
            .find(|s| s.stratum == "session" && s.row.target == CONFIGURED_LABEL && s.row.split == Split::Confirm)
            .expect("session stratum row");
        assert_eq!(stratum.row.n, members);
        assert!(stratum.row.ci.0 > 0.0, "every delta is positive");
        assert_eq!(stratum.row.verdict, want, "{members} members");
        assert_eq!(
            row(&paired, CONFIGURED_LABEL, Split::Confirm).verdict,
            Verdict::Ship,
            "the all-query row has no floor"
        );
    }
}

/// Membership is the query's tag: a query whose pool is full of session notes
/// is not in the stratum without it, and a tagged query is in it even when no
/// arm surfaces a session note.
#[test]
fn stratum_membership_is_the_tag_never_the_pool() {
    let (mut queries, mut a, b) = varied_fixture(8);
    for (i, run) in a.iter_mut().enumerate() {
        let ty = if i < 4 { "session" } else { "article" };
        for text in run.texts.values_mut() {
            text.note_type = ty.to_string();
        }
    }
    tag_session(&mut queries, |i| i >= 5);
    let cache = cache::JudgmentCache::open_memory().expect("cache");
    let outcome = evaluate(&queries, &a, Some(&b), &cache, &paired_judge(8), &paired_opts()).expect("evaluate");
    let (report, paired) = unwrap_paired(outcome);

    let modes = &report.strata[0];
    assert_eq!((modes.stratum.as_str(), modes.queries), ("session", 3));
    let configured = modes.modes.iter().find(|m| m.mode == CONFIGURED_LABEL).expect("row");
    assert_eq!((configured.means.n_ndcg, configured.latency.n), (3, 3));
    let n: usize = paired
        .strata
        .iter()
        .filter(|s| s.row.target == CONFIGURED_LABEL)
        .map(|s| s.row.n)
        .sum();
    assert_eq!(n, 3, "tune and confirm together hold the tagged queries only");
}

/// Shares per type sum to the row's nDCG on both reports, with several types
/// earning gain and one note untyped.
#[test]
fn per_type_gain_shares_sum_to_the_ndcg() {
    let n = 24;
    let (queries, mut a, b) = varied_fixture(n);
    for run in &mut a {
        run.texts.get_mut("notes/r.md").expect("r").note_type = "session".to_string();
        run.texts.get_mut("notes/y.md").expect("y").note_type = String::new();
    }
    let judge = (0..n).fold(MockJudge::new(0), |j, i| {
        let q = format!("query {i}");
        j.with(&q, "R", 3).with(&q, "X", 1).with(&q, "Y", 2)
    });
    let cache = cache::JudgmentCache::open_memory().expect("cache");
    let outcome = evaluate(&queries, &a, Some(&b), &cache, &judge, &paired_opts()).expect("evaluate");
    let (report, paired) = unwrap_paired(outcome);

    let configured = report
        .gain_shares
        .iter()
        .find(|s| s.mode == CONFIGURED_LABEL)
        .expect("configured shares");
    let types: Vec<&str> = configured.shares.keys().map(String::as_str).collect();
    assert_eq!(types, ["article", "session", stratum::UNTYPED]);
    assert!(configured.shares.values().all(|s| *s > 0.0), "{configured:?}");
    for s in &report.gain_shares {
        let mode = report.modes.iter().find(|m| m.mode == s.mode).expect("mode row");
        let sum: f64 = s.shares.values().sum();
        assert!((sum - mode.means.ndcg).abs() < 1e-9, "{}: {sum}", s.mode);
    }
    assert_eq!(paired.gain_shares.len(), 4, "two targets ran, each on tune and confirm");
    for s in &paired.gain_shares {
        let r = row(&paired, &s.target, s.split);
        let (sum_a, sum_b): (f64, f64) = (s.shares_a.values().sum(), s.shares_b.values().sum());
        assert!((sum_a - r.ndcg_a).abs() < 1e-9, "{} A: {sum_a}", s.target);
        assert!((sum_b - r.ndcg_b).abs() < 1e-9, "{} B: {sum_b}", s.target);
    }
}

#[test]
fn a_pooled_path_out_of_the_index_has_its_own_bucket() {
    let mut run = QueryRun {
        texts: texts(&[("notes/a.md", "A"), ("notes/b.md", "B")]),
        ..QueryRun::default()
    };
    run.texts.get_mut("notes/b.md").expect("b").note_type = String::new();
    assert_eq!(run.bucket("notes/a.md"), "article");
    assert_eq!(run.bucket("notes/b.md"), stratum::UNTYPED);
    assert_eq!(run.bucket("notes/gone.md"), stratum::NOT_IN_INDEX);
}

/// The live path fills the type from the index, and the type stays out of the
/// content hash, so judgments cached before it existed still hit.
#[test]
fn attach_texts_carries_the_type_outside_the_content_hash() {
    let db = SearchIndex::open_memory().expect("db");
    let note = vault::note::Note {
        path: PathBuf::from("notes/s.md"),
        frontmatter: vault::frontmatter::Frontmatter {
            title: Some("S".to_string()),
            note_type: Some("session".to_string()),
            ..Default::default()
        },
        body: "session body".to_string(),
        raw: "---\n---\nsession body".to_string(),
    };
    db.index_one(&note, 100).expect("seed note");
    let server = OracleMcpServer::new(Config::default(), db);
    let mut runs = vec![QueryRun {
        ranked: ranked(&[("vector", &["notes/s.md"])]),
        ..QueryRun::default()
    }];
    attach_texts(&[&server], &mut runs, None).expect("attach");
    let text = &runs[0].texts["notes/s.md"];
    assert_eq!(text.note_type, "session");
    assert_eq!(
        text.content_hash,
        cache::stable_hash(&format!("{}\n{}", text.title, text.text))
    );
}
