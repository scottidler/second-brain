use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use vault::embedding::{EmbeddingModel, MockEmbedder};
use vault::search::{EmbeddingKind, SearchIndex};

use super::*;
use crate::config::{Config, ServeLogConfig};
use crate::serve_log::{LogReport, ServeLog, report};

const NOTE: &str = "notes/zebra.md";

fn index() -> SearchIndex {
    let mut db = SearchIndex::open_memory().expect("db");
    let m = MockEmbedder::new(8, "mock-caller");
    db.set_active_embedding(m.model_version(), m.dim()).expect("active");
    db.insert_test_note_full(NOTE, "article", "zebra", "zebra", 100)
        .expect("note");
    let v = m.embed_one("zebra").expect("embed");
    db.upsert_embedding(NOTE, EmbeddingKind::Summary, 0, "zebra", &v, m.model_version(), 100)
        .expect("upsert");
    db
}

fn server_logging_to(path: &Path) -> OracleMcpServer {
    let log = ServeLog::from_config(&ServeLogConfig::default(), path.to_path_buf());
    OracleMcpServer::new(Config::default(), index()).with_serve_log(log)
}

fn temp_log() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("serve-log.db");
    (dir, path)
}

fn logged(path: &Path) -> LogReport {
    report(path, None, false).expect("report")
}

fn bm25_search() -> Value {
    json!({"query": "zebra", "mode": "bm25"})
}

#[tokio::test]
async fn a_dispatched_search_and_read_are_logged_as_the_cli() {
    let (_dir, path) = temp_log();
    let server = server_logging_to(&path);
    let args = json!({
        "query": "zebra", "mode": "bm25", "limit": 7,
        "note_type": "article", "tags": [], "tags_mode": "all",
    });
    server.dispatch("knowledge_search", args).await.expect("search");
    server.dispatch("note_read", json!({"path": NOTE})).await.expect("read");

    let report = logged(&path);
    assert_eq!(report.count, 1);
    let search = &report.searches[0];
    assert_eq!((search.client.as_str(), search.meta.as_ref()), ("cli", None));
    assert_eq!((search.query.as_str(), search.mode.as_str()), ("zebra", "bm25"));
    assert_eq!((search.k, search.result_count), (7, 1));
    assert_eq!(search.results, [NOTE]);
    assert_eq!(search.filters, Some(json!({"note_type": "article"})));
    assert_eq!((search.rerank_ran, search.rerank_top_score), (false, None));
    assert!(search.latency_ms > 0.0);
    let reads = report.reads.expect("reads");
    assert_eq!(reads.len(), 1);
    assert_eq!((reads[0].client.as_str(), reads[0].path.as_str()), ("cli", NOTE));
}

/// `note_read` serves nothing for a path that is not in the index.
#[tokio::test]
async fn a_read_that_finds_no_note_is_not_logged() {
    let (_dir, path) = temp_log();
    let server = server_logging_to(&path);
    for note in ["notes/absent.md", NOTE] {
        server.dispatch("note_read", json!({"path": note})).await.expect("read");
    }
    let reads = logged(&path).reads.expect("reads");
    assert_eq!(reads.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(), [NOTE]);
}

#[test]
fn a_reranked_run_logs_its_top_score_and_latency() {
    let (_dir, path) = temp_log();
    let server = server_logging_to(&path);
    let req: KnowledgeSearchRequest =
        serde_json::from_value(json!({"query": "zebra", "tags": ["rust"], "tags_mode": "all"})).expect("request");
    let run = PipelineRun {
        rows: Vec::new(),
        rerank: RerankRun::Ran,
        rerank_top_score: Some(1.5),
        outdated_by: Default::default(),
        latency: Duration::from_millis(250),
    };
    server.log_search(&Caller::cli(), &req, "configured", 10, &run);
    let search = &logged(&path).searches[0];
    assert_eq!((search.rerank_ran, search.rerank_top_score), (true, Some(1.5)));
    assert_eq!(search.latency_ms, 250.0);
    assert_eq!(search.filters, Some(json!({"tags": ["rust"], "tags_mode": "all"})));
}

/// Over the real MCP transport: `client` is the peer's `clientInfo.name` and
/// `meta` is the request's `_meta`, in the shape Claude Code sends both.
#[tokio::test]
async fn a_call_over_mcp_is_logged_with_its_client_and_meta() {
    use rmcp::ServiceExt;

    let (_dir, path) = temp_log();
    let server = server_logging_to(&path);
    let (ours, theirs) = tokio::io::duplex(1 << 20);
    let serving = tokio::spawn(async move {
        let service = server.serve(tokio::io::split(theirs)).await.expect("serve");
        service.waiting().await.expect("waiting");
    });
    let (reader, mut writer) = tokio::io::split(ours);
    let mut lines = BufReader::new(reader).lines();

    let meta = json!({"claudecode/toolUseId": "toolu_01", "progressToken": 2});
    let messages = [
        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "claude-code", "version": "2.1.358"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
            "name": "knowledge_search", "arguments": bm25_search(), "_meta": meta}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
            "name": "note_read", "arguments": {"path": NOTE}}}),
    ];
    for message in messages {
        let id = message.get("id").cloned();
        writer
            .write_all(format!("{message}\n").as_bytes())
            .await
            .expect("write");
        // One request at a time, so each answer is on the wire before the next.
        while let Some(id) = &id {
            let line = lines.next_line().await.expect("read").expect("open");
            let reply: Value = serde_json::from_str(&line).expect("json");
            if reply.get("id") == Some(id) {
                assert!(reply.get("error").is_none(), "{reply}");
                break;
            }
        }
    }
    drop((writer, lines));
    serving.await.expect("server");

    let report = logged(&path);
    assert_eq!(report.searches[0].client, "claude-code");
    assert_eq!(report.searches[0].meta, Some(meta));
    let reads = report.reads.expect("reads");
    assert_eq!(
        (reads[0].client.as_str(), reads[0].meta.as_ref()),
        ("claude-code", None)
    );
}

/// Collects what the subscriber writes.
#[derive(Clone, Default)]
struct Captured(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("lock").extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The log's directory cannot be made, because a file has its name.
#[tokio::test]
async fn a_log_that_cannot_open_warns_and_the_calls_still_answer() {
    let (dir, _) = temp_log();
    let blocker = dir.path().join("oracle");
    std::fs::write(&blocker, "not a directory").expect("block");
    let server = server_logging_to(&blocker.join("serve-log.db"));

    let captured = Captured::default();
    let sink = captured.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_writer(move || sink.clone())
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);
    let search = server
        .dispatch("knowledge_search", bm25_search())
        .await
        .expect("search");
    let read = server.dispatch("note_read", json!({"path": NOTE})).await.expect("read");
    drop(guard);

    for result in [search, read] {
        assert_ne!(result.is_error, Some(true));
        assert!(result.content[0].as_text().expect("text").text.contains(NOTE));
    }
    let out = String::from_utf8(captured.0.lock().expect("lock").clone()).expect("utf8");
    assert!(out.contains("WARN") && out.contains("search not recorded"), "{out}");
    assert!(out.contains("read not recorded"), "{out}");
}

/// A mock embedder that reports when retrieval, which holds the index mutex,
/// has begun.
struct Announcing {
    inner: MockEmbedder,
    began: Arc<AtomicBool>,
}

impl EmbeddingModel for Announcing {
    fn dim(&self) -> usize {
        self.inner.dim()
    }
    fn model_version(&self) -> &str {
        self.inner.model_version()
    }
    fn embed_one(&self, text: &str) -> eyre::Result<Vec<f32>> {
        self.began.store(true, Ordering::SeqCst);
        self.inner.embed_one(text)
    }
    fn max_input_tokens(&self) -> usize {
        self.inner.max_input_tokens()
    }
    fn count_tokens(&self, text: &str) -> eyre::Result<usize> {
        self.inner.count_tokens(text)
    }
    fn chunk(&self, prefix: &str, text: &str) -> eyre::Result<Vec<String>> {
        self.inner.chunk(prefix, text)
    }
}

/// Another process holds the log's write lock, so the append waits. The index
/// must be free meanwhile, or one slow log write stalls every tool.
#[test]
fn a_waiting_append_does_not_hold_the_index() {
    let (_dir, path) = temp_log();
    let began = Arc::new(AtomicBool::new(false));
    let embedder = Announcing {
        inner: MockEmbedder::new(8, "mock-caller"),
        began: Arc::clone(&began),
    };
    let server = server_logging_to(&path).with_query_embedder(Arc::new(embedder));
    // Creates the tables, so the blocker below only has to take the lock.
    server.log_read(&Caller::cli(), NOTE);
    let blocker = rusqlite::Connection::open(&path).expect("open");
    blocker.execute_batch("BEGIN IMMEDIATE").expect("take the write lock");

    let calls: [(&str, Value); 2] = [
        ("knowledge_search", json!({"query": "zebra", "mode": "vector"})),
        ("note_read", json!({"path": NOTE})),
    ];
    let handle = server.db_handle();
    let running: Vec<_> = calls
        .into_iter()
        .map(|(tool, args)| {
            let server = server.clone();
            std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
                runtime.block_on(server.dispatch(tool, args)).expect("served");
            })
        })
        .collect();

    // Below the log's 5 s busy timeout, so an append under the mutex fails here.
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        // The search has begun and the read has bumped its count: both have
        // had the index, so a free mutex means both let it go.
        if began.load(Ordering::SeqCst)
            && let Ok(db) = handle.try_lock()
            && db.note_signals(NOTE).expect("signals").expect("note").0 == 1
        {
            break;
        }
        assert!(Instant::now() < deadline, "the index stayed locked behind the append");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(running.iter().all(|t| !t.is_finished()), "both appends are waiting");
    blocker.execute_batch("ROLLBACK").expect("release");
    for thread in running {
        thread.join().expect("call");
    }
    let report = logged(&path);
    assert_eq!((report.count, report.reads.expect("reads").len()), (1, 2));
}

/// `sb oracle eval` builds a bare server and calls the pipeline directly. Either
/// one alone keeps its queries out of the log.
#[test]
fn an_eval_style_call_records_nothing() {
    assert!(
        OracleMcpServer::new(Config::default(), index()).serve_log.is_none(),
        "a new server has no log"
    );

    let (_dir, path) = temp_log();
    let mut server = server_logging_to(&path);
    server.config.retrieval.methods.vector.enabled = false;
    server.config.retrieval.methods.bm25.enabled = true;
    server.config.retrieval.rerank.enabled = false;
    let handle = server.db_handle();
    let db = handle.lock().expect("lock");
    let run = server
        .run_configured_pipeline_traced(&db, "zebra", None, false, None, None, 10)
        .expect("pipeline");
    assert_eq!(run.rows.len(), 1);
    server
        .run_search_mode(
            &db,
            crate::tools::SearchMode::Bm25,
            "zebra",
            None,
            false,
            None,
            None,
            10,
            1,
            None,
            0.0,
        )
        .expect("mode");
    assert!(!path.exists(), "the pipeline must not write the log");
}
