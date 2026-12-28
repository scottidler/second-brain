//! `retrieval.rerank.text`: which text the cross-encoder scores a note on.

use super::*;
use crate::config::{Bm25Extra, ExtraMode, RerankText};
use std::sync::Mutex;

/// Won by its second chunk.
const VIDEO: &str = "notes/video.md";
/// Won by its summary, and has no chunk.
const ARTICLE: &str = "notes/article.md";
/// Not embedded: only the bm25 extra source reaches it.
const SESSION: &str = "notes/session.md";
const QUERY: &str = "zebra crossing";
const CHUNKS: [&str; 3] = [
    "Video title. Lead.\n\nintro",
    "Video title. Lead.\n\nzebra crossing",
    "outro",
];

/// `MockReranker` that records every document of the batch.
#[derive(Default)]
struct RecordingReranker {
    docs: Mutex<Vec<String>>,
}

impl vault::search::Reranker for RecordingReranker {
    fn model_id(&self) -> &str {
        "recording-mock"
    }
    fn score(&self, query: &str, docs: &[&str]) -> eyre::Result<Vec<f32>> {
        *self.docs.lock().expect("lock") = docs.iter().map(|d| d.to_string()).collect();
        MockReranker::new().score(query, docs)
    }
}

fn long_summary() -> String {
    "summary é ".repeat(400)
}

fn index() -> SearchIndex {
    fill(SearchIndex::open_memory().expect("db"))
}

fn fill(mut db: SearchIndex) -> SearchIndex {
    let m = mock_embedder();
    db.set_active_embedding(m.model_version(), m.dim()).expect("active");
    let mut note = |path: &str, note_type: &str, summary: &str, rows: &[(EmbeddingKind, u32, &str)]| {
        db.insert_test_note_full(path, note_type, "the body", summary, 100)
            .expect("note");
        for (kind, chunk_index, text) in rows {
            // Embedded without the prefix, so the query is an exact match.
            let v = m.embed_one(text.split("\n\n").last().expect("text")).expect("embed");
            db.upsert_embeddings_batch(&[BatchUpsert {
                note_path: path,
                kind: *kind,
                chunk_index: *chunk_index,
                text,
                embedding: &v,
                model_version: m.model_version(),
                source_modified_at: 100,
            }])
            .expect("upsert");
        }
    };
    let chunk = EmbeddingKind::TranscriptChunk;
    note(
        VIDEO,
        "youtube",
        &long_summary(),
        &[
            (EmbeddingKind::Summary, 0, "unrelated words"),
            (chunk, 0, CHUNKS[0]),
            (chunk, 1, CHUNKS[1]),
            (chunk, 2, CHUNKS[2]),
        ],
    );
    note(ARTICLE, "article", "", &[(EmbeddingKind::Summary, 0, "crossing guard")]);
    note(SESSION, "session", "zebra crossing notes", &[]);
    db
}

/// The text each note was scored on, in rerank-input order.
fn scored(text: Option<RerankText>) -> Vec<String> {
    let mut retrieval = retrieval_with(true, false, false);
    retrieval.rerank = rerank_cfg(50, u64::MAX);
    if let Some(text) = text {
        retrieval.rerank.text = text;
    }
    retrieval.rerank.extra.bm25 = Bm25Extra {
        enabled: true,
        mode: ExtraMode::Additive,
        ..Default::default()
    };
    let reranker = Arc::new(RecordingReranker::default());
    let server = limit_server(index(), retrieval).with_reranker(reranker.clone());
    let handle = server.db_handle();
    let guard = handle.lock().expect("lock");
    let run = server
        .run_configured_pipeline_traced(&guard, QUERY, None, false, None, None, 10)
        .expect("pipeline");
    assert_eq!(run.rows.len(), 3);
    reranker.docs.lock().expect("lock").clone()
}

/// Today's text: the first 2000 characters of the summary, else of the body.
#[test]
fn summary_text_is_what_rerank_scored_before_the_option_existed() {
    let today: String = long_summary().chars().take(2000).collect();
    let want = [today.as_str(), "the body", "zebra crossing notes"];
    assert_eq!(scored(None), want, "default");
    assert_eq!(scored(Some(RerankText::Summary)), want);
}

#[test]
fn matched_scores_a_chunk_won_note_on_the_chunk_that_won_it() {
    let docs = scored(Some(RerankText::Matched));
    assert_eq!(docs[0], CHUNKS[1]);
    assert!(docs[0].starts_with("Video title."), "opens with its title prefix");
    assert_eq!(docs[1], "the body", "won by its summary row");
    assert_eq!(docs[2], "zebra crossing notes", "no vector winner");
}

fn hit(path: &str, distance: f32, kind: EmbeddingKind, chunk_index: u32) -> VectorHit {
    VectorHit {
        note_path: path.to_string(),
        distance,
        kind,
        chunk_index,
        vector_hash: format!("hash-{chunk_index}"),
    }
}

fn won(index: u32) -> WonChunk {
    WonChunk {
        index,
        vector_hash: format!("hash-{index}"),
    }
}

#[test]
fn the_closest_row_of_any_query_variant_wins_the_note() {
    let (summary, chunk) = (EmbeddingKind::Summary, EmbeddingKind::TranscriptChunk);
    let winners = chunk_winners(&[
        vec![hit("a", 0.5, chunk, 1), hit("b", 0.2, chunk, 4)],
        vec![hit("a", 0.3, chunk, 7), hit("b", 0.1, summary, 0)],
    ]);
    assert_eq!(winners, ChunkWinners::from([("a".to_string(), won(7))]));
}

/// Cortex can re-embed a note between the vector scan and the text read.
#[test]
fn a_chunk_that_is_gone_falls_back_to_the_summary() {
    let db = index();
    let gone = ChunkWinners::from([(SESSION.to_string(), won(0))]);
    let reranker = RecordingReranker::default();
    let fused = vec![SESSION.to_string(), ARTICLE.to_string()];
    let outcome =
        OracleMcpServer::rerank_within_budget(&db, &rerank_cfg(2, u64::MAX), QUERY, fused, &gone, &[], &reranker);
    assert!(matches!(outcome, Ok(RerankOutcome::Reordered(..))));
    assert_eq!(
        *reranker.docs.lock().expect("lock"),
        ["zebra crossing notes", "the body"]
    );
}

/// Cortex re-embeds the video on its own connection after the first query
/// variant was scanned, and the chunk at the winning index is another text.
/// The note is scored on its summary, never on the chunk that did not win.
#[test]
fn a_chunk_replaced_at_the_same_index_falls_back_to_the_summary() {
    let served_with = |replace: bool| {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("oracle.db");
        let db = fill(SearchIndex::open(&path).expect("open"));
        let cortex = Mutex::new(SearchIndex::open(&path).expect("second connection"));
        let embedder = MeanwhileEmbedder::new("second variant", move || {
            if replace {
                let m = mock_embedder();
                let texts = ["one", "two", "three"].map(|t| (t.to_string(), m.embed_one(t).expect("embed")));
                let mut cortex = cortex.lock().expect("lock");
                cortex
                    .swap_transcript_chunks(VIDEO, &texts, m.model_version(), 100)
                    .expect("re-embed");
            }
        });
        let mut retrieval = retrieval_with(true, false, false);
        retrieval.rerank = rerank_cfg(50, u64::MAX);
        retrieval.rerank.text = RerankText::Matched;
        let reranker = Arc::new(RecordingReranker::default());
        let server = limit_server(db, retrieval.clone())
            .with_query_embedder(Arc::new(embedder))
            .with_reranker(reranker.clone());
        let handle = server.db_handle();
        let guard = handle.lock().expect("lock");
        let queries = [QUERY, "second variant"].map(String::from);
        server
            .run_pipeline_traced(&guard, &retrieval, QUERY, &queries, None, false, None, None, 10)
            .expect("pipeline");
        reranker.docs.lock().expect("lock").clone()
    };
    let summary: String = long_summary().chars().take(2000).collect();
    assert!(
        served_with(false).contains(&CHUNKS[1].to_string()),
        "the chunk still holds"
    );
    let docs = served_with(true);
    assert!(docs.contains(&summary), "{docs:?}");
    assert!(!docs.contains(&"two".to_string()), "{docs:?}");
}
