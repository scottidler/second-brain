use super::*;
use crate::search::Edge;

const REPO: &str = "acme/widgets";

fn edge(src: &str, dst: &str, kind: &str, weight: f32) -> Edge {
    Edge {
        src: src.to_string(),
        dst: dst.to_string(),
        kind: kind.to_string(),
        weight,
        predicate: String::new(),
        src_note: String::new(),
    }
}

/// Session notes `(path, repo, date)` with a summary, all in `REPO` unless said.
fn index(notes: &[(&str, &str, &str)], edges: &[Edge]) -> SearchIndex {
    let mut db = SearchIndex::open_memory().expect("open");
    for (path, repo, date) in notes {
        db.insert_test_session(path, repo, date, "a summary", "a claim")
            .expect("note");
    }
    db.insert_edges(edges).expect("edges");
    db
}

fn pair_paths(db: &SearchIndex) -> Vec<(String, String)> {
    db.outdated_pairs(0.85)
        .expect("pairs")
        .into_iter()
        .map(|p| (p.older.path, p.newer.path))
        .collect()
}

fn owned(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

#[test]
fn a_pair_is_one_near_edge_in_either_direction_and_the_later_date_is_newer() {
    let db = index(
        &[
            ("a", REPO, "2026-01-01"),
            ("b", REPO, "2026-01-02"),
            ("c", REPO, "2026-01-03"),
        ],
        &[
            edge("a", "b", "semantic", 0.9),
            edge("b", "a", "semantic", 0.9),
            // Only the newer note points at the older one.
            edge("c", "a", "semantic", 0.85),
            edge("b", "c", "semantic", 0.84),
        ],
    );
    assert_eq!(pair_paths(&db), owned(&[("a", "b"), ("a", "c")]));
}

#[test]
fn an_empty_or_equal_date_is_never_a_pair() {
    let db = index(
        &[("a", REPO, ""), ("b", REPO, "2026-01-02"), ("c", REPO, "2026-01-02")],
        &[edge("a", "b", "semantic", 0.9), edge("b", "c", "semantic", 0.9)],
    );
    assert_eq!(pair_paths(&db), owned(&[]));
}

#[test]
fn only_live_sessions_of_one_repo_with_text_and_a_semantic_edge_pair_up() {
    let notes = [
        ("a", REPO, "2026-01-01"),
        ("other-repo", "acme/gears", "2026-01-02"),
        ("tombstone", REPO, "2026-01-02"),
        ("tagged", REPO, "2026-01-02"),
        ("live", REPO, "2026-01-02"),
    ];
    let mut db = index(
        &notes,
        &[
            edge("a", "other-repo", "semantic", 0.9),
            edge("a", "tombstone", "semantic", 0.9),
            edge("a", "tagged", "shared-tag", 0.9),
            edge("a", "live", "semantic", 0.9),
        ],
    );
    db.set_test_superseded_by("tombstone", "live").expect("tombstone");
    db.insert_test_session("no-repo-1", "", "2026-01-01", "s", "")
        .expect("note");
    db.insert_test_session("no-repo-2", "", "2026-01-02", "s", "")
        .expect("note");
    db.insert_test_session("no-text", REPO, "2026-01-02", "", "")
        .expect("note");
    db.insert_test_note_row("article", "article", 100).expect("note");
    db.insert_edges(&[
        edge("no-repo-1", "no-repo-2", "semantic", 0.9),
        edge("a", "no-text", "semantic", 0.9),
        edge("a", "article", "semantic", 0.9),
    ])
    .expect("edges");
    assert_eq!(pair_paths(&db), owned(&[("a", "live")]));
}

#[test]
fn a_label_is_keyed_on_pair_model_and_pattern_and_the_first_one_stays() {
    let db = SearchIndex::open_memory().expect("open");
    let key = JudgmentKey {
        pair_hash: "h",
        judge_model: "m",
        pattern_version: "v1",
    };
    assert_eq!(db.outdated_label(key).expect("read"), None);
    db.put_outdated_label(key, OutdatedLabel::Current, 1).expect("put");
    db.put_outdated_label(key, OutdatedLabel::Outdated, 2).expect("put");
    assert_eq!(db.outdated_label(key).expect("read"), Some(OutdatedLabel::Current));
    for other in [
        JudgmentKey { pair_hash: "x", ..key },
        JudgmentKey {
            judge_model: "x",
            ..key
        },
        JudgmentKey {
            pattern_version: "x",
            ..key
        },
    ] {
        assert_eq!(db.outdated_label(other).expect("read"), None, "{other:?}");
    }
}

#[test]
fn an_unknown_label_is_an_error() {
    assert!("Outdated.".parse::<OutdatedLabel>().is_err());
    for label in OutdatedLabel::ALL {
        assert_eq!(label.as_str().parse::<OutdatedLabel>().expect("parse"), label);
    }
}

fn row(path: &str, by: &str) -> NoteOutdated {
    NoteOutdated {
        path: path.to_string(),
        outdated_by: by.to_string(),
    }
}

#[test]
fn replacing_swaps_every_row_and_skips_a_note_that_left_the_index() {
    let mut db = index(
        &[
            ("a", REPO, "2026-01-01"),
            ("b", REPO, "2026-01-02"),
            ("c", REPO, "2026-01-03"),
        ],
        &[],
    );
    assert_eq!(db.replace_note_outdated(&[row("a", "b")]).expect("write"), 1);
    let next = [row("a", "gone"), row("b", "c"), row("gone", "c")];
    assert_eq!(db.replace_note_outdated(&next).expect("write"), 1);
    assert_eq!(db.test_note_outdated().expect("read"), [row("b", "c")]);

    let among = db.outdated_among(&["a".into(), "b".into()]).expect("read");
    assert_eq!(among, HashMap::from([("b".to_string(), "c".to_string())]));
    assert!(db.outdated_among(&[]).expect("no paths").is_empty());
}

#[test]
fn clearing_drops_the_flags_and_keeps_the_judgments() {
    let mut db = index(&[("a", REPO, "2026-01-01"), ("b", REPO, "2026-01-02")], &[]);
    let key = JudgmentKey {
        pair_hash: "h",
        judge_model: "m",
        pattern_version: "v1",
    };
    db.put_outdated_label(key, OutdatedLabel::Outdated, 1).expect("put");
    db.replace_note_outdated(&[row("a", "b")]).expect("write");
    assert_eq!(db.clear_note_outdated().expect("clear"), 1);
    assert!(db.test_note_outdated().expect("read").is_empty());
    assert_eq!(db.outdated_label(key).expect("read"), Some(OutdatedLabel::Outdated));
}

/// Another connection can change neither the judgments nor the flags between
/// the read the flags derive from and the swap that publishes them.
#[test]
fn no_other_connection_writes_between_the_derivation_and_the_swap() {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("oracle.db");
    let mut db = SearchIndex::open(&path).expect("open");
    for (note, date) in [("a", "2026-01-01"), ("b", "2026-01-02")] {
        db.insert_test_session(note, REPO, date, "a summary", "").expect("note");
    }
    db.replace_note_outdated(&[row("a", "b")]).expect("flags");
    let other = SearchIndex::open(&path).expect("open");
    other.conn.busy_timeout(std::time::Duration::ZERO).expect("no wait");
    let key = JudgmentKey {
        pair_hash: "h",
        judge_model: "m",
        pattern_version: "v1",
    };

    let written = db
        .publish_note_outdated(|index| {
            assert_eq!(index.outdated_label(key)?, None);
            assert!(other.put_outdated_label(key, OutdatedLabel::Current, 1).is_err());
            assert!(other.clear_note_outdated().is_err());
            Ok(vec![row("a", "b")])
        })
        .expect("publish");
    assert_eq!(written, 1);
    assert_eq!(other.clear_note_outdated().expect("clear"), 1, "the lock is released");
}

#[test]
fn a_derivation_that_fails_leaves_the_flags_alone() {
    let mut db = index(&[("a", REPO, "2026-01-01"), ("b", REPO, "2026-01-02")], &[]);
    db.replace_note_outdated(&[row("a", "b")]).expect("flags");
    assert!(db.publish_note_outdated(|_| Err(eyre!("no labels"))).is_err());
    assert_eq!(db.test_note_outdated().expect("read"), [row("a", "b")]);
    assert_eq!(db.clear_note_outdated().expect("no transaction is left open"), 1);
}
