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
    let mut db = SearchIndex::open_memory().expect("db");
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
    for path in [DEAD, DEAD_NEIGHBOR] {
        db.set_test_superseded_by(path, "live").expect("tombstone");
    }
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
