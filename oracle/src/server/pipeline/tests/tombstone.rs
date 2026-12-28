//! A merge tombstone never comes back from `knowledge_search`, whichever path
//! answers the query. Two tombstones cover the ways one could get in: `DEAD`
//! matches the query by text and by vector, `DEAD_NEIGHBOR` only along an edge.

use super::*;
use serde_json::json;

const LIVE: &str = "notes/live.md";
const DEAD: &str = "notes/dead.md";
const LIVE_NEIGHBOR: &str = "notes/live-neighbor.md";
const DEAD_NEIGHBOR: &str = "notes/dead-neighbor.md";

fn index() -> SearchIndex {
    let db = fill(SearchIndex::open_memory().expect("db"));
    for path in [DEAD, DEAD_NEIGHBOR] {
        db.set_test_superseded_by(path, "live").expect("tombstone");
    }
    db
}

/// The four notes and their edges, every one still live.
fn fill(mut db: SearchIndex) -> SearchIndex {
    let m = mock_embedder();
    db.set_active_embedding(m.model_version(), m.dim()).expect("active");
    for path in [LIVE, DEAD] {
        db.insert_test_note_full(path, "article", "zebra", "zebra", 100)
            .expect("note");
        let v = m.embed_one("zebra").expect("embed");
        db.upsert_embedding(path, EmbeddingKind::Summary, 0, "zebra", &v, m.model_version(), 100)
            .expect("upsert");
    }
    for path in [LIVE_NEIGHBOR, DEAD_NEIGHBOR] {
        db.insert_test_note_full(path, "article", "unrelated", "unrelated", 100)
            .expect("neighbor");
    }
    let edges: Vec<Edge> = [LIVE_NEIGHBOR, DEAD_NEIGHBOR]
        .into_iter()
        .map(|dst| Edge::deterministic(LIVE, dst, "wikilink", 1.0))
        .collect();
    db.insert_edges(&edges).expect("edges");
    db
}

/// Sorted `knowledge_search` result paths through the tool itself.
async fn served(retrieval: RetrievalConfig, mode: Option<&str>) -> Vec<String> {
    let mut args = json!({"query": "zebra", "limit": 50});
    if let Some(mode) = mode {
        args["mode"] = json!(mode);
    }
    let result = limit_server(index(), retrieval)
        .dispatch("knowledge_search", args)
        .await
        .expect("knowledge_search");
    let text = &result.content[0].as_text().expect("text").text;
    let payload: serde_json::Value = serde_json::from_str(text).expect("json");
    let mut paths: Vec<String> = payload["results"]
        .as_array()
        .expect("results")
        .iter()
        .map(|r| r["path"].as_str().expect("path").to_string())
        .collect();
    paths.sort();
    paths
}

#[tokio::test]
async fn no_explicit_mode_serves_a_tombstone() {
    for mode in ["bm25", "vector", "hybrid"] {
        assert_eq!(served(RetrievalConfig::default(), Some(mode)).await, [LIVE], "{mode}");
    }
    for mode in ["graph", "graph-hybrid"] {
        assert_eq!(
            served(RetrievalConfig::default(), Some(mode)).await,
            [LIVE_NEIGHBOR, LIVE],
            "{mode}"
        );
    }
}

#[tokio::test]
async fn the_configured_pipeline_serves_no_tombstone_from_any_retriever() {
    assert_eq!(served(retrieval_with(true, false, false), None).await, [LIVE], "vector");
    assert_eq!(served(retrieval_with(false, true, false), None).await, [LIVE], "bm25");
    for algorithm in [GraphAlgorithm::Bfs, GraphAlgorithm::Ppr] {
        let mut graph = retrieval_with(false, false, true);
        graph.methods.graph.algorithm = algorithm;
        assert_eq!(served(graph, None).await, [LIVE_NEIGHBOR], "{algorithm:?}");
        let mut all = retrieval_with(true, true, true);
        all.methods.graph.algorithm = algorithm;
        assert_eq!(served(all, None).await, [LIVE_NEIGHBOR, LIVE], "all, {algorithm:?}");
    }
}

#[tokio::test]
async fn find_similar_serves_no_tombstone_and_note_read_still_does() {
    let server = limit_server(index(), RetrievalConfig::default());
    let result = server
        .dispatch("find_similar", json!({"content": "zebra zebra"}))
        .await
        .expect("find_similar");
    let text = &result.content[0].as_text().expect("text").text;
    assert!(text.contains(LIVE) && !text.contains(DEAD), "{text}");

    // A direct read names its note, so it is not a search result.
    let result = server
        .dispatch("note_read", json!({"path": DEAD}))
        .await
        .expect("note_read");
    assert!(result.content[0].as_text().expect("text").text.contains(DEAD));
}

/// All four notes, live, in a file, and what another connection does to them:
/// `DEAD` is merged into `LIVE`.
fn live_index_and_merge() -> (tempfile::TempDir, SearchIndex, impl Fn() + Send + Sync) {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("oracle.db");
    let db = fill(SearchIndex::open(&path).expect("open"));
    let other = std::sync::Mutex::new(SearchIndex::open(&path).expect("second connection"));
    let merge = move || {
        let other = other.lock().expect("lock");
        other.set_test_superseded_by(DEAD, "live").expect("merge");
    };
    (dir, db, merge)
}

/// These modes read their bm25 list, then embed the query. The merge lands
/// while it is embedded, so the list still names the tombstone.
#[test]
fn a_note_merged_while_a_mode_searches_is_not_served() {
    for mode in [SearchMode::Hybrid, SearchMode::Graph, SearchMode::GraphHybrid] {
        let (_dir, db, merge) = live_index_and_merge();
        let server = limit_server(db, RetrievalConfig::default())
            .with_query_embedder(Arc::new(MeanwhileEmbedder::new("zebra", merge)));
        let handle = server.db_handle();
        let guard = handle.lock().expect("lock");
        let rows = server
            .run_search_mode(&guard, mode, "zebra", None, false, None, None, 50, 1, None, 0.0)
            .expect("search");
        let paths: Vec<&str> = rows.iter().map(|r| r.path.as_str()).collect();
        assert!(paths.contains(&LIVE), "{mode:?}: {paths:?}");
        assert!(!paths.contains(&DEAD), "{mode:?}: {paths:?}");
        assert!(guard.get_note(DEAD).expect("read").is_some(), "still in the index");
    }
}

/// `MockReranker` that runs `meanwhile` on every call.
struct MeanwhileReranker<F>(F);

impl<F: Fn() + Send + Sync> vault::search::Reranker for MeanwhileReranker<F> {
    fn model_id(&self) -> &str {
        "meanwhile-mock"
    }
    fn score(&self, query: &str, docs: &[&str]) -> eyre::Result<Vec<f32>> {
        (self.0)();
        MockReranker::new().score(query, docs)
    }
}

/// The merge lands during the rerank. The page is filled from the notes that
/// are left, and a flag naming the merged note drops nothing.
#[test]
fn a_note_merged_during_the_rerank_leaves_the_page_whole() {
    let served = |limit: u32, flagged: bool| {
        let (_dir, mut db, merge) = live_index_and_merge();
        if flagged {
            let flag = vault::search::NoteOutdated {
                path: LIVE.to_string(),
                outdated_by: DEAD.to_string(),
            };
            db.replace_note_outdated(&[flag]).expect("flag");
        }
        let mut retrieval = retrieval_with(true, false, false);
        retrieval.rerank = rerank_cfg(50, u64::MAX);
        retrieval.outdated.enabled = flagged;
        let server = limit_server(db, retrieval).with_reranker(Arc::new(MeanwhileReranker(merge)));
        let handle = server.db_handle();
        let guard = handle.lock().expect("lock");
        let run = server
            .run_configured_pipeline_traced(&guard, "zebra", None, false, None, None, limit)
            .expect("pipeline");
        assert_eq!(run.rerank, RerankRun::Ran);
        assert!(run.outdated_by.is_empty(), "names a merged note: {:?}", run.outdated_by);
        run.rows.into_iter().map(|r| r.path).collect::<Vec<_>>()
    };
    assert_eq!(served(10, false), [LIVE]);
    assert_eq!(served(1, false), [LIVE], "DEAD ranks first, by path");
    assert_eq!(served(10, true), [LIVE], "the replacement is no candidate any more");
}

/// Every explicit mode but bm25 ends in this one call, so the vector mode is
/// covered by it too: no test can land a merge between its scan and this read.
#[test]
fn a_ranked_list_resolves_without_its_merged_notes() {
    let db = index();
    let list = [DEAD, LIVE, DEAD_NEIGHBOR, LIVE_NEIGHBOR].map(String::from).to_vec();
    let rows = OracleMcpServer::resolve_live_paths(&db, list).expect("resolve");
    let paths: Vec<&str> = rows.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(paths, [LIVE, LIVE_NEIGHBOR]);
}
