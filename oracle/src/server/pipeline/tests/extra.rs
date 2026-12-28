//! Extra rerank candidates: how they enter the rerank input, what each source
//! proposes, and that an off source changes nothing.

use super::*;
use crate::config::{Bm25Extra, ExtraMode, GraphExtra};
use std::sync::Mutex;
use vault::schema::NoteType;

/// Not embedded and not enabled in bm25, so only an edge reaches it.
const ANSWER: &str = "notes/answer.md";
const ANSWER_QUERY: &str = "zebra answer";

/// `MockReranker` that records the pair count of every call: the one-pair
/// probe, then the batch.
#[derive(Default)]
struct CountingReranker {
    batches: Mutex<Vec<usize>>,
}

impl CountingReranker {
    fn batches(&self) -> Vec<usize> {
        self.batches.lock().expect("lock").clone()
    }
}

impl vault::search::Reranker for CountingReranker {
    fn model_id(&self) -> &str {
        "counting-mock"
    }
    fn score(&self, query: &str, docs: &[&str]) -> eyre::Result<Vec<f32>> {
        self.batches.lock().expect("lock").push(docs.len());
        MockReranker::new().score(query, docs)
    }
}

fn paths(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| n.to_string()).collect()
}

fn proposal(mode: ExtraMode, names: &[&str]) -> ExtraCandidates {
    ExtraCandidates {
        paths: paths(names),
        mode,
    }
}

/// Vector-only retrieval, reranked within any budget, with the graph source set.
fn retrieval_with_extra(graph: GraphExtra) -> RetrievalConfig {
    let mut retrieval = retrieval_with(true, false, false);
    retrieval.rerank = rerank_cfg(50, u64::MAX);
    retrieval.rerank.extra.graph = graph;
    retrieval
}

fn graph_extra(n: u32, mode: ExtraMode) -> GraphExtra {
    GraphExtra {
        enabled: true,
        n,
        mode,
        ..Default::default()
    }
}

/// Vector-only retrieval, reranked within any budget, with the bm25 source set.
fn retrieval_with_bm25(bm25: Bm25Extra) -> RetrievalConfig {
    let mut retrieval = retrieval_with_extra(GraphExtra::default());
    retrieval.rerank.extra.bm25 = bm25;
    retrieval
}

fn bm25_extra(n: u32, mode: ExtraMode, note_types: &[NoteType]) -> Bm25Extra {
    Bm25Extra {
        enabled: true,
        n,
        mode,
        note_types: note_types.to_vec(),
    }
}

/// The sixty-match fixture plus [`ANSWER`], linked from every match.
fn answer_index() -> SearchIndex {
    let mut db = limit_index(true);
    db.insert_test_note_full(ANSWER, "article", ANSWER_QUERY, ANSWER_QUERY, 100)
        .expect("answer");
    let edges: Vec<Edge> = (0..MATCHING_NOTES)
        .map(|i| Edge::deterministic(matching_path(i), ANSWER, "wikilink", 1.0))
        .collect();
    db.insert_edges(&edges).expect("edges");
    db
}

fn run(server: &OracleMcpServer, query: &str, limit: u32) -> PipelineRun {
    let handle = server.db_handle();
    let guard = handle.lock().expect("lock");
    server
        .run_configured_pipeline_traced(&guard, query, None, false, None, None, limit)
        .expect("configured pipeline")
}

fn row_paths(run: &PipelineRun) -> Vec<String> {
    run.rows.iter().map(|r| r.path.clone()).collect()
}

/// The order and the top score were captured from the code before extra
/// candidates existed, on the same fixture, query and limit.
#[test]
fn rankings_are_bit_identical_with_every_source_off() {
    let expected: Vec<String> = "m01 m03 m10 m11 m12 m13 m14 m15 m16 m17 m19 m30 m31 m32 m33 m34 m35 m36 m37 m38 \
                                 m00 m02 m04 m05 m06 m21 m22 m23 m24 m25 m26 m27 m29 m40 m41 m42 m43 m44 m45 m47 \
                                 m49 m50 m51 m52 m53 m54 m55 m57 m58 m59 m20 m48 m39 m07 m18 m08 m46 m56 m09 m28"
        .split_whitespace()
        .map(|name| format!("notes/{name}.md"))
        .collect();
    let off_but_set = GraphExtra {
        enabled: false,
        n: 5,
        mode: ExtraMode::Additive,
        edge_kinds: vec![],
    };
    let bm25_off_but_set = Bm25Extra {
        enabled: false,
        ..bm25_extra(5, ExtraMode::Additive, &[])
    };
    for (graph, bm25) in [
        (GraphExtra::default(), Bm25Extra::default()),
        (off_but_set, bm25_off_but_set),
    ] {
        let db = limit_index(true);
        add_note(&db, "notes/keyword.md", "session", "zebra filler1 filler3");
        let mut retrieval = retrieval_with_extra(graph);
        retrieval.rerank.extra.bm25 = bm25;
        let server = limit_server(db, retrieval).with_reranker(Arc::new(MockReranker::new()));
        let got = run(&server, "zebra filler1 filler3", 60);
        assert_eq!(row_paths(&got), expected);
        assert_eq!(got.rerank_top_score.map(f32::to_bits), Some(1_073_741_824));
    }
}

#[test]
fn a_graph_only_note_reaches_the_top_10_at_fused_graph_weight_zero() {
    let top_10 = |graph: GraphExtra| {
        let mut retrieval = retrieval_with_extra(graph);
        retrieval.methods.graph.enabled = true;
        retrieval.methods.graph.weight = 0.0;
        let server = limit_server(answer_index(), retrieval).with_reranker(Arc::new(MockReranker::new()));
        row_paths(&run(&server, ANSWER_QUERY, 10))
    };
    assert!(!top_10(GraphExtra::default()).contains(&ANSWER.to_string()), "off");
    for mode in [ExtraMode::Substitute, ExtraMode::Additive] {
        assert_eq!(top_10(graph_extra(10, mode))[0], ANSWER, "{mode:?}");
    }
}

#[test]
fn substitute_keeps_the_pair_count_and_additive_grows_it() {
    for (mode, pairs) in [(ExtraMode::Substitute, 50), (ExtraMode::Additive, 60)] {
        let reranker = Arc::new(CountingReranker::default());
        let server =
            limit_server(answer_index(), retrieval_with_extra(graph_extra(10, mode))).with_reranker(reranker.clone());
        run(&server, ANSWER_QUERY, 10);
        assert_eq!(reranker.batches(), [1, pairs], "probe, then the batch: {mode:?}");
    }
}

#[test]
fn displaced_notes_follow_the_reranked_list_in_fused_order() {
    let (db, fused) = five_note_db();
    let extras = [proposal(ExtraMode::Substitute, &["notes/x.md", "notes/y.md"])];
    let outcome = OracleMcpServer::rerank_within_budget(
        &db,
        &rerank_cfg(4, u64::MAX),
        "query",
        fused,
        &ChunkWinners::new(),
        &extras,
        &MockReranker::new(),
    )
    .expect("rerank");
    let RerankOutcome::Reordered(got, _) = outcome else {
        panic!("expected Reordered");
    };
    // Scored: p0, p1, x, y, and only y holds the query token. Then p2 and p3,
    // which lost their slots, then p4, which never had one.
    assert_eq!(
        got,
        paths(&[
            "notes/y.md",
            "notes/p0.md",
            "notes/p1.md",
            "notes/x.md",
            "notes/p2.md",
            "notes/p3.md",
            "notes/p4.md"
        ])
    );
}

/// Over budget and probe failure both return the fused order without extras.
#[test]
fn a_list_that_is_not_reranked_holds_no_extras() {
    for mode in [ExtraMode::Substitute, ExtraMode::Additive] {
        let (db, fused) = five_note_db();
        let extras = [proposal(mode, &["notes/x.md", "notes/y.md"])];
        let over = OracleMcpServer::rerank_within_budget(
            &db,
            &rerank_cfg(4, 0),
            "query",
            fused.clone(),
            &ChunkWinners::new(),
            &extras,
            &SlowMock,
        );
        match over.expect("rerank") {
            RerankOutcome::OverBudget(got) => assert_eq!(got, fused, "{mode:?}"),
            _ => panic!("expected OverBudget"),
        }
        let failed = OracleMcpServer::rerank_within_budget(
            &db,
            &rerank_cfg(4, u64::MAX),
            "query",
            fused.clone(),
            &ChunkWinners::new(),
            &extras,
            &ErrMock,
        );
        match failed.expect("rerank") {
            RerankOutcome::Disable(got) => assert_eq!(got, fused, "{mode:?}"),
            _ => panic!("expected Disable"),
        }
    }
}

/// `p0..p4` in fused order plus `x` and `y` outside it. Only `y` holds `query`.
fn five_note_db() -> (SearchIndex, Vec<String>) {
    let db = SearchIndex::open_memory().expect("db");
    let fused: Vec<String> = (0..5).map(|i| format!("notes/p{i}.md")).collect();
    for path in &fused {
        seed(&db, path, "alpha");
    }
    seed(&db, "notes/x.md", "alpha");
    seed(&db, "notes/y.md", "query");
    (db, fused)
}

/// Every neighbor below links to the top hit, and each but `ok` fails one of
/// the caller's filters or is a merge tombstone.
#[test]
fn the_callers_filters_and_the_tombstone_rule_apply_to_extras() {
    let mut db = SearchIndex::open_memory().expect("db");
    let add = |db: &SearchIndex, name: &str, note_type: &str, status: &str, tags: &[&str], body: &str| {
        let note = Note {
            path: PathBuf::from(format!("notes/{name}.md")),
            frontmatter: Frontmatter {
                title: Some(name.to_string()),
                note_type: Some(note_type.to_string()),
                status: Some(status.to_string()),
                tags: Some(tags.iter().map(|t| t.to_string()).collect()),
                ..Frontmatter::default()
            },
            body: body.to_string(),
            raw: format!("---\n---\n{body}"),
        };
        db.index_one(&note, 100).expect("index");
    };
    add(&db, "hit-a", "article", "reviewed", &["rust", "llm"], "zebra zebra");
    add(&db, "hit-b", "article", "reviewed", &["rust", "llm"], "zebra");
    add(&db, "ok", "article", "reviewed", &["rust", "llm"], "other");
    add(&db, "type", "session", "reviewed", &["rust", "llm"], "other");
    add(&db, "status", "article", "unread", &["rust", "llm"], "other");
    add(&db, "tags", "article", "reviewed", &["rust"], "other");
    add(&db, "dead", "article", "reviewed", &["rust", "llm"], "other");
    let edges: Vec<Edge> = ["ok", "type", "status", "tags", "dead"]
        .map(|dst| Edge::deterministic("notes/hit-a.md", format!("notes/{dst}.md"), "wikilink", 1.0))
        .to_vec();
    db.insert_edges(&edges).expect("edges");
    db.set_test_superseded_by("notes/dead.md", "ok").expect("tombstone");

    let mut retrieval = bm25_only_retrieval(1.0);
    retrieval.rerank = rerank_cfg(50, u64::MAX);
    retrieval.rerank.extra.graph = graph_extra(10, ExtraMode::Substitute);
    let server = limit_server(db, retrieval).with_reranker(Arc::new(MockReranker::new()));
    let served = |tags: Option<&[String]>, note_type: Option<&str>, status: Option<&str>| {
        let handle = server.db_handle();
        let guard = handle.lock().expect("lock");
        let mut got: Vec<String> = server
            .run_configured_pipeline(&guard, "zebra", tags, true, note_type, status, 20)
            .expect("configured pipeline")
            .into_iter()
            .map(|r| r.path)
            .collect();
        got.sort();
        got
    };
    let both = paths(&["rust", "llm"]);
    assert_eq!(
        served(Some(&both), Some("article"), Some("reviewed")),
        paths(&["notes/hit-a.md", "notes/hit-b.md", "notes/ok.md"])
    );
    assert_eq!(
        served(None, None, None),
        paths(&[
            "notes/hit-a.md",
            "notes/hit-b.md",
            "notes/ok.md",
            "notes/status.md",
            "notes/tags.md",
            "notes/type.md"
        ]),
        "without filters only the tombstone stays out"
    );
}

#[test]
fn the_graph_source_proposes_its_best_n_over_its_own_edge_kinds() {
    let (server, seeds) = bfs_regression_server();
    let handle = server.db_handle();
    let guard = handle.lock().expect("lock");
    let proposed = |n: u32, edge_kinds: &[&str]| {
        let mut cfg = Config::default().retrieval;
        cfg.rerank.extra.graph = GraphExtra {
            edge_kinds: paths(edge_kinds),
            ..graph_extra(n, ExtraMode::Substitute)
        };
        let mut extras = server
            .extra_candidates(&guard, &cfg, "zebra", &seeds, None, false, None, None)
            .expect("extras");
        assert_eq!(extras.len(), 1);
        extras.remove(0).paths
    };
    let all = proposed(10, &["wikilink"]);
    assert_eq!(all.len(), 6, "{all:?}");
    assert_eq!(proposed(2, &["wikilink"]), all[..2]);
    // Over semantic edges only, s2 reaches a and nothing else.
    assert_eq!(proposed(10, &["semantic"]), ["notes/a.md"]);
}

/// Two sources share one seam: slot order is source order, a duplicate keeps
/// its first slot, and a note of the fused tail is moved, not repeated.
#[test]
fn a_later_source_follows_the_earlier_and_adds_no_duplicate() {
    let fused = paths(&["a", "b", "c", "d", "e"]);
    let extras = [
        proposal(ExtraMode::Substitute, &["x", "e"]),
        proposal(ExtraMode::Additive, &["x", "a", "y"]),
    ];
    assert_eq!(
        RerankInput::plan(&fused, 4, &extras),
        RerankInput {
            scored: paths(&["a", "b", "x", "e", "y"]),
            rest: paths(&["c", "d"]),
        }
    );
}

#[test]
fn substitutes_fill_free_slots_first_and_never_exceed_input_k() {
    let fused = paths(&["a", "b", "c"]);
    let extras = [proposal(ExtraMode::Substitute, &["x", "y", "z"])];
    assert_eq!(
        RerankInput::plan(&fused, 5, &extras),
        RerankInput {
            scored: paths(&["a", "b", "x", "y", "z"]),
            rest: paths(&["c"]),
        },
        "two free slots, one displaced note"
    );
    assert_eq!(
        RerankInput::plan(&fused, 2, &extras),
        RerankInput {
            scored: paths(&["x", "y"]),
            rest: paths(&["a", "b", "c"]),
        },
        "more substitutes than slots"
    );
}

/// A note with no vector and no edge.
fn add_note(db: &SearchIndex, path: &str, note_type: &str, text: &str) {
    db.insert_test_note_full(path, note_type, text, text, 100)
        .expect("note");
}

/// Every one of the sixty embedded notes outranks a note with no vector, so
/// only the bm25 source can put it in front of the reranker.
#[test]
fn a_session_note_outside_the_vector_head_reaches_the_rerank_input() {
    let served = |bm25: Bm25Extra| {
        let db = limit_index(false);
        add_note(&db, ANSWER, "session", ANSWER_QUERY);
        let reranker = Arc::new(CountingReranker::default());
        let server = limit_server(db, retrieval_with_bm25(bm25)).with_reranker(reranker.clone());
        let top = row_paths(&run(&server, ANSWER_QUERY, 10));
        (top, reranker.batches())
    };
    let (off, _) = served(Bm25Extra::default());
    assert!(!off.contains(&ANSWER.to_string()), "off");
    for (mode, pairs) in [(ExtraMode::Substitute, 50), (ExtraMode::Additive, 51)] {
        let (top, batches) = served(bm25_extra(10, mode, &[NoteType::Session]));
        assert_eq!(top[0], ANSWER, "{mode:?}");
        assert_eq!(batches, [1, pairs], "probe, then the batch: {mode:?}");
    }
    let (other_type, _) = served(bm25_extra(10, ExtraMode::Substitute, &[NoteType::Article]));
    assert!(
        !other_type.contains(&ANSWER.to_string()),
        "a session note is no article"
    );
}

/// With both sources on, each keeps its own mode: ten graph neighbors and one
/// keyword match, of which only the additive ones raise the pair count.
#[test]
fn two_sources_with_different_modes_each_keep_their_own() {
    for (graph_mode, bm25_mode, pairs) in [
        (ExtraMode::Substitute, ExtraMode::Additive, 51),
        (ExtraMode::Additive, ExtraMode::Substitute, 60),
        (ExtraMode::Substitute, ExtraMode::Substitute, 50),
        (ExtraMode::Additive, ExtraMode::Additive, 61),
    ] {
        let db = limit_index(true);
        add_note(&db, ANSWER, "session", ANSWER_QUERY);
        let mut retrieval = retrieval_with_extra(graph_extra(10, graph_mode));
        retrieval.rerank.extra.bm25 = bm25_extra(10, bm25_mode, &[NoteType::Session]);
        let cfg = retrieval.clone();
        let reranker = Arc::new(CountingReranker::default());
        let server = limit_server(db, retrieval).with_reranker(reranker.clone());
        assert_eq!(row_paths(&run(&server, ANSWER_QUERY, 10))[0], ANSWER);
        assert_eq!(
            reranker.batches(),
            [1, pairs],
            "graph {graph_mode:?}, bm25 {bm25_mode:?}"
        );

        let handle = server.db_handle();
        let guard = handle.lock().expect("lock");
        let fused: Vec<String> = (0..50).map(matching_path).collect();
        let extras = server
            .extra_candidates(&guard, &cfg, ANSWER_QUERY, &fused, None, false, None, None)
            .expect("extras");
        let shape: Vec<(usize, ExtraMode)> = extras.iter().map(|e| (e.paths.len(), e.mode)).collect();
        assert_eq!(shape, [(10, graph_mode), (1, bm25_mode)], "graph slots come first");
    }
}

#[test]
fn the_bm25_source_proposes_its_best_n_the_head_lacks() {
    let db = SearchIndex::open_memory().expect("db");
    for (i, note_type) in ["session", "session", "article", "session", "meeting"]
        .iter()
        .enumerate()
    {
        // Same length, falling term frequency, so bm25 ranks by the number.
        let text = format!("{}{}", "zebra ".repeat(5 - i), "other ".repeat(i));
        add_note(&db, &format!("notes/k{i}.md"), note_type, &text);
    }
    let server = limit_server(db, RetrievalConfig::default());
    let handle = server.db_handle();
    let guard = handle.lock().expect("lock");
    let proposed = |query: &str, n: u32, types: &[NoteType], requested: Option<&str>| -> Vec<String> {
        let mut cfg = RetrievalConfig::default();
        cfg.rerank.extra.bm25 = bm25_extra(n, ExtraMode::Substitute, types);
        server
            .extra_candidates(
                &guard,
                &cfg,
                query,
                &paths(&["notes/k0.md"]),
                None,
                false,
                requested,
                None,
            )
            .expect("extras")
            .into_iter()
            .flat_map(|e| e.paths)
            .collect()
    };
    let session = [NoteType::Session];
    let two = [NoteType::Session, NoteType::Article];
    // k0 is in the head, so the first slot goes to the next best.
    assert_eq!(proposed("zebra", 1, &session, None), ["notes/k1.md"]);
    assert_eq!(proposed("zebra", 9, &session, None), ["notes/k1.md", "notes/k3.md"]);
    assert_eq!(
        proposed("zebra", 9, &two, None),
        ["notes/k1.md", "notes/k2.md", "notes/k3.md"],
        "several types share one ranking"
    );
    assert_eq!(proposed("zebra", 9, &[], None).len(), 4, "no types is every type");

    assert_eq!(proposed("zebra", 9, &two, Some("article")), ["notes/k2.md"]);
    assert_eq!(proposed("zebra", 9, &[], Some("meeting")), ["notes/k4.md"]);
    assert!(proposed("zebra", 9, &two, Some("meeting")).is_empty());
    assert!(
        proposed("  ", 9, &session, None).is_empty(),
        "a blank query is no error"
    );
}

/// Each note but `ok` fails one of the caller's filters or is a tombstone.
#[test]
fn the_callers_filters_and_the_tombstone_rule_apply_to_bm25_extras() {
    let db = SearchIndex::open_memory().expect("db");
    for (name, status, tags) in [
        ("ok", "reviewed", &["rust", "llm"][..]),
        ("status", "unread", &["rust", "llm"][..]),
        ("tags", "reviewed", &["rust"][..]),
        ("dead", "reviewed", &["rust", "llm"][..]),
    ] {
        let note = Note {
            path: PathBuf::from(format!("notes/{name}.md")),
            frontmatter: Frontmatter {
                title: Some(name.to_string()),
                note_type: Some("session".to_string()),
                status: Some(status.to_string()),
                tags: Some(paths(tags)),
                ..Frontmatter::default()
            },
            body: "zebra".to_string(),
            raw: "---\n---\nzebra".to_string(),
        };
        db.index_one(&note, 100).expect("index");
    }
    db.set_test_superseded_by("notes/dead.md", "ok").expect("tombstone");
    let mut cfg = RetrievalConfig::default();
    cfg.rerank.extra.bm25 = bm25_extra(10, ExtraMode::Substitute, &[NoteType::Session]);
    let server = limit_server(db, cfg.clone());
    let handle = server.db_handle();
    let guard = handle.lock().expect("lock");
    let proposed = |tags: Option<&[String]>, status: Option<&str>| {
        let mut got = server
            .extra_candidates(&guard, &cfg, "zebra", &[], tags, true, None, status)
            .expect("extras")
            .remove(0)
            .paths;
        got.sort();
        got
    };
    let both = paths(&["rust", "llm"]);
    assert_eq!(proposed(Some(&both), Some("reviewed")), ["notes/ok.md"]);
    assert_eq!(
        proposed(None, None),
        ["notes/ok.md", "notes/status.md", "notes/tags.md"],
        "without filters only the tombstone stays out"
    );
}

/// Which way one rerank call went, by outcome name, and the list it returned.
fn outcome(fused: &[String], extras: &[ExtraCandidates], cfg: &RerankConfig) -> (&'static str, Vec<String>) {
    let (db, _) = five_note_db();
    let run = |reranker: &dyn vault::search::Reranker| {
        OracleMcpServer::rerank_within_budget(
            &db,
            cfg,
            "query",
            fused.to_vec(),
            &ChunkWinners::new(),
            extras,
            reranker,
        )
        .expect("rerank")
    };
    let outcome = match cfg.latency_budget_ms {
        0 => run(&SlowMock),
        _ => run(&MockReranker::new()),
    };
    match outcome {
        RerankOutcome::Reordered(got, _) => ("reordered", got),
        RerankOutcome::FailOpen(got) => ("fail-open", got),
        RerankOutcome::OverBudget(got) => ("over-budget", got),
        RerankOutcome::Disable(got) => ("disable", got),
    }
}

#[test]
fn a_fused_list_of_zero_or_one_note_is_still_reranked_with_its_extras() {
    let cfg = rerank_cfg(50, u64::MAX);
    for mode in [ExtraMode::Substitute, ExtraMode::Additive] {
        let extras = [proposal(mode, &["notes/x.md", "notes/y.md"])];
        assert_eq!(
            outcome(&[], &extras, &cfg),
            ("reordered", paths(&["notes/y.md", "notes/x.md"])),
            "{mode:?}"
        );
        assert_eq!(
            outcome(&paths(&["notes/p0.md"]), &extras, &cfg),
            ("reordered", paths(&["notes/y.md", "notes/p0.md", "notes/x.md"])),
            "{mode:?}"
        );
        let lone = [proposal(mode, &["notes/y.md"])];
        assert_eq!(
            outcome(&[], &lone, &cfg),
            ("reordered", paths(&["notes/y.md"])),
            "{mode:?}"
        );
    }
}

/// With nothing to add, a list of zero or one note keeps its order and its
/// outcome, and a longer list is scored even when only one slot is.
#[test]
fn a_short_list_that_gains_no_extra_fails_open_as_before() {
    let one = paths(&["notes/p0.md"]);
    let cfg = rerank_cfg(50, u64::MAX);
    let duplicate = [proposal(ExtraMode::Additive, &["notes/p0.md"])];
    for extras in [&[][..], &[proposal(ExtraMode::Substitute, &[])], &duplicate] {
        assert_eq!(outcome(&one, extras, &cfg), ("fail-open", one.clone()));
    }
    assert_eq!(outcome(&[], &[], &cfg), ("fail-open", vec![]));
    let two = paths(&["notes/p0.md", "notes/p1.md"]);
    assert_eq!(
        outcome(&two, &[], &rerank_cfg(1, u64::MAX)),
        ("reordered", two.clone()),
        "one slot, two notes"
    );
    let extras = [proposal(ExtraMode::Additive, &["notes/y.md"])];
    assert_eq!(outcome(&one, &extras, &rerank_cfg(0, u64::MAX)), ("fail-open", one));
}

#[test]
fn a_sparse_search_that_fails_open_returns_no_extras() {
    let gone = [proposal(ExtraMode::Substitute, &["notes/gone.md"])];
    let extras = [proposal(ExtraMode::Substitute, &["notes/y.md"])];
    for fused in [vec![], paths(&["notes/p0.md"])] {
        assert_eq!(
            outcome(&fused, &extras, &rerank_cfg(50, 0)),
            ("over-budget", fused.clone())
        );
    }
    assert_eq!(
        outcome(&[], &gone, &rerank_cfg(50, u64::MAX)),
        ("fail-open", vec![]),
        "no candidate has text"
    );
}

/// The whole pipeline: filtered to sessions, the vector head holds zero or one
/// of the notes, and the keyword source supplies the rest.
#[test]
fn a_filtered_search_serves_its_extras_when_the_vector_head_is_sparse() {
    for embedded in [0, 1] {
        let db = limit_index(false);
        add_note(&db, ANSWER, "session", ANSWER_QUERY);
        add_note(&db, "notes/embedded.md", "session", "unrelated");
        let m = mock_embedder();
        if embedded == 1 {
            let v = m.embed_one("unrelated").expect("embed");
            db.upsert_embedding(
                "notes/embedded.md",
                EmbeddingKind::Summary,
                0,
                "unrelated",
                &v,
                m.model_version(),
                100,
            )
            .expect("upsert");
        }
        let extra = bm25_extra(10, ExtraMode::Substitute, &[NoteType::Session]);
        let server = limit_server(db, retrieval_with_bm25(extra)).with_reranker(Arc::new(MockReranker::new()));
        let handle = server.db_handle();
        let guard = handle.lock().expect("lock");
        let run = server
            .run_configured_pipeline_traced(&guard, ANSWER_QUERY, None, false, Some("session"), None, 10)
            .expect("pipeline");
        assert_eq!(run.rerank, RerankRun::Ran);
        let want = [ANSWER, "notes/embedded.md"];
        assert_eq!(row_paths(&run), want[..embedded + 1], "{embedded} vector hit(s)");
    }
}
