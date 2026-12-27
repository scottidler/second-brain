use super::*;
use std::io::Write;

fn write_tmp(yaml: &str) -> tempfile::NamedTempFile {
    let mut f = tempfile::NamedTempFile::new().expect("tmp");
    f.write_all(yaml.as_bytes()).expect("write");
    f
}

#[test]
fn loads_valid_query_set() {
    let f = write_tmp("queries:\n  - id: a\n    query: hello world\n    tags: [ai]\n  - id: b\n    query: another\n");
    let q = Queries::load(f.path()).expect("load");
    assert_eq!(q.queries.len(), 2);
    assert_eq!(q.queries[0].id, "a");
    assert_eq!(q.queries[0].tags.as_deref(), Some(&["ai".to_string()][..]));
    assert!(q.queries[1].tags.is_none());
}

#[test]
fn rejects_duplicate_ids() {
    let f = write_tmp("queries:\n  - id: dup\n    query: one\n  - id: dup\n    query: two\n");
    let err = Queries::load(f.path()).expect_err("must reject dup id");
    assert!(format!("{err}").contains("duplicate query id"));
}

#[test]
fn rejects_empty_query_set() {
    let f = write_tmp("queries: []\n");
    let err = Queries::load(f.path()).expect_err("must reject empty");
    assert!(format!("{err}").contains("no queries"));
}

#[test]
fn rejects_out_of_range_calibration_score() {
    let f = write_tmp("queries:\n  - id: a\n    query: q\n    calibration:\n      \"notes/x.md\": 5\n");
    let err = Queries::load(f.path()).expect_err("must reject >3");
    assert!(format!("{err}").contains("must be 0..3"));
}

#[test]
fn calibration_iterator_selects_only_labeled_queries() {
    let f = write_tmp(
        "queries:\n  - id: plain\n    query: q\n  - id: cal\n    query: q2\n    calibration:\n      \"notes/x.md\": 3\n",
    );
    let q = Queries::load(f.path()).expect("load");
    let cal: Vec<&str> = q.calibration().map(|e| e.id.as_str()).collect();
    assert_eq!(cal, vec!["cal"]);
}

/// A stratum tag is a label on the query, not a search filter.
#[test]
fn load_moves_stratum_tags_out_of_the_search_filter() {
    let f = write_tmp(
        "queries:\n  - id: both\n    query: q\n    tags: [ai, stratum-session]\n  - id: only\n    query: q2\n    tags: [stratum-article, stratum-session]\n  - id: none\n    query: q3\n",
    );
    let q = Queries::load(f.path()).expect("load");
    assert_eq!(q.queries[0].tags.as_deref(), Some(&["ai".to_string()][..]));
    assert!(q.queries[0].strata.contains("session"));
    assert_eq!(q.queries[1].tags, None, "no filter is left");
    assert_eq!(q.queries[1].strata.len(), 2);
    assert!(q.queries[2].strata.is_empty());
    assert_eq!(q.strata().into_iter().collect::<Vec<_>>(), ["article", "session"]);
}

#[test]
fn rejects_a_stratum_that_names_no_note_type() {
    for tag in ["stratum-sesion", "stratum-Session", "stratum-"] {
        let f = write_tmp(&format!("queries:\n  - id: typo\n    query: q\n    tags: [{tag}]\n"));
        let err = format!("{:#}", Queries::load(f.path()).expect_err("must reject"));
        assert!(err.contains("query typo") && err.contains(tag), "{err}");
    }
}

#[test]
fn loads_the_miner_labels_and_defaults_them_when_absent() {
    let f = write_tmp(
        "queries:\n  - id: a\n    query: q\n    reads: [x.md, y.md, x.md]\n  - id: b\n    query: q2\n    zero-hit: true\n  - id: c\n    query: q3\n",
    );
    let q = Queries::load(f.path()).expect("load").queries;
    let labels: Vec<_> = q.iter().map(|q| (q.reads.len(), q.zero_hit)).collect();
    assert_eq!(labels, [(2, false), (0, true), (0, false)]);
}
