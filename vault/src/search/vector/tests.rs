use super::*;
use crate::embedding::{EmbeddingModel, MockEmbedder};
use crate::search::SearchIndex;
use rusqlite::params;

mod recipe;

fn insert_note(index: &SearchIndex, path: &str, note_type: &str, modified_at: i64) {
    index
        .conn
        .execute(
            "INSERT INTO notes (path, title, note_type, origin, status, date, tags, source, creator, body, summary, modified_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![path, "T", note_type, "assisted", "", "2026-05-16", "[]", "", "", "body", "summary", modified_at],
        )
        .expect("insert note");
}

fn upsert_summary(index: &SearchIndex, m: &MockEmbedder, path: &str, text: &str, modified_at: i64) {
    let v = m.embed_one(text).expect("embed");
    index
        .upsert_embedding(
            path,
            EmbeddingKind::Summary,
            0,
            text,
            &v,
            m.model_version(),
            modified_at,
        )
        .expect("upsert");
    // active_model defaults to bge-small-en-v1.5; bump it to the mock so
    // search_vector reads the rows we just wrote.
    index
        .conn
        .execute(
            "UPDATE embedding_config SET value = ?1 WHERE key = 'active_model'",
            params![m.model_version()],
        )
        .expect("update active_model");
    index
        .conn
        .execute(
            "UPDATE embedding_config SET value = ?1 WHERE key = 'active_dim'",
            params![m.dim().to_string()],
        )
        .expect("update active_dim");
}

#[test]
fn validate_embedding_bytes_rejects_short_blob() {
    let err = validate_embedding_bytes(&[0u8; 7], 4).expect_err("must err");
    assert!(format!("{err}").contains("length mismatch"));
}

#[test]
fn validate_embedding_bytes_rejects_dim_mismatch() {
    let err = validate_embedding_bytes(&[0u8; 12], 4).expect_err("must err");
    assert!(format!("{err}").contains("length mismatch"));
}

#[test]
fn validate_embedding_bytes_accepts_exact_length() {
    let bytes = encode_embedding_bytes(&[1.5_f32, -0.25, 0.0, 7.5]);
    validate_embedding_bytes(&bytes, 4).expect("exact length");
}

#[test]
fn encode_then_decode_round_trips_float_values() {
    let v = [-1.0_f32, 0.0, 1.0, 3.0, 0.125];
    let bytes = encode_embedding_bytes(&v);
    assert_eq!(bytes.len(), v.len() * 4);
    let dot = dot_product_from_bytes(&v, &bytes);
    let expected: f32 = v.iter().map(|x| x * x).sum();
    assert!((dot - expected).abs() < 1e-5, "dot {dot} vs expected {expected}");
}

#[test]
fn dot_product_perfect_match_equals_one_for_unit_vectors() {
    let mut v = vec![1.0_f32; 4];
    // Normalize so squared norm == 1.
    let n = (v.iter().map(|x| x * x).sum::<f32>()).sqrt();
    for x in v.iter_mut() {
        *x /= n;
    }
    let bytes = encode_embedding_bytes(&v);
    let dot = dot_product_from_bytes(&v, &bytes);
    assert!(
        (dot - 1.0).abs() < 1e-5,
        "self-dot of unit vector should be 1.0, got {dot}"
    );
}

#[test]
fn search_vector_returns_closest_summary_first() {
    let index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(16, "mock-test-v1");

    insert_note(&index, "notes/a.md", "article", 100);
    insert_note(&index, "notes/b.md", "article", 100);
    insert_note(&index, "notes/c.md", "article", 100);

    upsert_summary(&index, &m, "notes/a.md", "temporal restate dbos durable execution", 100);
    upsert_summary(&index, &m, "notes/b.md", "react hooks effect tutorial", 100);
    upsert_summary(&index, &m, "notes/c.md", "kubernetes operator pattern", 100);

    let q = m.embed_one("durable execution temporal").expect("query");
    let hits = index
        .search_vector(&q, 3, None, false, None, None, &KindOffsets::default())
        .expect("search");
    assert_eq!(hits.len(), 3);
    // The exact match seed is the deterministic mock hash; we just need to
    // verify that the same string (notes/a.md's summary text starts with
    // "temporal restate" but the query is different) does not invariably
    // come first. With a deterministic mock, repeated queries are stable;
    // assert ordering is stable and distances are real f32.
    for h in &hits {
        assert!(h.distance.is_finite(), "non-finite distance for {}", h.note_path);
    }
    // The hits must be sorted ascending by distance.
    for w in hits.windows(2) {
        assert!(
            w[0].distance <= w[1].distance,
            "distances out of order: {:?}",
            hits.iter()
                .map(|h| (h.note_path.clone(), h.distance))
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn search_vector_ties_break_by_path_deterministically() {
    // Three notes share IDENTICAL summary text -> identical embeddings -> equal
    // distance to any query. Without a stable tiebreaker the order (and, via the
    // limit, the membership) falls back to random HashMap iteration and varies
    // run-to-run. Insert out of path order; the result must always be path-asc.
    let m = MockEmbedder::new(16, "mock-test-v1");
    let same = "identical summary text for tie test";
    for _ in 0..30 {
        let index = SearchIndex::open_memory().expect("open");
        // inserted c, a, b — deliberately not sorted
        for p in ["notes/c.md", "notes/a.md", "notes/b.md"] {
            insert_note(&index, p, "article", 100);
            upsert_summary(&index, &m, p, same, 100);
        }
        let q = m.embed_one("anything").expect("q");

        let all = index
            .search_vector(&q, 3, None, false, None, None, &KindOffsets::default())
            .expect("search");
        let paths: Vec<&str> = all.iter().map(|h| h.note_path.as_str()).collect();
        assert_eq!(
            paths,
            vec!["notes/a.md", "notes/b.md", "notes/c.md"],
            "tied distances must order by path asc"
        );

        let top2 = index
            .search_vector(&q, 2, None, false, None, None, &KindOffsets::default())
            .expect("search");
        let p2: Vec<&str> = top2.iter().map(|h| h.note_path.as_str()).collect();
        assert_eq!(
            p2,
            vec!["notes/a.md", "notes/b.md"],
            "tied membership at the limit must be stable"
        );
    }
}

#[test]
fn search_vector_respects_limit() {
    let index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(8, "mock-test-v1");
    for i in 0..5 {
        let path = format!("notes/{i}.md");
        insert_note(&index, &path, "article", 100);
        upsert_summary(&index, &m, &path, &format!("text {i}"), 100);
    }
    let q = m.embed_one("query").expect("q");
    let hits = index
        .search_vector(&q, 2, None, false, None, None, &KindOffsets::default())
        .expect("search");
    assert_eq!(hits.len(), 2);
}

#[test]
fn search_vector_filters_by_tags() {
    // `insert_note` writes the bare `notes` row directly (this module tests
    // below the `index_one` facet-sync seam), so the `note_tags` facet rows
    // `Filter::and_tags` reads have to be inserted here too.
    let index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(8, "mock-test-v1");
    insert_note(&index, "notes/privacy.md", "article", 100);
    insert_note(&index, "notes/other.md", "article", 100);
    index
        .conn
        .execute(
            "INSERT INTO note_tags (path, tag) VALUES (?1, ?2)",
            params!["notes/privacy.md", "privacy"],
        )
        .expect("insert note_tags");
    upsert_summary(&index, &m, "notes/privacy.md", "temporal", 100);
    upsert_summary(&index, &m, "notes/other.md", "temporal", 100);
    let q = m.embed_one("temporal").expect("q");

    let tags = vec!["privacy".to_string()];
    let hits = index
        .search_vector(&q, 10, Some(&tags), false, None, None, &KindOffsets::default())
        .expect("privacy");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].note_path, "notes/privacy.md");

    // The other direction: a different tag selects the other note, so the
    // filter is reading the facet and not just dropping untagged rows.
    index
        .conn
        .execute(
            "INSERT INTO note_tags (path, tag) VALUES (?1, ?2)",
            params!["notes/other.md", "cooking"],
        )
        .expect("insert note_tags");
    let tags = vec!["cooking".to_string()];
    let hits = index
        .search_vector(&q, 10, Some(&tags), false, None, None, &KindOffsets::default())
        .expect("cooking");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].note_path, "notes/other.md");

    // AND mode: only a note carrying every listed tag survives.
    index
        .conn
        .execute(
            "INSERT INTO note_tags (path, tag) VALUES (?1, ?2)",
            params!["notes/privacy.md", "cooking"],
        )
        .expect("insert note_tags");
    let both = vec!["privacy".to_string(), "cooking".to_string()];
    let hits = index
        .search_vector(&q, 10, Some(&both), true, None, None, &KindOffsets::default())
        .expect("tags_all");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].note_path, "notes/privacy.md");
    let hits = index
        .search_vector(&q, 10, Some(&both), false, None, None, &KindOffsets::default())
        .expect("tags any");
    assert_eq!(hits.len(), 2, "OR mode keeps both notes");
}

/// `note_type` and `status` each select exactly the matching note, in both
/// directions, so neither filter is dropped or inverted.
#[test]
fn search_vector_filters_by_note_type_and_status() {
    let index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(8, "mock-test-v1");
    insert_note(&index, "notes/article.md", "article", 100);
    insert_note(&index, "notes/video.md", "video", 100);
    for (path, status) in [("notes/article.md", "active"), ("notes/video.md", "archived")] {
        index
            .conn
            .execute("UPDATE notes SET status = ?1 WHERE path = ?2", params![status, path])
            .expect("set status");
    }
    upsert_summary(&index, &m, "notes/article.md", "temporal", 100);
    upsert_summary(&index, &m, "notes/video.md", "temporal", 100);
    let q = m.embed_one("temporal").expect("q");

    let paths = |note_type: Option<&str>, status: Option<&str>| -> Vec<String> {
        index
            .search_vector(&q, 10, None, false, note_type, status, &KindOffsets::default())
            .expect("search")
            .into_iter()
            .map(|h| h.note_path)
            .collect()
    };
    assert_eq!(paths(Some("article"), None), vec!["notes/article.md"]);
    assert_eq!(paths(Some("video"), None), vec!["notes/video.md"]);
    assert!(
        paths(Some("thread"), None).is_empty(),
        "an unmatched type selects nothing"
    );
    assert_eq!(paths(None, Some("active")), vec!["notes/article.md"]);
    assert_eq!(paths(None, Some("archived")), vec!["notes/video.md"]);
    assert!(
        paths(Some("article"), Some("archived")).is_empty(),
        "filters AND together"
    );
}

#[test]
fn search_vector_rejects_dim_mismatch_against_active_model() {
    let index = SearchIndex::open_memory().expect("open");
    // active_dim defaults to 384; pass a 16-dim query and expect a clean
    // error (not a panic).
    let q = vec![0.0_f32; 16];
    let err = index
        .search_vector(&q, 5, None, false, None, None, &KindOffsets::default())
        .expect_err("dim mismatch");
    assert!(format!("{err}").contains("does not match"));
}

#[test]
fn upsert_embedding_replaces_on_conflict() {
    let index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(8, "mock-test-v1");
    insert_note(&index, "notes/x.md", "article", 100);

    let v1 = m.embed_one("first").expect("v1");
    index
        .upsert_embedding(
            "notes/x.md",
            EmbeddingKind::Summary,
            0,
            "first",
            &v1,
            m.model_version(),
            100,
        )
        .expect("first upsert");

    let v2 = m.embed_one("second").expect("v2");
    index
        .upsert_embedding(
            "notes/x.md",
            EmbeddingKind::Summary,
            0,
            "second",
            &v2,
            m.model_version(),
            200,
        )
        .expect("second upsert");

    let (text, smod): (String, i64) = index
        .conn
        .query_row(
            "SELECT text, source_modified_at FROM note_embeddings \
             WHERE note_path = 'notes/x.md' AND kind = 'summary' AND chunk_index = 0",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read");
    assert_eq!(text, "second");
    assert_eq!(smod, 200);
}

#[test]
fn delete_embeddings_for_note_removes_all_rows() {
    let index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(8, "mock-test-v1");
    insert_note(&index, "notes/d.md", "article", 100);
    let v = m.embed_one("t").expect("v");
    index
        .upsert_embedding("notes/d.md", EmbeddingKind::Summary, 0, "t", &v, m.model_version(), 100)
        .expect("upsert");
    let before: i64 = index
        .conn
        .query_row(
            "SELECT COUNT(*) FROM note_embeddings WHERE note_path = 'notes/d.md'",
            [],
            |row| row.get(0),
        )
        .expect("c");
    assert_eq!(before, 1);

    index.delete_embeddings_for_note("notes/d.md").expect("delete");

    let after: i64 = index
        .conn
        .query_row(
            "SELECT COUNT(*) FROM note_embeddings WHERE note_path = 'notes/d.md'",
            [],
            |row| row.get(0),
        )
        .expect("c2");
    assert_eq!(after, 0);
}

#[test]
fn stale_embedding_targets_returns_unembedded_notes_for_summary() {
    let index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(8, "mock-test-v1");
    insert_note(&index, "notes/a.md", "article", 100);
    insert_note(&index, "notes/b.md", "article", 200);
    // b is embedded, a is not
    let v = m.embed_one("b").expect("v");
    index
        .upsert_embedding("notes/b.md", EmbeddingKind::Summary, 0, "b", &v, m.model_version(), 200)
        .expect("upsert");

    let targets = index
        .stale_embedding_targets(EmbeddingKind::Summary, m.model_version(), 100)
        .expect("targets");
    let paths: Vec<&str> = targets.iter().map(|t| t.note_path.as_str()).collect();
    assert!(paths.contains(&"notes/a.md"), "a must be returned: {paths:?}");
    assert!(!paths.contains(&"notes/b.md"), "b is up-to-date: {paths:?}");
}

#[test]
fn stale_embedding_targets_excludes_merge_tombstones() {
    // cortex association-sweep: a soft-retired tombstone carries a
    // non-empty `superseded_by`. It MUST NOT surface as an embedding target,
    // for any kind. Both notes here have a NON-EMPTY summary (insert_note sets
    // `summary`), so exclusion can only come from the `superseded_by` predicate,
    // not the incidental empty-summary filter - this is the bite: it proves the
    // skip is by-tombstone, not by-empty-note.
    let index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(8, "mock-test-v1");
    insert_note(&index, "notes/live.md", "session", 100);
    insert_note(&index, "notes/tomb.md", "session", 100);
    index
        .conn
        .execute(
            "UPDATE notes SET superseded_by = 'live' WHERE path = 'notes/tomb.md'",
            [],
        )
        .expect("mark tombstone");

    let targets = index
        .stale_embedding_targets(EmbeddingKind::Summary, m.model_version(), 100)
        .expect("targets");
    let paths: Vec<&str> = targets.iter().map(|t| t.note_path.as_str()).collect();
    assert!(paths.contains(&"notes/live.md"), "the live note is a target: {paths:?}");
    assert!(
        !paths.contains(&"notes/tomb.md"),
        "the tombstone is excluded despite a non-empty summary: {paths:?}"
    );
}

#[test]
fn stale_embedding_targets_carry_note_title() {
    // Cortex needs the title to prepend it to the summary before
    // embedding, so the target rows must surface `notes.title`.
    let index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(8, "mock-test-v1");
    insert_note(&index, "notes/a.md", "article", 100);
    let targets = index
        .stale_embedding_targets(EmbeddingKind::Summary, m.model_version(), 100)
        .expect("targets");
    let a = targets.iter().find(|t| t.note_path == "notes/a.md").expect("a present");
    assert_eq!(a.title, "T", "StaleTarget must carry notes.title");
}

#[test]
fn stale_embedding_targets_returns_modified_notes_for_summary() {
    let index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(8, "mock-test-v1");
    insert_note(&index, "notes/x.md", "article", 100);
    let v = m.embed_one("x").expect("v");
    index
        .upsert_embedding("notes/x.md", EmbeddingKind::Summary, 0, "x", &v, m.model_version(), 100)
        .expect("upsert");

    // Bump notes.modified_at to 300 (past source_modified_at 100).
    index
        .conn
        .execute("UPDATE notes SET modified_at = 300 WHERE path = 'notes/x.md'", [])
        .expect("bump");

    let targets = index
        .stale_embedding_targets(EmbeddingKind::Summary, m.model_version(), 100)
        .expect("targets");
    let paths: Vec<&str> = targets.iter().map(|t| t.note_path.as_str()).collect();
    assert!(paths.contains(&"notes/x.md"), "x must be flagged stale");
}

#[test]
fn stale_embedding_targets_transcript_kind_filters_by_note_type() {
    // Critical regression: a vault of 100 non-eligible notes + 1 VoiceNote
    // must produce 1 stale target for transcript-chunk (the VoiceNote only),
    // not 101. Without the note_type filter, every non-eligible note matches
    // `e.id IS NULL` forever.
    //
    // The filler is `github`/repo - the one URL kind that stays
    // transcript-free (article and youtube became eligible, so
    // they can no longer serve as the non-eligible sentinel).
    //
    // The schema enum string for VoiceNote is `audio` (see
    // `NoteType::Audio` in `vault::schema`); the design doc's conceptual
    // "voice-note" name never lands in the DB.
    let index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(8, "mock-test-v1");
    for i in 0..100 {
        insert_note(&index, &format!("notes/a{i}.md"), "github", 100);
    }
    insert_note(&index, "notes/v.md", "audio", 100);

    let targets = index
        .stale_embedding_targets(EmbeddingKind::TranscriptChunk, m.model_version(), 1000)
        .expect("targets");
    assert_eq!(targets.len(), 1, "only the voice-note (audio) must surface");
    assert_eq!(targets[0].note_path, "notes/v.md");
}

#[test]
fn stale_embedding_targets_transcript_kind_covers_all_transcript_eligible_kinds() {
    // Regression for the design-doc-vs-schema mismatch: the filter must
    // accept every kind in `NoteType::transcript_eligible()`. Hardcoded
    // string lists drift; this test would have caught the original
    // `'voice-note'/'idea'/'vocabulary'/'thread'` SQL that never matched
    // any real note.
    use crate::schema::NoteType;

    let index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(8, "mock-test-v1");
    let eligible = NoteType::transcript_eligible();
    for (i, t) in eligible.iter().enumerate() {
        insert_note(&index, &format!("notes/n{i}.md"), t.as_str(), 100);
    }
    // A non-eligible kind that must NOT surface. `github`/repo stays
    // transcript-free (deliberately), so
    // it is the sentinel here now that `article`/`youtube` ARE eligible.
    insert_note(&index, "notes/repo.md", "github", 100);

    let targets = index
        .stale_embedding_targets(EmbeddingKind::TranscriptChunk, m.model_version(), 1000)
        .expect("targets");
    assert_eq!(
        targets.len(),
        eligible.len(),
        "every transcript-eligible kind must surface and nothing else; got {} of {}",
        targets.len(),
        eligible.len()
    );
    let paths: std::collections::HashSet<&str> = targets.iter().map(|t| t.note_path.as_str()).collect();
    assert!(
        !paths.contains("notes/repo.md"),
        "github/repo (non-eligible) must not surface"
    );
}

// ---- examined sentinel (cortex-daemon-oscillation-loop) ----

#[test]
fn stale_transcript_targets_exclude_examined_until_modified_at_bumps() {
    // A transcript-eligible note marked "examined, nothing to embed"
    // must leave the stale set until its indexed modified_at advances past the
    // recorded watermark. This is the convergence guarantee that stops the
    // ~127-note transcript re-scan every daemon tick.
    let mut index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(8, "mock-test-v1");
    insert_note(&index, "notes/skip.md", "article", 100);
    insert_note(&index, "notes/live.md", "article", 100);

    // Before any sentinel: both notes are stale (neither embedded).
    let before = index
        .stale_embedding_targets(EmbeddingKind::TranscriptChunk, m.model_version(), 100)
        .expect("before");
    let bpaths: std::collections::HashSet<&str> = before.iter().map(|t| t.note_path.as_str()).collect();
    assert!(bpaths.contains("notes/skip.md") && bpaths.contains("notes/live.md"));

    // Mark skip.md examined at its current indexed modified_at (100).
    index
        .mark_nothing_to_embed_batch(
            EmbeddingKind::TranscriptChunk,
            m.model_version(),
            &[("notes/skip.md".to_string(), 100)],
        )
        .expect("mark examined");
    assert_eq!(
        index
            .examined_watermark("notes/skip.md", EmbeddingKind::TranscriptChunk, m.model_version())
            .expect("watermark"),
        Some(100),
    );

    // skip.md's sentinel is current (examined_at 100 >= modified_at 100) -> excluded.
    let after = index
        .stale_embedding_targets(EmbeddingKind::TranscriptChunk, m.model_version(), 100)
        .expect("after");
    let apaths: Vec<&str> = after.iter().map(|t| t.note_path.as_str()).collect();
    assert!(apaths.contains(&"notes/live.md"), "the unexamined note is still stale");
    assert!(
        !apaths.contains(&"notes/skip.md"),
        "an examined note must be excluded while its sentinel is current"
    );

    // Bump skip.md's indexed modified_at past the sentinel -> it re-qualifies.
    index
        .conn
        .execute("UPDATE notes SET modified_at = 300 WHERE path = 'notes/skip.md'", [])
        .expect("bump");
    let requal = index
        .stale_embedding_targets(EmbeddingKind::TranscriptChunk, m.model_version(), 100)
        .expect("requal");
    let rpaths: Vec<&str> = requal.iter().map(|t| t.note_path.as_str()).collect();
    assert!(
        rpaths.contains(&"notes/skip.md"),
        "bumping modified_at past examined_at re-qualifies the note for a fresh embed attempt"
    );
}

#[test]
fn search_vector_returns_no_row_for_examined_sentinel_note() {
    // Anti-poison guarantee: the sentinel lives in a side table, NOT a
    // note_embeddings row, so a note that was examined-and-skipped never
    // surfaces in vector search (no BLOB to score) and cannot dilute cosine
    // similarity.
    let mut index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(16, "mock-test-v1");
    index.set_active_embedding(m.model_version(), m.dim()).expect("set");

    // sentinel.md: examined (side-table row) but NO note_embeddings row.
    insert_note(&index, "notes/sentinel.md", "article", 100);
    index
        .mark_nothing_to_embed_batch(
            EmbeddingKind::TranscriptChunk,
            m.model_version(),
            &[("notes/sentinel.md".to_string(), 100)],
        )
        .expect("mark examined");

    // real.md: a genuine summary embedding so search has something to return.
    insert_note(&index, "notes/real.md", "article", 100);
    upsert_summary(&index, &m, "notes/real.md", "durable execution temporal", 100);

    let q = m.embed_one("durable execution").expect("q");
    let hits = index
        .search_vector(&q, 10, None, false, None, None, &KindOffsets::default())
        .expect("search");
    let paths: Vec<&str> = hits.iter().map(|h| h.note_path.as_str()).collect();
    assert!(paths.contains(&"notes/real.md"), "the embedded note must be found");
    assert!(
        !paths.contains(&"notes/sentinel.md"),
        "an examined-sentinel note must never surface in vector search"
    );
}

#[test]
fn mark_nothing_to_embed_batch_upsert_advances_watermark() {
    // Re-examining the same note is idempotent: the watermark advances to the
    // latest examined_at rather than erroring on the PK conflict.
    let mut index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(8, "mock-test-v1");
    insert_note(&index, "notes/a.md", "article", 100);

    index
        .mark_nothing_to_embed_batch(
            EmbeddingKind::TranscriptChunk,
            m.model_version(),
            &[("notes/a.md".into(), 100)],
        )
        .expect("first mark");
    index
        .mark_nothing_to_embed_batch(
            EmbeddingKind::TranscriptChunk,
            m.model_version(),
            &[("notes/a.md".into(), 250)],
        )
        .expect("second mark");

    assert_eq!(
        index
            .examined_watermark("notes/a.md", EmbeddingKind::TranscriptChunk, m.model_version())
            .expect("watermark"),
        Some(250),
        "re-examining upserts the watermark to the latest value"
    );
    // An empty batch is a no-op (no transaction, no error).
    index
        .mark_nothing_to_embed_batch(EmbeddingKind::TranscriptChunk, m.model_version(), &[])
        .expect("empty batch is a no-op");
}

#[test]
fn sentinelled_notes_lists_only_currently_excluded_rows_and_clear_requalifies() {
    let mut index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(8, "mock-test-v1");
    insert_note(&index, "notes/held.md", "video", 100);
    insert_note(&index, "notes/bumped.md", "video", 300);
    index
        .conn
        .execute("UPDATE notes SET trace = 'tr-held' WHERE path = 'notes/held.md'", [])
        .expect("trace");
    index
        .mark_nothing_to_embed_batch(
            EmbeddingKind::TranscriptChunk,
            m.model_version(),
            &[("notes/held.md".into(), 100), ("notes/bumped.md".into(), 200)],
        )
        .expect("mark");

    // bumped.md's note advanced past its watermark: not held, not listed.
    let held = index
        .sentinelled_notes(EmbeddingKind::TranscriptChunk, m.model_version())
        .expect("list");
    assert_eq!(
        held,
        vec![ExaminedNote {
            note_path: "notes/held.md".into(),
            note_type: "video".into(),
            trace: "tr-held".into(),
            examined_at: 100,
        }]
    );
    // Another kind or model sees nothing.
    assert!(
        index
            .sentinelled_notes(EmbeddingKind::Summary, m.model_version())
            .expect("other kind")
            .is_empty()
    );

    index
        .clear_embedding_examined_batch(
            EmbeddingKind::TranscriptChunk,
            m.model_version(),
            &["notes/held.md".into()],
        )
        .expect("clear");
    assert_eq!(
        index
            .examined_watermark("notes/held.md", EmbeddingKind::TranscriptChunk, m.model_version())
            .expect("watermark"),
        None
    );
    let stale = index
        .stale_embedding_targets(EmbeddingKind::TranscriptChunk, m.model_version(), 100)
        .expect("stale");
    assert!(
        stale.iter().any(|t| t.note_path == "notes/held.md"),
        "a cleared sentinel re-qualifies the note"
    );
    index
        .clear_embedding_examined_batch(EmbeddingKind::TranscriptChunk, m.model_version(), &[])
        .expect("empty clear is a no-op");
}

#[test]
fn rrf_fuses_two_rank_lists_correctly() {
    let bm25 = vec![
        "notes/a.md".to_string(),
        "notes/b.md".to_string(),
        "notes/c.md".to_string(),
    ];
    let vec = vec![
        "notes/b.md".to_string(),
        "notes/d.md".to_string(),
        "notes/a.md".to_string(),
    ];
    let fused = reciprocal_rank_fusion(&[&bm25, &vec], 60, 10);

    // a appears at rank 1 in bm25 and rank 3 in vec
    // b appears at rank 2 in bm25 and rank 1 in vec
    // c appears at rank 3 in bm25 only
    // d appears at rank 2 in vec only
    let score = |path: &str| {
        fused
            .iter()
            .find(|h| h.note_path == path)
            .map(|h| h.score)
            .expect("present")
    };
    let s_a = 1.0_f32 / (60.0 + 1.0) + 1.0 / (60.0 + 3.0);
    let s_b = 1.0_f32 / (60.0 + 2.0) + 1.0 / (60.0 + 1.0);
    let s_c = 1.0_f32 / (60.0 + 3.0);
    let s_d = 1.0_f32 / (60.0 + 2.0);
    assert!((score("notes/a.md") - s_a).abs() < 1e-6);
    assert!((score("notes/b.md") - s_b).abs() < 1e-6);
    assert!((score("notes/c.md") - s_c).abs() < 1e-6);
    assert!((score("notes/d.md") - s_d).abs() < 1e-6);

    // b has the highest score (top of both lists)
    assert_eq!(fused[0].note_path, "notes/b.md");
}

#[test]
fn rrf_respects_limit() {
    let bm25 = vec!["a".into(), "b".into(), "c".into(), "d".into()];
    let vec = vec!["c".into(), "d".into(), "e".into(), "f".into()];
    let fused = reciprocal_rank_fusion(&[&bm25, &vec], 60, 3);
    assert_eq!(fused.len(), 3);
}

#[test]
fn rrf_single_list_still_contributes() {
    let bm25 = vec!["a".into(), "b".into()];
    let vec: Vec<String> = vec![];
    let fused = reciprocal_rank_fusion(&[&bm25, &vec], 60, 10);
    assert_eq!(fused.len(), 2);
    // a (rank 1) must beat b (rank 2)
    assert_eq!(fused[0].note_path, "a");
    assert_eq!(fused[1].note_path, "b");
}

#[test]
fn rrf_empty_inputs_return_empty() {
    let empty: [&[String]; 0] = [];
    let fused = reciprocal_rank_fusion(&empty, 60, 5);
    assert!(fused.is_empty());
}

#[test]
fn rrf_ties_break_by_path_deterministically() {
    // Symmetric lists make "a" and "b" tie on score exactly. Without a stable
    // tiebreaker the order falls back to random HashMap iteration and varies
    // run-to-run; with it, the order is always path-ascending. Loop so the
    // per-HashMap random seed varies across iterations.
    let l1 = vec!["b".to_string(), "a".to_string()];
    let l2 = vec!["a".to_string(), "b".to_string()];
    for _ in 0..50 {
        let fused = reciprocal_rank_fusion(&[&l1, &l2], 60, 10);
        let paths: Vec<&str> = fused.iter().map(|h| h.note_path.as_str()).collect();
        assert_eq!(paths, vec!["a", "b"], "tied scores must order by path asc");
    }
}

#[test]
fn rrf_tie_at_limit_boundary_keeps_stable_membership() {
    // Three notes all tie on score (each rank-0 in its own list). With limit=2
    // the tiebreaker must deterministically keep the two lexicographically
    // smallest every run, not a random pair from HashMap iteration order.
    let l1 = vec!["a".to_string()];
    let l2 = vec!["b".to_string()];
    let l3 = vec!["c".to_string()];
    for _ in 0..50 {
        let fused = reciprocal_rank_fusion(&[&l1, &l2, &l3], 60, 2);
        let paths: Vec<&str> = fused.iter().map(|h| h.note_path.as_str()).collect();
        assert_eq!(paths, vec!["a", "b"], "tied membership at the limit must be stable");
    }
}

#[test]
fn active_embedding_model_reads_the_default_seed() {
    let index = SearchIndex::open_memory().expect("open");
    let m = index.active_embedding_model().expect("read");
    assert_eq!(m, "bge-small-en-v1.5");
    let d = index.active_embedding_dim().expect("dim");
    assert_eq!(d, 384);
}

#[test]
fn peek_active_model_reads_the_pin_without_migrating_or_creating() {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("oracle.db");
    assert_eq!(SearchIndex::peek_active_model(&path).expect("absent"), None);
    assert!(!path.exists(), "peek must not create the file");

    drop(SearchIndex::open(&path).expect("open"));
    assert_eq!(
        SearchIndex::peek_active_model(&path).expect("peek").as_deref(),
        Some("bge-small-en-v1.5")
    );
}

#[test]
fn peek_active_model_errors_on_a_file_that_is_not_a_search_db() {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("oracle.db");
    std::fs::write(&path, b"not sqlite").expect("write");
    assert!(SearchIndex::peek_active_model(&path).is_err());
}

// --- max-pool aggregation over summary + transcript-chunk -----

#[test]
fn search_vector_returns_one_row_per_note_when_chunks_exist() {
    let mut index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(16, "mock-maxpool");
    index.set_active_embedding(m.model_version(), m.dim()).expect("set");

    insert_note(&index, "notes/v.md", "audio", 100);

    // Seed a summary + 3 transcript chunks for the same note.
    upsert_summary(&index, &m, "notes/v.md", "summary text", 100);
    let chunk_pairs: Vec<(String, Vec<f32>)> = ["chunk one", "chunk two", "chunk three"]
        .iter()
        .map(|t| (t.to_string(), m.embed_one(t).expect("c")))
        .collect();
    index
        .swap_transcript_chunks("notes/v.md", &chunk_pairs, m.model_version(), 100)
        .expect("swap");

    let q = m.embed_one("query").expect("q");
    let hits = index
        .search_vector(&q, 10, None, false, None, None, &KindOffsets::default())
        .expect("search");
    // Even though 4 rows back this note (1 summary + 3 chunks), the
    // result must contain exactly one entry for it.
    let v_hits: Vec<&VectorHit> = hits.iter().filter(|h| h.note_path == "notes/v.md").collect();
    assert_eq!(
        v_hits.len(),
        1,
        "max-pool must return one row per note; got {}",
        v_hits.len()
    );
}

#[test]
fn search_vector_max_pool_picks_best_representation_min_distance() {
    let mut index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(16, "mock-maxpool");
    index.set_active_embedding(m.model_version(), m.dim()).expect("set");

    insert_note(&index, "notes/note.md", "audio", 100);

    // Summary text deliberately orthogonal; transcript chunk matches
    // the query verbatim.
    upsert_summary(&index, &m, "notes/note.md", "kubernetes operator pattern", 100);
    let query_text = "temporal durable execution restate";
    let q_vec = m.embed_one(query_text).expect("q");
    // Pre-compute the chunk vector independently so we can verify the
    // pool picks its distance, not the summary's.
    let chunk_vec = m.embed_one(query_text).expect("chunk equals query");
    index
        .swap_transcript_chunks(
            "notes/note.md",
            &[(query_text.to_string(), chunk_vec.clone())],
            m.model_version(),
            100,
        )
        .expect("swap");

    let hits = index
        .search_vector(&q_vec, 10, None, false, None, None, &KindOffsets::default())
        .expect("search");
    let h = hits
        .iter()
        .find(|h| h.note_path == "notes/note.md")
        .expect("note must be present");

    // The chunk_vec is the query_vec (same text through the
    // deterministic mock), so the dot product is 1.0 and distance is
    // 0.0. The summary's distance is much larger. Max-pool must pick
    // the chunk distance (the smaller one).
    assert!(
        h.distance < 1e-5,
        "max-pool must surface the matching chunk (distance ~= 0.0); got {}",
        h.distance
    );
}

/// A note with a summary and three chunks, and the embedder that made them.
fn chunked_note(summary: &str, chunks: [&str; 3]) -> (SearchIndex, MockEmbedder) {
    let mut index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(64, "mock-winner");
    index.set_active_embedding(m.model_version(), m.dim()).expect("set");
    insert_note(&index, "notes/v.md", "youtube", 100);
    upsert_summary(&index, &m, "notes/v.md", summary, 100);
    let rows = chunks.map(|t| (t.to_string(), m.embed_one(t).expect("embed")));
    index
        .swap_transcript_chunks("notes/v.md", &rows, m.model_version(), 100)
        .expect("swap");
    (index, m)
}

/// The hit names the row that won the note. At equal distance the summary
/// wins, then the lower chunk index.
#[test]
fn search_vector_names_the_row_that_won() {
    let (index, m) = chunked_note("alpha one", ["beta two", "gamma three", "gamma three"]);
    let winner = |query: &str| {
        let q = m.embed_one(query).expect("q");
        let hits = index
            .search_vector(&q, 10, None, false, None, None, &KindOffsets::default())
            .expect("search");
        let stored = vector_hash(&encode_embedding_bytes(&q));
        assert_eq!(hits[0].vector_hash, stored, "the winner's own vector: {query}");
        (hits[0].kind, hits[0].chunk_index)
    };
    assert_eq!(winner("alpha one"), (EmbeddingKind::Summary, 0));
    assert_eq!(winner("beta two"), (EmbeddingKind::TranscriptChunk, 0));
    assert_eq!(
        winner("gamma three"),
        (EmbeddingKind::TranscriptChunk, 1),
        "two equal chunks"
    );

    let (index, m) = chunked_note("same words", ["same words", "other", "else"]);
    let q = m.embed_one("same words").expect("q");
    let hits = index
        .search_vector(&q, 10, None, false, None, None, &KindOffsets::default())
        .expect("search");
    assert_eq!(hits[0].kind, EmbeddingKind::Summary, "a summary beats an equal chunk");
}

#[test]
fn row_text_is_the_named_row_of_the_active_model() {
    let (mut index, m) = chunked_note("alpha one", ["beta two", "gamma three", "delta four"]);
    let chunk = EmbeddingKind::TranscriptChunk;
    let hash = |text: &str| vector_hash(&encode_embedding_bytes(&m.embed_one(text).expect("embed")));
    let gamma = hash("gamma three");
    let row = |index: &SearchIndex, i: u32| index.embedding_row_text("notes/v.md", chunk, i, &gamma).expect("read");
    assert_eq!(row(&index, 1).as_deref(), Some("gamma three"));
    assert_eq!(row(&index, 9), None);
    assert_eq!(
        index.embedding_texts("notes/v.md", chunk).expect("texts"),
        ["beta two", "gamma three", "delta four"]
    );

    assert_eq!(row(&index, 0), None, "another row's vector");

    index.set_active_embedding("another-model", m.dim()).expect("set");
    assert_eq!(row(&index, 1), None, "a row of another model is not this model's text");
    assert!(index.embedding_texts("notes/v.md", chunk).expect("texts").is_empty());
}

#[test]
fn semantic_neighbors_ranks_by_cosine_and_honors_k_and_threshold() {
    let index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(16, "mock-knn-v1");
    insert_note(&index, "notes/seed.md", "article", 100);
    insert_note(&index, "notes/near.md", "article", 100);
    insert_note(&index, "notes/far.md", "article", 100);
    insert_note(&index, "notes/mid.md", "article", 100);

    // seed and near share text (cosine 1.0 under the deterministic mock);
    // far/mid get unrelated text.
    upsert_summary(&index, &m, "notes/seed.md", "durable execution temporal", 100);
    upsert_summary(&index, &m, "notes/near.md", "durable execution temporal", 100);
    upsert_summary(&index, &m, "notes/far.md", "completely unrelated banana", 100);
    upsert_summary(&index, &m, "notes/mid.md", "execution temporal somewhat", 100);

    // Threshold low enough to admit all, k large: seed itself excluded.
    let all = index.semantic_neighbors("notes/seed.md", 10, -1.0).expect("knn");
    assert!(all.iter().all(|(p, _)| p != "notes/seed.md"), "self excluded");
    // near is the top neighbor (identical vector -> cosine 1.0).
    assert_eq!(all[0].0, "notes/near.md");
    assert!((all[0].1 - 1.0).abs() < 1e-5);

    // k caps the count.
    let capped = index.semantic_neighbors("notes/seed.md", 1, -1.0).expect("knn");
    assert_eq!(capped.len(), 1);

    // A high threshold keeps only the identical neighbor.
    let strict = index.semantic_neighbors("notes/seed.md", 10, 0.99).expect("knn");
    assert_eq!(strict.len(), 1);
    assert_eq!(strict[0].0, "notes/near.md");
}

#[test]
fn semantic_neighbors_empty_when_note_has_no_embedding() {
    let index = SearchIndex::open_memory().expect("open");
    insert_note(&index, "notes/bare.md", "article", 100);
    let hits = index.semantic_neighbors("notes/bare.md", 10, 0.0).expect("knn");
    assert!(hits.is_empty(), "note with no summary embedding yields no neighbors");
}

#[test]
fn weighted_rrf_with_uniform_weights_equals_unweighted() {
    // The load-bearing equivalence: uniform weight 1.0 must reproduce the
    // historical unweighted fusion bit-for-bit (same order AND same scores).
    let bm25 = vec!["a".to_string(), "b".to_string(), "c".to_string()];
    let vec = vec!["b".to_string(), "d".to_string(), "a".to_string()];

    let unweighted = reciprocal_rank_fusion(&[&bm25, &vec], 60, 10);
    let weighted = reciprocal_rank_fusion_weighted(&[(&bm25[..], 1.0), (&vec[..], 1.0)], 60, 10);

    assert_eq!(unweighted.len(), weighted.len());
    for (u, w) in unweighted.iter().zip(weighted.iter()) {
        assert_eq!(u.note_path, w.note_path, "ordering must match");
        assert!((u.score - w.score).abs() < 1e-9, "score must match for {}", u.note_path);
    }
}

#[test]
fn weighted_rrf_zero_weight_contributes_nothing() {
    // A list weighted 0.0 is equivalent to not passing it at all: this is how
    // a retriever can be "enabled but demoted out of the result" (graph 0.0).
    let strong = ["a".to_string(), "b".to_string()];
    let muted = ["z".to_string(), "y".to_string()];

    let fused = reciprocal_rank_fusion_weighted(&[(&strong[..], 1.0), (&muted[..], 0.0)], 60, 10);
    let paths: Vec<&str> = fused.iter().map(|h| h.note_path.as_str()).collect();
    assert_eq!(paths, vec!["a", "b"], "zero-weighted list must not appear");
}

#[test]
fn weighted_rrf_higher_weight_dominates_ranking() {
    // vector outranks bm25 even when bm25 places a different note first,
    // because vector carries 3x the weight. This is the fusion-inversion fix:
    // the strong list dominates instead of being diluted by an equal-weight
    // weak list.
    let bm25 = ["weak-top".to_string(), "shared".to_string()];
    let vector = ["shared".to_string(), "strong-top".to_string()];

    let fused = reciprocal_rank_fusion_weighted(&[(&bm25[..], 0.3), (&vector[..], 1.0)], 60, 10);
    // "shared" is rank-2 in bm25 (0.3 weight) + rank-1 in vector (1.0 weight),
    // so it must lead. "strong-top" (vector rank-2, 1.0) must beat "weak-top"
    // (bm25 rank-1, only 0.3).
    assert_eq!(fused[0].note_path, "shared");
    let pos = |p: &str| fused.iter().position(|h| h.note_path == p).expect("present");
    assert!(pos("strong-top") < pos("weak-top"), "vector hit must outrank bm25 hit");
}

// ---- claim embeddings ----

#[test]
fn stale_claim_targets_selects_notes_with_claims_and_carries_claim_text() {
    let mut index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(8, "mock-claim-test");
    index
        .set_active_embedding(m.model_version(), m.dim())
        .expect("set model");

    // Note WITH claims -> candidate; the claim text rides in `summary`.
    index
        .insert_test_note_full("notes/withclaims.md", "article", "body", "summary", 100)
        .expect("note");
    index
        .set_test_claims("notes/withclaims.md", "claim one\nclaim two\nclaim three")
        .expect("claims");

    // Note WITHOUT claims -> excluded by the SQL filter.
    index
        .insert_test_note_full("notes/noclaims.md", "article", "body", "summary", 100)
        .expect("note");

    let targets = index
        .stale_embedding_targets(EmbeddingKind::Claim, m.model_version(), 10)
        .expect("targets");
    assert_eq!(targets.len(), 1, "only the note carrying claims is a candidate");
    assert_eq!(targets[0].note_path, "notes/withclaims.md");
    assert_eq!(
        targets[0].summary, "claim one\nclaim two\nclaim three",
        "the Claim arm carries notes.claims in the summary field (no file I/O)"
    );
}

#[test]
fn stale_claim_targets_skips_when_claim_row_current() {
    let mut index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(8, "mock-claim-test");
    index
        .set_active_embedding(m.model_version(), m.dim())
        .expect("set model");

    index
        .insert_test_note_full("notes/x.md", "article", "body", "summary", 100)
        .expect("note");
    index.set_test_claims("notes/x.md", "a claim").expect("claims");

    // Write a claim embedding whose source watermark matches the note's
    // modified_at -> not stale.
    let v = m.embed_one("a claim").expect("embed");
    index
        .upsert_embedding(
            "notes/x.md",
            EmbeddingKind::Claim,
            0,
            "a claim",
            &v,
            m.model_version(),
            100,
        )
        .expect("upsert claim");

    let targets = index
        .stale_embedding_targets(EmbeddingKind::Claim, m.model_version(), 10)
        .expect("targets");
    assert!(targets.is_empty(), "a current claim row must not re-appear as stale");
}

#[test]
fn drop_embedding_kind_removes_only_that_kind() {
    let mut index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(8, "mock-drop-test");
    index
        .set_active_embedding(m.model_version(), m.dim())
        .expect("set model");

    index
        .insert_test_note_full("notes/a.md", "article", "body", "summary", 100)
        .expect("note");
    let v = m.embed_one("t").expect("embed");
    index
        .upsert_embedding("notes/a.md", EmbeddingKind::Summary, 0, "s", &v, m.model_version(), 100)
        .expect("summary");
    index
        .upsert_embedding(
            "notes/a.md",
            EmbeddingKind::TranscriptChunk,
            0,
            "c",
            &v,
            m.model_version(),
            100,
        )
        .expect("transcript");
    index
        .upsert_embedding("notes/a.md", EmbeddingKind::Claim, 0, "cl", &v, m.model_version(), 100)
        .expect("claim");

    let dropped = index.drop_embedding_kind(EmbeddingKind::Claim).expect("drop");
    assert_eq!(dropped.rows, 1, "exactly the one claim row is deleted");
    assert_eq!(index.count_embeddings(Some(EmbeddingKind::Claim)).expect("count"), 0);
    assert_eq!(
        index.count_embeddings(Some(EmbeddingKind::Summary)).expect("count"),
        1,
        "summary rows are untouched"
    );
    assert_eq!(
        index
            .count_embeddings(Some(EmbeddingKind::TranscriptChunk))
            .expect("count"),
        1,
        "transcript rows are untouched"
    );
}

#[test]
fn semantic_neighbors_ignores_claim_rows() {
    // semantic_neighbors reads kind='summary' ONLY. A note that has a claim
    // row but no summary row must never surface as a neighbor.
    let mut index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(8, "mock-neighbor-test");
    index
        .set_active_embedding(m.model_version(), m.dim())
        .expect("set model");

    insert_note(&index, "notes/a.md", "article", 100);
    insert_note(&index, "notes/b.md", "article", 100);
    insert_note(&index, "notes/claimonly.md", "article", 100);

    let va = m.embed_one("shared topic").expect("embed");
    index
        .upsert_embedding(
            "notes/a.md",
            EmbeddingKind::Summary,
            0,
            "shared topic",
            &va,
            m.model_version(),
            100,
        )
        .expect("summary a");
    index
        .upsert_embedding(
            "notes/b.md",
            EmbeddingKind::Summary,
            0,
            "shared topic",
            &va,
            m.model_version(),
            100,
        )
        .expect("summary b");
    // claimonly has ONLY a claim row - with the same vector, so if the query
    // erroneously scanned claim rows it would surface as a top neighbor.
    index
        .upsert_embedding(
            "notes/claimonly.md",
            EmbeddingKind::Claim,
            0,
            "shared topic",
            &va,
            m.model_version(),
            100,
        )
        .expect("claim");

    let neighbors = index.semantic_neighbors("notes/a.md", 10, -1.0).expect("neighbors");
    let paths: Vec<&str> = neighbors.iter().map(|(p, _)| p.as_str()).collect();
    assert!(paths.contains(&"notes/b.md"), "the summary-bearing note is a neighbor");
    assert!(
        !paths.contains(&"notes/claimonly.md"),
        "a claim-only note must NOT appear (semantic_neighbors stays summary-only)"
    );
}

#[test]
fn cosine_between_returns_some_for_two_embedded_notes() {
    use std::path::Path;

    let index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(16, "mock-pairwise-v1");
    insert_note(&index, "notes/a.md", "session", 100);
    insert_note(&index, "notes/b.md", "session", 100);

    // Identical text -> deterministic mock embeds identically -> cosine ~1.0.
    upsert_summary(&index, &m, "notes/a.md", "durable execution temporal", 100);
    upsert_summary(&index, &m, "notes/b.md", "durable execution temporal", 100);

    let cosine = index
        .cosine_between(Path::new("notes/a.md"), Path::new("notes/b.md"))
        .expect("cosine_between")
        .expect("both notes are embedded");
    assert!(
        (cosine - 1.0).abs() < 1e-5,
        "identical summaries cosine to ~1.0, got {cosine}"
    );
}

#[test]
fn cosine_between_ignores_unrelated_notes_unlike_global_topk() {
    use std::path::Path;

    // The whole reason cosine_between exists: two notes can be a strong
    // pairwise match while OTHER unrelated notes in the vault would crowd
    // one of them out of a global top-k neighbor list. This test proves the
    // pairwise read is unaffected by how many unrelated notes exist.
    let index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(16, "mock-pairwise-v2");
    insert_note(&index, "notes/a.md", "session", 100);
    insert_note(&index, "notes/b.md", "session", 100);
    insert_note(&index, "notes/noise1.md", "article", 100);
    insert_note(&index, "notes/noise2.md", "article", 100);

    upsert_summary(&index, &m, "notes/a.md", "durable execution temporal", 100);
    upsert_summary(&index, &m, "notes/b.md", "durable execution temporal", 100);
    upsert_summary(&index, &m, "notes/noise1.md", "completely unrelated banana", 100);
    upsert_summary(&index, &m, "notes/noise2.md", "completely unrelated banana", 100);

    let cosine = index
        .cosine_between(Path::new("notes/a.md"), Path::new("notes/b.md"))
        .expect("cosine_between")
        .expect("both notes are embedded");
    assert!(
        (cosine - 1.0).abs() < 1e-5,
        "unrelated notes must not affect the pairwise result"
    );
}

#[test]
fn cosine_between_returns_none_when_either_note_unembedded() {
    use std::path::Path;

    let index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(16, "mock-pairwise-v3");
    insert_note(&index, "notes/embedded.md", "session", 100);
    insert_note(&index, "notes/bare.md", "session", 100);
    upsert_summary(&index, &m, "notes/embedded.md", "durable execution temporal", 100);

    let one_side = index
        .cosine_between(Path::new("notes/embedded.md"), Path::new("notes/bare.md"))
        .expect("cosine_between");
    assert!(one_side.is_none(), "one embedded + one bare note is uncomputable");

    let both_bare = index
        .cosine_between(Path::new("notes/bare.md"), Path::new("notes/bare.md"))
        .expect("cosine_between");
    assert!(
        both_bare.is_none(),
        "a note with no embedding at all is uncomputable even against itself"
    );
}

/// `strong` has an exact transcript-chunk match and an unrelated summary;
/// `weak` has a middling summary. Returns the ranked paths for the query.
fn offset_ranking(offsets: &KindOffsets) -> Vec<String> {
    let mut index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(16, "mock-offsets");
    index.set_active_embedding(m.model_version(), m.dim()).expect("set");
    insert_note(&index, "notes/strong.md", "audio", 100);
    insert_note(&index, "notes/weak.md", "article", 100);

    let query_text = "temporal durable execution restate";
    upsert_summary(&index, &m, "notes/strong.md", "kubernetes operator pattern", 100);
    upsert_summary(&index, &m, "notes/weak.md", "react hooks effect tutorial", 100);
    let chunk_vec = m.embed_one(query_text).expect("chunk vec");
    index
        .swap_transcript_chunks(
            "notes/strong.md",
            &[(query_text.to_string(), chunk_vec)],
            m.model_version(),
            100,
        )
        .expect("swap");

    let q = m.embed_one(query_text).expect("q");
    index
        .search_vector(&q, 10, None, false, None, None, offsets)
        .expect("search")
        .into_iter()
        .map(|h| h.note_path)
        .collect()
}

#[test]
fn kind_offset_on_transcript_chunks_demotes_chunk_won_notes() {
    let zero = offset_ranking(&KindOffsets::default());
    assert_eq!(zero, ["notes/strong.md", "notes/weak.md"], "the chunk wins at zero");

    let pushed = offset_ranking(&KindOffsets {
        transcript_chunk: 2.0,
        ..KindOffsets::default()
    });
    assert_eq!(
        pushed,
        ["notes/weak.md", "notes/strong.md"],
        "a large chunk offset lets the weak summary outrank the chunk-won note"
    );
}

#[test]
fn kind_offset_is_added_to_the_winning_rows_distance() {
    let mut index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(16, "mock-offsets-d");
    index.set_active_embedding(m.model_version(), m.dim()).expect("set");
    insert_note(&index, "notes/n.md", "audio", 100);
    upsert_summary(&index, &m, "notes/n.md", "kubernetes operator pattern", 100);
    let q = m.embed_one("kubernetes operator pattern").expect("q");

    let base = index
        .search_vector(&q, 1, None, false, None, None, &KindOffsets::default())
        .expect("s")[0]
        .distance;
    let moved = index
        .search_vector(
            &q,
            1,
            None,
            false,
            None,
            None,
            &KindOffsets {
                summary: 0.25,
                ..KindOffsets::default()
            },
        )
        .expect("s")[0]
        .distance;
    assert!((moved - base - 0.25).abs() < 1e-6, "base {base}, moved {moved}");
}

#[test]
fn kind_offsets_reject_non_finite_values() {
    let index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(16, "mock-offsets-nan");
    let q = m.embed_one("x").expect("q");
    let err = index
        .search_vector(
            &q,
            1,
            None,
            false,
            None,
            None,
            &KindOffsets {
                claim: f32::NAN,
                ..KindOffsets::default()
            },
        )
        .expect_err("NaN offset must fail loudly");
    assert!(err.to_string().contains("kind-offsets.claim"), "{err}");
}
