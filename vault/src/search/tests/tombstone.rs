//! Merge tombstones (`superseded-by`) stay out of every retrieval primitive,
//! and their vectors are deleted.

use super::*;
use crate::frontmatter::Frontmatter;
use crate::search::filter::TOMBSTONE_PATHS;

const LIVE: &str = "notes/live.md";
const DEAD: &str = "notes/dead.md";

/// A note as the indexer sees it, so the column comes from real frontmatter.
fn index_note(index: &SearchIndex, path: &str, superseded_by: Option<&str>) {
    let mut fm = Frontmatter {
        title: Some("zebra".to_string()),
        note_type: Some("session".to_string()),
        ..Frontmatter::default()
    };
    if let Some(survivor) = superseded_by {
        fm.extra
            .insert("superseded-by".to_string(), serde_yaml::Value::from(survivor));
    }
    let note = Note {
        path: PathBuf::from(path),
        frontmatter: fm,
        body: "zebra stripes".to_string(),
        raw: String::new(),
    };
    index.index_one(&note, 100).expect("index");
}

fn live_and_dead() -> SearchIndex {
    let index = SearchIndex::open_memory().expect("open");
    index_note(&index, LIVE, None);
    index_note(&index, DEAD, Some("live"));
    index
}

fn paths(rows: Vec<NoteRow>) -> Vec<String> {
    rows.into_iter().map(|r| r.path).collect()
}

#[test]
fn search_leaves_out_a_tombstone() {
    let index = live_and_dead();
    let hits = index.search("zebra", None, false, None, None, None).expect("search");
    assert_eq!(paths(hits), [LIVE]);
}

#[test]
fn find_similar_leaves_out_a_tombstone() {
    let index = live_and_dead();
    assert_eq!(paths(index.find_similar("zebra stripes", 5).expect("similar")), [LIVE]);
}

#[test]
fn a_null_superseded_by_is_not_a_tombstone() {
    let index = live_and_dead();
    index
        .conn
        .execute("UPDATE notes SET superseded_by = NULL WHERE path = ?1", params![DEAD])
        .expect("null");
    let hits = index.search("zebra", None, false, None, None, None).expect("search");
    assert_eq!(hits.len(), 2, "the pre-column NULL reads as a live note");
}

#[test]
fn get_note_still_reads_a_tombstone() {
    let index = live_and_dead();
    assert!(index.get_note(DEAD).expect("get").is_some());
}

/// Without the index, each statement that uses the set scans the notes table,
/// and graph expansion runs one statement per visited node.
#[test]
fn the_tombstone_set_is_read_from_its_partial_index() {
    let index = live_and_dead();
    let plan: String = index
        .conn
        .query_row(&format!("EXPLAIN QUERY PLAN {TOMBSTONE_PATHS}"), [], |row| row.get(3))
        .expect("plan");
    assert!(plan.contains("USING COVERING INDEX idx_notes_tombstone"), "{plan}");
}

fn link(index: &mut SearchIndex, src: &str, dst: &str) {
    let (inserted, _) = index
        .insert_edges(&[Edge::deterministic(src, dst, "wikilink", 1.0)])
        .expect("edges");
    assert_eq!(inserted, 1);
}

/// seed -> dead -> far, and seed -> live.
fn graph_index() -> SearchIndex {
    let mut index = live_and_dead();
    index_note(&index, "notes/seed.md", None);
    index_note(&index, "notes/far.md", None);
    link(&mut index, "notes/seed.md", LIVE);
    link(&mut index, "notes/seed.md", DEAD);
    link(&mut index, DEAD, "notes/far.md");
    index
}

#[test]
fn expand_graph_neither_reaches_nor_crosses_a_tombstone() {
    let index = graph_index();
    let reaches = index
        .expand_graph(&["notes/seed.md".to_string()], 2, None, 0.0)
        .expect("expand");
    let reached: Vec<&str> = reaches.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(reached, [LIVE]);
}

#[test]
fn personalized_pagerank_neither_scores_nor_crosses_a_tombstone() {
    let index = graph_index();
    let ppr = index
        .personalized_pagerank(
            &[("notes/seed.md".to_string(), 1.0)],
            None,
            0.0,
            &PprParams {
                alpha: 0.15,
                epsilon: 1e-4,
                max_pushes: 20_000,
            },
        )
        .expect("ppr");
    let mut scored: Vec<&str> = ppr.scores.iter().map(|(p, _)| p.as_str()).collect();
    scored.sort_unstable();
    assert_eq!(scored, [LIVE, "notes/seed.md"]);
}

#[cfg(feature = "vec")]
mod vectors {
    use super::*;
    use crate::search::EmbeddingKind;

    const MODEL: &str = "tomb-test";

    fn embed(index: &SearchIndex, path: &str, kind: EmbeddingKind, model: &str) {
        index
            .upsert_embedding(path, kind, 0, "zebra", &[1.0, 0.0], model, 100)
            .expect("upsert");
    }

    fn embedded() -> SearchIndex {
        let mut index = live_and_dead();
        index.set_active_embedding(MODEL, 2).expect("active");
        for path in [LIVE, DEAD] {
            embed(&index, path, EmbeddingKind::Summary, MODEL);
        }
        index
    }

    #[test]
    fn search_vector_leaves_out_a_tombstone_that_still_has_rows() {
        let index = embedded();
        let hits = index
            .search_vector(&[1.0, 0.0], 10, None, false, None, None, &KindOffsets::default())
            .expect("search");
        let paths: Vec<&str> = hits.iter().map(|h| h.note_path.as_str()).collect();
        assert_eq!(paths, [LIVE]);
    }

    #[test]
    fn remove_out_of_scope_embeddings_drops_every_row_of_a_tombstone_only() {
        let mut index = embedded();
        embed(&index, DEAD, EmbeddingKind::TranscriptChunk, MODEL);
        embed(&index, DEAD, EmbeddingKind::Summary, "older-model");

        assert_eq!(index.remove_out_of_scope_embeddings().expect("remove"), 3);
        assert_eq!(index.count_embeddings(None).expect("count"), 1, "the live row stays");
        assert_eq!(
            index
                .examined_watermark(DEAD, EmbeddingKind::Summary, MODEL)
                .expect("mark"),
            None,
            "no sentinel is written"
        );
        assert_eq!(index.remove_out_of_scope_embeddings().expect("again"), 0);
    }

    #[test]
    fn a_note_that_stops_being_a_tombstone_is_a_stale_target_again() {
        let mut index = embedded();
        index.remove_out_of_scope_embeddings().expect("remove");
        let targets = |index: &SearchIndex| -> Vec<String> {
            let rows = index
                .stale_embedding_targets(EmbeddingKind::Summary, MODEL, 10)
                .expect("targets");
            rows.into_iter().map(|t| t.note_path).collect()
        };
        assert!(targets(&index).is_empty(), "a tombstone is never a target");

        // Same modified_at: the missing row alone must bring it back.
        index.set_test_superseded_by(DEAD, "").expect("revive");
        assert_eq!(targets(&index), [DEAD]);
    }
}

#[test]
fn tombstones_among_names_the_merged_notes_of_a_list() {
    let index = live_and_dead();
    let list = [LIVE, DEAD, "notes/gone.md"].map(String::from);
    let dead = index.tombstones_among(&list).expect("read");
    assert_eq!(dead.into_iter().collect::<Vec<_>>(), [DEAD]);
    assert!(index.tombstones_among(&[]).expect("no paths").is_empty());
}

/// The first read fixes what the later ones see.
#[test]
fn a_read_snapshot_sees_no_commit_of_another_connection() {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("oracle.db");
    let index = SearchIndex::open(&path).expect("open");
    index_note(&index, LIVE, None);
    let other = SearchIndex::open(&path).expect("open");
    let list = [LIVE.to_string()];
    let count = || index.tombstones_among(&list).expect("read").len();
    let seen = index
        .read_snapshot(|_| {
            let before = count();
            other.set_test_superseded_by(LIVE, "survivor").expect("merge");
            (before, count())
        })
        .expect("snapshot");
    assert_eq!(seen, (0, 0));
    assert_eq!(count(), 1, "the snapshot is closed");
}
