use std::sync::Arc;

use super::*;

fn log_at(path: &Path, retention_days: u32) -> ServeLog {
    let config = ServeLogConfig {
        enabled: true,
        retention_days,
    };
    ServeLog::from_config(&config, path.to_path_buf()).expect("enabled")
}

fn search<'a>(client: &'a str, query: &'a str, paths: &'a [String], score: Option<f32>) -> Search<'a> {
    Search {
        client,
        meta: None,
        query,
        mode: "configured",
        filters: None,
        k: 10,
        paths,
        rerank_ran: score.is_some(),
        rerank_top_score: score,
        latency: Duration::from_millis(42),
    }
}

fn read<'a>(client: &'a str, path: &'a str) -> Read<'a> {
    Read {
        client,
        meta: None,
        path,
    }
}

fn paths(list: &[&str]) -> Vec<String> {
    list.iter().map(|p| p.to_string()).collect()
}

fn at(minute: u32) -> DateTime<Utc> {
    format!("2026-12-27T10:{minute:02}:00Z").parse().expect("time")
}

fn mode_of(path: &Path) -> u32 {
    std::fs::metadata(path).expect("metadata").permissions().mode() & 0o777
}

#[test]
fn a_search_and_a_read_round_trip_through_the_report() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("sb/oracle/serve-log.db");
    let log = log_at(&path, 0);
    let results = paths(&["notes/b.md", "notes/a.md"]);
    log.append_search(&Search {
        meta: Some(r#"{"progressToken":2}"#),
        filters: Some(r#"{"note_type":"session"}"#),
        ..search("claude-code", "zebra", &results, Some(0.75))
    })
    .expect("search");
    log.append_read(&read("claude-code", "notes/a.md")).expect("read");

    let report = report(&path, None, false).expect("report");
    assert_eq!(report.count, 1);
    let s = &report.searches[0];
    assert_eq!((s.client.as_str(), s.query.as_str()), ("claude-code", "zebra"));
    assert_eq!((s.mode.as_str(), s.k, s.result_count), ("configured", 10, 2));
    assert_eq!((s.rerank_ran, s.rerank_top_score), (true, Some(0.75)));
    assert_eq!(s.latency_ms, 42.0);
    assert_eq!(s.pid, std::process::id());
    assert_eq!(s.meta, Some(serde_json::json!({"progressToken": 2})));
    assert_eq!(s.filters, Some(serde_json::json!({"note_type": "session"})));
    assert_eq!(s.results, results, "rank order, not path order");
    assert_eq!(s.gap, None);
    let reads = report.reads.expect("reads");
    assert_eq!(reads.len(), 1);
    assert_eq!(reads[0].path, "notes/a.md");
}

#[test]
fn a_disabled_log_is_none() {
    let config = ServeLogConfig {
        enabled: false,
        retention_days: 0,
    };
    assert!(ServeLog::from_config(&config, PathBuf::from("/nonexistent/x.db")).is_none());
}

#[test]
fn the_database_and_its_side_files_are_private() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("serve-log.db");
    let log = log_at(&path, 0);
    log.append_read(&read("cli", "notes/a.md")).expect("read");
    for suffix in ["", "-wal", "-shm"] {
        assert_eq!(mode_of(&with_suffix(&path, suffix)), 0o600, "{suffix:?}");
    }
}

#[test]
fn an_existing_readable_file_is_made_private_on_open() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("serve-log.db");
    let first = log_at(&path, 0);
    first.append_read(&read("cli", "notes/a.md")).expect("read");
    for suffix in ["", "-wal", "-shm"] {
        std::fs::set_permissions(with_suffix(&path, suffix), Permissions::from_mode(0o644)).expect("chmod");
    }
    log_at(&path, 0).append_read(&read("cli", "notes/b.md")).expect("read");
    for suffix in ["", "-wal", "-shm"] {
        assert_eq!(mode_of(&with_suffix(&path, suffix)), 0o600, "{suffix:?}");
    }
}

/// Separate `ServeLog`s have separate connections, as separate serve processes
/// do, and all of them race the first open.
#[test]
fn concurrent_writers_lose_no_rows() {
    const WRITERS: usize = 8;
    const ROWS: usize = 50;
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("serve-log.db");
    let start = Arc::new(std::sync::Barrier::new(WRITERS));
    let writers: Vec<_> = (0..WRITERS)
        .map(|_| {
            let (log, start) = (log_at(&path, 0), Arc::clone(&start));
            std::thread::spawn(move || {
                let results = paths(&["notes/a.md", "notes/b.md"]);
                start.wait();
                for _ in 0..ROWS {
                    log.append_search(&search("claude-code", "q", &results, None))
                        .expect("search");
                    log.append_read(&read("claude-code", "notes/a.md")).expect("read");
                }
            })
        })
        .collect();
    for writer in writers {
        writer.join().expect("writer");
    }
    let report = report(&path, None, false).expect("report");
    assert_eq!(report.searches.len(), WRITERS * ROWS);
    assert!(report.searches.iter().all(|s| s.results.len() == 2));
    assert_eq!(report.reads.expect("reads").len(), WRITERS * ROWS);
}

#[test]
fn a_failed_open_is_an_error_and_the_next_append_tries_again() {
    let dir = tempfile::tempdir().expect("tempdir");
    let parent = dir.path().join("oracle");
    std::fs::write(&parent, "a file where the directory should be").expect("block");
    let path = parent.join("serve-log.db");
    let log = log_at(&path, 0);
    let err = log.append_read(&read("cli", "notes/a.md")).expect_err("blocked");
    assert!(err.to_string().contains("creating"), "{err:#}");

    std::fs::remove_file(&parent).expect("unblock");
    log.append_read(&read("cli", "notes/b.md")).expect("second try");
    let reads = report(&path, None, false).expect("report").reads.expect("reads");
    assert_eq!(reads.len(), 1);
}

/// Two rows in 2020 and one now, then a reopen under `retention_days`.
/// Returns (searches, results, reads) left.
fn left_after_sweep(retention_days: u32) -> (i64, i64, i64) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("serve-log.db");
    let results = paths(&["notes/a.md"]);
    let old: DateTime<Utc> = "2020-01-01T00:00:00Z".parse().expect("time");
    let mut conn = open(&path, 0).expect("open");
    for ts in [old, Utc::now()] {
        insert_search(&mut conn, ts, 1, &search("claude-code", "q", &results, None)).expect("search");
        insert_read(&mut conn, ts, 1, &read("claude-code", "notes/a.md")).expect("read");
    }
    drop(conn);
    let conn = open(&path, retention_days).expect("reopen");
    let count = |table: &str| {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| row.get(0))
            .expect("count")
    };
    (count("searches"), count("search_results"), count("reads"))
}

#[test]
fn retention_sweeps_old_rows_and_their_results() {
    assert_eq!(left_after_sweep(30), (1, 1, 1));
}

#[test]
fn retention_zero_keeps_every_row() {
    assert_eq!(left_after_sweep(0), (2, 2, 2));
}

#[test]
fn a_retention_longer_than_the_calendar_keeps_every_row() {
    assert_eq!(left_after_sweep(u32::MAX), (2, 2, 2));
}

#[test]
fn a_missing_log_is_an_error_and_is_not_created() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("serve-log.db");
    let err = report(&path, None, false).expect_err("missing");
    assert!(
        err.to_string()
            .starts_with(&format!("no serve log at {}", path.display())),
        "{err}"
    );
    assert!(!path.exists());
}

/// Minute, pid, client, query, returned paths, rerank top score.
type SearchFixture<'a> = (u32, u32, &'a str, &'a str, &'a [&'a str], Option<f32>);
/// Minute, pid, path.
type ReadFixture<'a> = (u32, u32, &'a str);

fn log_with(searches: &[SearchFixture<'_>], reads: &[ReadFixture<'_>]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("serve-log.db");
    let mut conn = open(&path, 0).expect("open");
    for (minute, pid, client, query, results, score) in searches {
        let results = paths(results);
        insert_search(&mut conn, at(*minute), *pid, &search(client, query, &results, *score)).expect("search");
    }
    for (minute, pid, note) in reads {
        insert_read(&mut conn, at(*minute), *pid, &read("claude-code", note)).expect("read");
    }
    (dir, path)
}

fn gaps(path: &Path, since: Option<DateTime<Utc>>) -> Vec<(String, GapReason)> {
    let report = report(path, since, true).expect("report");
    assert_eq!(report.count, report.searches.len());
    assert!(report.reads.is_none(), "a gap report lists no reads");
    let mut gaps: Vec<_> = report
        .searches
        .into_iter()
        .map(|s| (s.query, s.gap.expect("a gap has a reason")))
        .collect();
    gaps.sort_by(|a, b| a.0.cmp(&b.0));
    gaps
}

#[test]
fn since_is_inclusive_and_rows_come_newest_first() {
    let (_dir, path) = log_with(
        &[
            (1, 1, "claude-code", "one", &["a"], None),
            (2, 1, "claude-code", "two", &["a"], None),
            (3, 1, "claude-code", "three", &["a"], None),
        ],
        &[(1, 1, "a"), (2, 1, "a")],
    );
    let report = report(&path, Some(at(2)), false).expect("report");
    let queries: Vec<&str> = report.searches.iter().map(|s| s.query.as_str()).collect();
    assert_eq!(queries, ["three", "two"]);
    assert_eq!(report.reads.expect("reads").len(), 1);
    assert_eq!(report.since.as_deref(), Some("2026-12-27T10:02:00.000Z"));
}

#[test]
fn a_zero_result_search_is_a_gap_unless_the_cli_made_it() {
    let (_dir, path) = log_with(
        &[
            (1, 1, "claude-code", "mcp-empty", &[], None),
            (2, 2, CLI_CLIENT, "cli-empty", &[], None),
            (3, 1, "claude-code", "answered-without-rerank", &["a"], None),
        ],
        &[],
    );
    assert_eq!(gaps(&path, None), [("mcp-empty".to_string(), GapReason::ZeroResults)]);
}

/// Twenty reranked searches: the decile is the lowest two.
#[test]
fn only_the_lowest_decile_of_top_scores_is_a_gap() {
    let queries: Vec<String> = (0..20).map(|i| format!("q{i:02}")).collect();
    let searches: Vec<_> = queries
        .iter()
        .enumerate()
        .map(|(i, q)| (i as u32, 1, "claude-code", q.as_str(), &["a"][..], Some(i as f32)))
        .collect();
    let (_dir, path) = log_with(&searches, &[]);
    assert_eq!(
        gaps(&path, None),
        [
            ("q00".to_string(), GapReason::LowScoreUnread),
            ("q01".to_string(), GapReason::LowScoreUnread)
        ]
    );
    assert_eq!(
        report(&path, None, true).expect("report").lowest_decile_score,
        Some(1.0)
    );
    // The decile belongs to the window: from q10 on, it is q10 alone.
    assert_eq!(
        gaps(&path, Some(at(10))),
        [("q10".to_string(), GapReason::LowScoreUnread)]
    );
}

/// A `sb oracle call` probe is never listed, and its score does not take a
/// slot in the decile.
#[test]
fn a_cli_search_neither_is_a_gap_nor_moves_the_decile() {
    let (_dir, path) = log_with(
        &[
            (1, 2, CLI_CLIENT, "probe", &["a"], Some(-9.0)),
            (2, 1, "claude-code", "real", &["a"], Some(1.0)),
        ],
        &[],
    );
    assert_eq!(gaps(&path, None), [("real".to_string(), GapReason::LowScoreUnread)]);
}

/// One lowest-scored search returning `a`, with one read. True when the read
/// answered it.
fn answered_by(read_minute: u32, read_pid: u32, read_path: &str) -> bool {
    let (_dir, path) = log_with(
        &[(5, 1, "claude-code", "low", &["a", "b"], Some(-3.0))],
        &[(read_minute, read_pid, read_path)],
    );
    gaps(&path, None).is_empty()
}

#[test]
fn a_later_read_of_a_returned_path_by_the_same_process_closes_a_gap() {
    assert!(answered_by(6, 1, "b"));
}

#[test]
fn an_unrelated_read_leaves_the_gap_open() {
    assert!(!answered_by(4, 1, "a"), "read before the search");
    assert!(!answered_by(6, 2, "a"), "another process");
    assert!(!answered_by(6, 1, "c"), "a path the search did not return");
}
