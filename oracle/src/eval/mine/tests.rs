use super::*;
use serde_json::json;

/// One transcript line carrying a `knowledge_search` tool call for `query`.
fn search_line(query: &str) -> String {
    serde_json::json!({
        "type": "assistant",
        "message": {"role": "assistant", "content": [
            {"type": "text", "text": "let me search"},
            {"type": "tool_use", "id": "t1", "name": "mcp__oracle__knowledge_search",
             "input": {"query": query, "detail": "metadata"}}
        ]}
    })
    .to_string()
}

/// One transcript line calling oracle's `tool` as call `id`.
fn call_line(id: &str, tool: &str, input: Value) -> String {
    json!({"type": "assistant", "message": {"content": [
        {"type": "tool_use", "id": id, "name": format!("mcp__oracle__{tool}"), "input": input}
    ]}})
    .to_string()
}

fn search_call(id: &str, query: &str) -> String {
    call_line(id, SEARCH_TOOL, json!({"query": query}))
}

fn read_call(id: &str, path: &str) -> String {
    call_line(id, READ_TOOL, json!({"path": path}))
}

/// The result line of call `id`, in the text-block form oracle's answers take.
fn result_line(id: &str, body: Value) -> String {
    json!({"type": "user", "message": {"content": [
        {"type": "tool_result", "tool_use_id": id, "content": [{"type": "text", "text": body.to_string()}]}
    ]}})
    .to_string()
}

/// The result line of call `id` when Claude Code stores a bare string: a tool
/// error, or the notice that replaces an oversized result.
fn notice_line(id: &str, is_error: bool, text: &str) -> String {
    let mut item = json!({"type": "tool_result", "tool_use_id": id, "content": text});
    if is_error {
        item["is_error"] = json!(true);
    }
    json!({"type": "user", "message": {"content": [item]}}).to_string()
}

fn hits(paths: &[&str]) -> Value {
    let results: Vec<Value> = paths.iter().map(|p| json!({"path": p, "title": "t"})).collect();
    json!({"count": results.len(), "mode": "configured", "results": results})
}

fn note(path: &str) -> Value {
    json!({"path": path, "title": "t", "body": "b"})
}

fn paths(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|p| p.to_string()).collect()
}

fn query_texts(mined: &Mined) -> Vec<&str> {
    mined.queries.iter().map(|q| q.query.as_str()).collect()
}

/// Mine one session per transcript, each a list of lines, all in `scope`.
fn mine_transcripts(scope: &str, transcripts: &[&[String]]) -> Mined {
    let tmp = tempfile::tempdir().expect("tmp");
    let sessions = transcripts
        .iter()
        .enumerate()
        .map(|(i, lines)| {
            let s = session(tmp.path(), &format!("s{i}"), Some(scope), "unused");
            std::fs::write(&s.transcript_path, lines.join("\n")).expect("write transcript");
            s
        })
        .collect();
    mine(&ExportEnvelope { sessions }).expect("mine")
}

/// Stage a live transcript for `id` under `projects/` holding one search for
/// `query`, and return its export record with `scope`.
fn session(root: &Path, id: &str, scope: Option<&str>, query: &str) -> ExportSession {
    let project = root.join("projects");
    std::fs::create_dir_all(&project).expect("mkdir");
    let transcript = project.join(format!("{id}.jsonl"));
    std::fs::write(&transcript, format!("{}\n", search_line(query))).expect("write transcript");
    ExportSession {
        session_id: id.to_string(),
        scope: scope.map(str::to_string),
        transcript_path: transcript,
        project_dir: project,
        staged_path: None,
    }
}

#[test]
fn a_work_session_and_a_session_with_no_scope_contribute_no_queries() {
    let tmp = tempfile::tempdir().expect("tmp");
    let envelope = ExportEnvelope {
        sessions: vec![
            session(tmp.path(), "p1", Some("personal"), "personal question"),
            session(tmp.path(), "w1", Some("work"), "work question"),
            session(tmp.path(), "n1", None, "unscoped question"),
            session(tmp.path(), "u1", Some("home"), "unknown-scope question"),
        ],
    };
    let mined = mine(&envelope).expect("mine");
    assert_eq!(query_texts(&mined), ["personal question"]);
    assert_eq!(mined.sessions_total, 4);
    assert_eq!(mined.sessions_personal, 1);
    assert_eq!(mined.sessions_work, 1);
    assert_eq!(mined.sessions_unknown_scope, 2);
    assert_eq!(mined.calls, 1);
}

#[test]
fn the_scope_key_absent_from_the_export_json_drops_the_session() {
    let tmp = tempfile::tempdir().expect("tmp");
    let s = session(tmp.path(), "n1", None, "q");
    let json = format!(
        r#"{{"schema-version":2,"sessions":[{{"session-id":"n1","transcript-path":"{}","project-dir":"{}","staged-path":null}}]}}"#,
        s.transcript_path.display(),
        s.project_dir.display()
    );
    let envelope: ExportEnvelope = serde_json::from_str(&json).expect("parse");
    assert_eq!(envelope.sessions[0].scope_verdict(), ScopeVerdict::Unknown);
    assert!(mine(&envelope).expect("mine").queries.is_empty());
}

#[test]
fn queries_dedup_case_and_whitespace_insensitively_keeping_the_first_seen() {
    let tmp = tempfile::tempdir().expect("tmp");
    let a = session(tmp.path(), "a", Some("personal"), "Rust  Async");
    let b = session(tmp.path(), "b", Some("personal"), "rust async");
    let c = session(tmp.path(), "c", Some("personal"), "24/7 agent \"securely\"");
    let mined = mine(&ExportEnvelope {
        sessions: vec![a, b, c],
    })
    .expect("mine");
    assert_eq!(query_texts(&mined), ["Rust  Async", "24/7 agent \"securely\""]);
    assert_eq!(mined.calls, 3);
}

#[test]
fn subagent_transcripts_are_mined_and_a_staged_copy_stands_in_for_a_reaped_live_one() {
    let tmp = tempfile::tempdir().expect("tmp");
    let mut s = session(tmp.path(), "s1", Some("personal"), "live parent");
    let subs = s.project_dir.join("s1").join("subagents");
    std::fs::create_dir_all(&subs).expect("mkdir");
    std::fs::write(subs.join("agent-1.jsonl"), search_line("from a subagent")).expect("write");
    let mined = mine(&ExportEnvelope {
        sessions: vec![s.clone()],
    })
    .expect("mine");
    assert_eq!(query_texts(&mined), ["live parent", "from a subagent"]);

    let staged = tmp.path().join("staged");
    std::fs::create_dir_all(&staged).expect("mkdir");
    std::fs::write(staged.join("s1.jsonl"), search_line("from the staged copy")).expect("write");
    std::fs::remove_file(&s.transcript_path).expect("reap live");
    s.staged_path = Some(staged);
    let mined = mine(&ExportEnvelope {
        sessions: vec![s.clone()],
    })
    .expect("mine");
    assert_eq!(query_texts(&mined), ["from the staged copy"]);

    s.staged_path = None;
    let mined = mine(&ExportEnvelope { sessions: vec![s] }).expect("mine");
    assert!(mined.queries.is_empty());
    assert_eq!(mined.sessions_without_transcript, 1);
}

#[test]
fn only_knowledge_search_tool_calls_with_a_query_are_read() {
    let other_tool = serde_json::json!({"message": {"content": [
        {"type": "tool_use", "name": "mcp__oracle__note_read", "input": {"query": "not a search"}}
    ]}})
    .to_string();
    let text_mention = serde_json::json!({"message": {"content": [
        {"type": "text", "text": "knowledge_search with query x"}
    ]}})
    .to_string();
    let empty = serde_json::json!({"message": {"content": [
        {"type": "tool_use", "name": "mcp__oracle__knowledge_search", "input": {"query": "  "}}
    ]}})
    .to_string();
    let text = format!(
        "{other_tool}\n{text_mention}\n{empty}\nnot json knowledge_search\n{}\n",
        search_line("  real one  ")
    );
    let calls = searches_in_transcript(&text);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].query, "real one");
}

fn unlabelled(query: &str) -> MinedQuery {
    MinedQuery {
        query: query.to_string(),
        reads: BTreeSet::new(),
        zero_hit: false,
    }
}

#[test]
fn a_search_yields_its_ranked_paths_and_its_follow_up_read() {
    let text = [
        search_call("s1", "compost bins"),
        result_line("s1", hits(&["garden/worms.md", "garden/bins.md", "garden/soil.md"])),
        read_call("r1", "garden/bins.md"),
        result_line("r1", note("garden/bins.md")),
    ]
    .join("\n");
    assert_eq!(
        searches_in_transcript(&text),
        vec![SearchCall {
            query: "compost bins".into(),
            ranked: Some(vec![
                "garden/worms.md".into(),
                "garden/bins.md".into(),
                "garden/soil.md".into()
            ]),
            reads: paths(&["garden/bins.md"]),
        }]
    );
}

#[test]
fn a_read_counts_for_every_earlier_search_that_returned_it_and_no_other() {
    let text = [
        search_call("s1", "first"),
        result_line("s1", hits(&["a.md", "b.md"])),
        search_call("s2", "second"),
        result_line("s2", hits(&["b.md"])),
        search_call("s3", "third"),
        result_line("s3", hits(&["c.md"])),
        read_call("r1", "b.md"),
        result_line("r1", note("b.md")),
        search_call("s4", "too late"),
        result_line("s4", hits(&["b.md"])),
    ]
    .join("\n");
    let calls = searches_in_transcript(&text);
    let reads: Vec<_> = calls.iter().map(|c| c.reads.clone()).collect();
    assert_eq!(reads, [paths(&["b.md"]), paths(&["b.md"]), paths(&[]), paths(&[])]);
}

/// A read issued beside the search, before its result, did not follow it.
#[test]
fn a_read_issued_before_the_result_arrived_is_no_follow_up() {
    let text = [
        search_call("s1", "q"),
        read_call("r1", "a.md"),
        result_line("s1", hits(&["a.md"])),
        result_line("r1", note("a.md")),
    ]
    .join("\n");
    assert_eq!(searches_in_transcript(&text)[0].reads, paths(&[]));
}

#[test]
fn a_read_that_failed_or_found_no_note_is_no_pair_and_an_oversized_one_is() {
    let text = [
        search_call("s1", "q"),
        result_line("s1", hits(&["gone.md", "err.md", "big.md", "torn.md"])),
        read_call("r1", "gone.md"),
        result_line("r1", json!({"found": false, "kind": "note", "path": "gone.md"})),
        read_call("r2", "err.md"),
        notice_line("r2", true, "tool failed"),
        read_call("r3", "big.md"),
        notice_line("r3", false, "Error: result (90,000 characters) saved to a file"),
        read_call("r4", "torn.md"),
    ]
    .join("\n");
    assert_eq!(searches_in_transcript(&text)[0].reads, paths(&["big.md"]));
}

/// Claude Code logs each API request with the earlier calls inside it. Counted
/// again, the replayed read of `a.md` would follow the second search.
#[test]
fn a_replayed_call_counts_once() {
    let first = [
        search_call("s1", "first"),
        result_line("s1", hits(&["a.md"])),
        read_call("r1", "a.md"),
        result_line("r1", note("a.md")),
    ];
    let second = [search_call("s2", "second"), result_line("s2", hits(&["a.md"]))];
    let text = [&first[..], &second[..], &first[..]].concat().join("\n");
    let calls = searches_in_transcript(&text);
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].reads, paths(&["a.md"]));
    assert_eq!(calls[1].reads, paths(&[]));
}

#[test]
fn zero_hit_needs_every_call_of_the_query_to_return_nothing() {
    let empty = |id: &str, q: &str| [search_call(id, q), result_line(id, hits(&[]))];
    let one = |id: &str, q: &str| [search_call(id, q), result_line(id, hits(&["a.md"]))];
    let failed = |id: &str, q: &str| [search_call(id, q), notice_line(id, true, "fts5 search failed")];
    let first = [
        empty("1", "always empty"),
        empty("2", "later found"),
        empty("3", "later failed"),
        failed("4", "only failed"),
    ]
    .concat();
    let second = [
        empty("1", "Always  Empty"),
        one("2", "later found"),
        failed("3", "later failed"),
    ]
    .concat();
    let mined = mine_transcripts("personal", &[&first, &second]);
    let zero: Vec<&str> = mined
        .queries
        .iter()
        .filter(|q| q.zero_hit)
        .map(|q| q.query.as_str())
        .collect();
    assert_eq!(zero, ["always empty"]);
    assert_eq!(mined.zero_hit_queries(), 1);
    assert_eq!((mined.calls, mined.calls_without_results), (7, 2));
}

/// A result in a shape the miner does not know is unknown, never zero hits.
#[test]
fn an_unknown_result_shape_is_not_a_zero_hit() {
    for body in [
        json!({"count": 0}),
        json!([]),
        json!({"results": [{"title": "no path"}]}),
    ] {
        let text = [search_call("1", "q"), result_line("1", body.clone())].join("\n");
        assert_eq!(searches_in_transcript(&text)[0].ranked, None, "{body}");
    }
}

#[test]
fn reads_of_one_query_merge_across_sessions() {
    let read = |path: &str| {
        [
            search_call("s", "Shared  Query"),
            result_line("s", hits(&["a.md", "b.md"])),
            read_call("r", path),
            result_line("r", note(path)),
        ]
    };
    let mined = mine_transcripts("personal", &[&read("b.md"), &read("a.md"), &read("b.md")]);
    assert_eq!(mined.queries.len(), 1);
    assert_eq!(mined.queries[0].reads, paths(&["a.md", "b.md"]));
    assert_eq!(mined.read_after_pairs(), 2);
}

#[test]
fn a_work_session_contributes_no_query_and_no_label() {
    let lines = [
        search_call("s1", "q"),
        result_line("s1", hits(&["a.md"])),
        read_call("r1", "a.md"),
        result_line("r1", note("a.md")),
        search_call("s2", "nothing"),
        result_line("s2", hits(&[])),
    ];
    let personal = mine_transcripts("personal", &[&lines]);
    assert_eq!((personal.read_after_pairs(), personal.zero_hit_queries()), (1, 1));
    let work = mine_transcripts("work", &[&lines]);
    assert_eq!(
        work,
        Mined {
            sessions_total: 1,
            sessions_work: 1,
            ..Mined::default()
        }
    );
}

/// The ids are literals: a judgment cached before the labels existed must
/// still be found.
#[test]
fn labels_do_not_change_the_ids_and_load_back() {
    let set = |labelled: MinedQuery| Mined {
        queries: vec![labelled, unlabelled("plain")],
        ..Mined::default()
    };
    let read = MinedQuery {
        reads: paths(&["garden/bins.md", "garden/soil.md"]),
        ..unlabelled("Alpha  beta")
    };
    let empty = MinedQuery {
        zero_hit: true,
        ..unlabelled("alpha beta")
    };
    let tmp = tempfile::tempdir().expect("tmp");
    let load = |mined: &Mined| {
        let path = tmp.path().join("q.yml");
        std::fs::write(&path, render_yaml(mined).expect("render")).expect("write");
        crate::eval::Queries::load(&path).expect("load").queries
    };
    let read = load(&set(read));
    let empty = load(&set(empty));
    let bare = load(&set(unlabelled("Alpha beta")));
    for q in [&read, &empty, &bare] {
        assert_eq!(q[0].id, "mined-0d92afb6966f1a43");
    }
    assert_eq!(read[0].reads, paths(&["garden/bins.md", "garden/soil.md"]));
    assert!(!read[0].zero_hit && empty[0].zero_hit && empty[0].reads.is_empty());
}

#[test]
fn an_absent_label_is_not_written() {
    let yaml = render_yaml(&Mined {
        queries: vec![unlabelled("plain")],
        ..Mined::default()
    })
    .expect("render");
    assert!(!yaml.contains("reads:") && !yaml.contains("zero-hit:"), "{yaml}");
}

#[test]
fn the_rendered_set_loads_as_an_eval_query_set_with_stable_ids() {
    let mined = Mined {
        queries: vec![
            unlabelled("Alpha beta"),
            unlabelled("how to run an AI coding agent 24/7"),
        ],
        sessions_personal: 2,
        calls: 3,
        ..Mined::default()
    };
    let yaml = render_yaml(&mined).expect("render");
    let tmp = tempfile::tempdir().expect("tmp");
    let path = tmp.path().join("q.yml");
    std::fs::write(&path, &yaml).expect("write");
    let loaded = crate::eval::Queries::load(&path).expect("load");
    assert_eq!(loaded.queries.len(), 2);
    assert_eq!(loaded.queries[1].query, "how to run an AI coding agent 24/7");
    assert_eq!(loaded.queries[0].id, format!("mined-{}", stable_hash("alpha beta")));
    assert!(
        loaded
            .queries
            .iter()
            .all(|q| q.tags.is_none() && q.calibration.is_none())
    );
}

#[test]
fn a_failing_clyde_is_an_error_naming_the_command() {
    let err = export_from_clyde("false").expect_err("non-zero exit");
    assert!(format!("{err:#}").contains("session export"), "{err:#}");
    let err = export_from_clyde("/nonexistent/clyde-binary").expect_err("missing binary");
    assert!(format!("{err:#}").contains("is clyde installed"), "{err:#}");
}
