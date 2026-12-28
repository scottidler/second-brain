//! `retrieval.outdated`: a session note a later one replaced.

use super::*;
use vault::search::NoteOutdated;

const OLD: &str = "notes/old.md";
const MID: &str = "notes/mid.md";
const NEW: &str = "notes/new.md";
const QUERY: &str = "zebra";

fn flag(path: &str, by: &str) -> NoteOutdated {
    NoteOutdated {
        path: path.to_string(),
        outdated_by: by.to_string(),
    }
}

/// Three sessions that all match the query, best first: OLD, MID, NEW.
fn index(flags: &[NoteOutdated]) -> SearchIndex {
    let mut db = SearchIndex::open_memory().expect("db");
    for (path, date, summary) in [
        (OLD, "2026-01-01", "zebra zebra zebra zebra"),
        (MID, "2026-01-02", "zebra zebra crossing"),
        (NEW, "2026-01-03", "zebra crossing paint and some more words here"),
    ] {
        db.insert_test_session(path, "acme/widgets", date, summary, "")
            .expect("note");
    }
    db.insert_test_note_row("notes/elsewhere.md", "session", 100)
        .expect("note");
    db.replace_note_outdated(flags).expect("flags");
    db
}

fn retrieval(enabled: bool) -> RetrievalConfig {
    let mut cfg = bm25_only_retrieval(1.0);
    cfg.outdated.enabled = enabled;
    cfg
}

/// The result paths, and the kept rows' `outdated_by`, sorted.
fn search(db: SearchIndex, cfg: RetrievalConfig, limit: u32) -> (Vec<String>, Vec<(String, String)>) {
    let server = limit_server(db, cfg);
    let handle = server.db_handle();
    let guard = handle.lock().expect("lock");
    let run = server
        .run_configured_pipeline_traced(&guard, QUERY, None, false, None, None, limit)
        .expect("pipeline");
    let mut marked: Vec<_> = run.outdated_by.into_iter().collect();
    marked.sort();
    (run.rows.into_iter().map(|r| r.path).collect(), marked)
}

#[test]
fn a_flagged_note_leaves_only_when_its_replacement_is_a_candidate() {
    let (paths, marked) = search(index(&[flag(OLD, NEW)]), retrieval(true), 10);
    assert_eq!(paths, [MID, NEW]);
    assert!(marked.is_empty(), "the flagged note is gone: {marked:?}");

    let elsewhere = "notes/elsewhere.md";
    let (paths, marked) = search(index(&[flag(OLD, elsewhere)]), retrieval(true), 10);
    assert_eq!(paths, [OLD, MID, NEW], "the replacement does not match the query");
    assert_eq!(marked, [(OLD.to_string(), elsewhere.to_string())]);
}

/// The candidate list decides, not the page: NEW is past the limit.
#[test]
fn a_replacement_below_the_limit_still_counts_as_a_candidate() {
    let (paths, _) = search(index(&[flag(OLD, NEW)]), retrieval(true), 1);
    assert_eq!(paths, [MID]);
}

#[test]
fn in_a_chain_only_the_last_note_present_stays() {
    let (paths, marked) = search(index(&[flag(OLD, MID), flag(MID, NEW)]), retrieval(true), 10);
    assert_eq!(paths, [NEW]);
    assert!(marked.is_empty());
}

#[test]
fn off_by_default_and_then_flags_change_nothing() {
    assert!(!RetrievalConfig::default().outdated.enabled);
    let (paths, marked) = search(index(&[flag(OLD, NEW), flag(MID, NEW)]), retrieval(false), 10);
    assert_eq!(paths, [OLD, MID, NEW]);
    assert!(marked.is_empty());
}

/// A stub replacement is excluded, so the older note is all there is.
#[test]
fn an_excluded_replacement_does_not_cost_the_older_note() {
    let mut cfg = retrieval(true);
    // NEW's body is "body"; the note that stays needs a longer one.
    cfg.exclude.min_body_chars = 10;
    let mut db = SearchIndex::open_memory().expect("db");
    seed(&db, OLD, "zebra zebra zebra zebra");
    db.insert_test_session(NEW, "acme/widgets", "2026-01-03", "zebra crossing", "")
        .expect("note");
    db.replace_note_outdated(&[flag(OLD, NEW)]).expect("flags");
    let (paths, marked) = search(db, cfg, 10);
    assert_eq!(paths, [OLD]);
    assert_eq!(marked, [(OLD.to_string(), NEW.to_string())]);
}

#[tokio::test]
async fn a_result_whose_replacement_is_absent_names_it() {
    let server = limit_server(index(&[flag(OLD, "notes/elsewhere.md")]), retrieval(true));
    let result = server
        .dispatch("knowledge_search", serde_json::json!({"query": QUERY}))
        .await
        .expect("dispatch");
    let text = &result.content[0].as_text().expect("text").text;
    let v: serde_json::Value = serde_json::from_str(text).expect("json");
    assert_eq!(v["results"][0]["path"], OLD);
    assert_eq!(v["results"][0]["outdated-by"], "notes/elsewhere.md");
    assert!(v["results"][1].get("outdated-by").is_none(), "MID is not flagged: {v}");
}
