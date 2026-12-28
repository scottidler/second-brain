use std::sync::atomic::AtomicUsize;

use eyre::bail;
use vault::search::{BatchUpsert, SearchIndex};

use super::*;
use crate::config::Config;
use crate::eval::queries::EvalQuery;
use crate::eval::{EvalOutcome, EvalReport, Metric, attach_texts, evaluate};

const DIM: usize = 4;

/// Grades by the text alone: the highest `gradeN` it holds, else 0. A text
/// holding `broken` fails, as a fabric error does.
#[derive(Default)]
struct TextJudge {
    calls: AtomicUsize,
    healed: bool,
}

impl TextJudge {
    fn calls(&self) -> usize {
        self.calls.load(Ordering::Relaxed)
    }
}

impl RelevanceJudge for TextJudge {
    fn judge(&self, _query: &str, _title: &str, text: &str) -> Result<u8> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        if text.contains("broken") && !self.healed {
            bail!("vendor down");
        }
        Ok((0..=MAX_SCORE)
            .rev()
            .find(|g| text.contains(&format!("grade{g}")))
            .unwrap_or(0))
    }
}

/// A chunk that fills a judge window, so each lands in its own.
fn full(word: &str) -> String {
    format!("{word} {}", "x".repeat(JUDGE_TEXT_MAX_CHARS - word.len() - 1))
}

/// `notes/a.md` grades 1 on its summary; `chunks` are its transcript rows.
/// `notes/b.md` grades 2 and has no chunk; `notes/top.md` grades 3 and has one.
fn server(chunks: &[String]) -> OracleMcpServer {
    let mut db = SearchIndex::open_memory().expect("db");
    db.set_active_embedding("mock", DIM).expect("active");
    let top = [full("grade0")];
    let rows: [(&str, &str, &[String]); 3] = [
        ("notes/a.md", "grade1", chunks),
        ("notes/b.md", "grade2", &[]),
        ("notes/top.md", "grade3", &top),
    ];
    for (path, summary, texts) in rows {
        db.insert_test_note_full(path, "youtube", "", summary, 100)
            .expect("note");
        for (i, text) in texts.iter().enumerate() {
            db.upsert_embeddings_batch(&[BatchUpsert {
                note_path: path,
                kind: EmbeddingKind::TranscriptChunk,
                chunk_index: i as u32,
                text,
                embedding: &[0.5; DIM],
                model_version: "mock",
                source_modified_at: 100,
            }])
            .expect("chunk");
        }
    }
    OracleMcpServer::new(Config::default(), db)
}

fn run_of(paths: &[&str]) -> QueryRun {
    let mut run = QueryRun::default();
    run.ranked.insert(
        CONFIGURED_LABEL.to_string(),
        paths.iter().map(|p| p.to_string()).collect(),
    );
    run
}

fn opts(metric: Metric) -> EvalOpts {
    EvalOpts {
        compare_config: Some("/arm/b.yml".into()),
        metric,
        ..EvalOpts::default()
    }
}

/// One query whose `configured` list is `a` on arm A and `b` on arm B.
struct Fixture {
    queries: Queries,
    a: Vec<QueryRun>,
    b: Vec<QueryRun>,
}

fn fixture(chunks: &[String], a: &[&str], b: &[&str]) -> Fixture {
    let queries = Queries {
        queries: vec![EvalQuery {
            id: "q0".into(),
            query: "query".into(),
            ..EvalQuery::default()
        }],
    };
    let server = server(chunks);
    let (mut a, b) = (vec![run_of(a)], vec![run_of(b)]);
    attach_texts(&[&server], &mut a, Some(&b)).expect("texts");
    attach(&[&server], &mut a, &b, 10).expect("chunks");
    Fixture { queries, a, b }
}

impl Fixture {
    /// The chunk-aware grades, over note grades judged the way `evaluate` does.
    fn raise(&self, cache: &JudgmentCache, judge: &TextJudge) -> Result<(Judgments, ChunkTally)> {
        let notes: Judgments = self.a[0]
            .texts
            .iter()
            .map(|(path, jt)| Ok((path.clone(), TextJudge::default().judge("query", &jt.title, &jt.text)?)))
            .collect::<Result<_>>()?;
        let (grades, tally) = raise(
            &self.queries,
            &self.a,
            &self.b,
            &[notes],
            cache,
            judge,
            &opts(Metric::ChunkAware),
        )?;
        Ok((grades[0].clone(), tally))
    }

    fn report(&self, metric: Metric) -> EvalReport {
        let cache = JudgmentCache::open_memory().expect("cache");
        let judge = TextJudge::default();
        match evaluate(&self.queries, &self.a, Some(&self.b), &cache, &judge, &opts(metric)).expect("evaluate") {
            EvalOutcome::Report(r) => *r,
            EvalOutcome::CalibrationSheet(_) => panic!("expected a report"),
        }
    }
}

#[test]
fn windows_hold_every_chunk_and_never_exceed_the_cap() {
    let chunks = ["aaaa", "bbbb", "cccc", " ", "dddddddddddddddddddddddd", "ee"].map(String::from);
    let packed = windows("T", "youtube", &chunks, 10);
    let texts: Vec<&str> = packed.iter().map(|w| w.text.as_str()).collect();
    assert_eq!(
        texts,
        ["aaaa\n\nbbbb", "cccc", "dddddddddd", "dddddddddd", "dddd\n\nee"]
    );
    assert!(windows("T", "youtube", &[], 10).is_empty());
}

/// Same title and same text as a note text, yet its own cache row.
#[test]
fn a_window_never_shares_a_cache_key_with_a_note_text() {
    let window = &windows("T", "youtube", &["body".to_string()], 100)[0];
    let note_key = stable_hash("T\nbody");
    assert_eq!(window.text, "body");
    assert_ne!(window.content_hash, note_key);
    assert!(!note_key.contains(':') && window.content_hash.contains(':'));
}

#[test]
fn the_grade_is_the_same_whichever_arm_surfaced_the_note_and_on_a_rerun() {
    let chunks = [full("grade0"), full("grade2"), full("grade1")];
    let mut seen = Vec::new();
    for (a, b) in [
        (vec!["notes/a.md"], vec!["notes/b.md"]),
        (vec!["notes/b.md"], vec!["notes/a.md"]),
        (vec!["notes/a.md", "notes/b.md"], vec!["notes/a.md", "notes/b.md"]),
    ] {
        let f = fixture(&chunks, &a, &b);
        let cache = JudgmentCache::open_memory().expect("cache");
        let first = TextJudge::default();
        let (grades, tally) = f.raise(&cache, &first).expect("first");
        assert_eq!((first.calls(), tally.calls), (3, 3));
        let again = TextJudge::default();
        let (rerun, tally) = f.raise(&cache, &again).expect("rerun");
        assert_eq!((again.calls(), tally.calls), (0, 0), "every window is cached");
        assert_eq!(rerun, grades);
        seen.push(grades);
    }
    assert_eq!(seen[0]["notes/a.md"], 2, "the best of its three windows");
    assert_eq!(seen[0]["notes/b.md"], 2, "no chunk: the note grade stands");
    assert!(seen.iter().all(|g| *g == seen[0]), "{seen:?}");
}

/// Nothing can beat the top grade, so a note there costs no call and a pair
/// that reaches it stops.
#[test]
fn a_pair_at_the_top_grade_buys_no_more_windows() {
    let f = fixture(
        &[full("grade3"), full("grade0"), full("grade1")],
        &["notes/a.md", "notes/top.md"],
        &["notes/b.md"],
    );
    let judge = TextJudge::default();
    let (grades, tally) = f
        .raise(&JudgmentCache::open_memory().expect("cache"), &judge)
        .expect("raise");
    assert_eq!((grades["notes/a.md"], grades["notes/top.md"]), (3, 3));
    assert_eq!(judge.calls(), 1);
    assert_eq!(
        tally,
        ChunkTally {
            pairs: 3,
            graded: 1,
            raised: 1,
            calls: 1
        }
    );
}

/// The error is in no cache row, so a rerun asks again for that window only.
#[test]
fn a_failed_window_fails_the_run_and_is_never_a_grade() {
    let f = fixture(
        &[full("grade1"), full("broken grade2"), full("grade0")],
        &["notes/a.md"],
        &["notes/b.md"],
    );
    let cache = JudgmentCache::open_memory().expect("cache");
    let err = format!("{:#}", f.raise(&cache, &TextJudge::default()).expect_err("must fail"));
    assert!(err.contains("1 chunk window(s) have no judgment"), "{err}");
    assert!(err.contains("q0 / notes/a.md: vendor down"), "{err}");

    let healed = TextJudge {
        healed: true,
        ..TextJudge::default()
    };
    let (grades, _) = f.raise(&cache, &healed).expect("rerun");
    assert_eq!(healed.calls(), 1);
    assert_eq!(grades["notes/a.md"], 2);
}

/// The chunk-aware table is a second reading of the same lists: it follows the
/// ndcg report, which does not change.
#[test]
fn the_chunk_aware_table_is_added_below_an_unchanged_ndcg_report() {
    // On note text alone arm A leads with the better note. The chunks reverse it.
    let f = fixture(
        &[full("grade3")],
        &["notes/b.md", "notes/a.md"],
        &["notes/a.md", "notes/b.md"],
    );
    let (plain, aware) = (f.report(Metric::Ndcg).render(), f.report(Metric::ChunkAware));
    let rendered = aware.render();
    let added = rendered.strip_prefix(&plain).expect("the ndcg report is unchanged");
    assert!(added.contains("paired chunk-aware nDCG"), "{added}");
    assert!(added.contains("1 new judge calls"), "{added}");

    let paired = aware.paired.expect("paired");
    let chunk = paired.chunk_aware.expect("chunk-aware rows");
    assert!(chunk.tables.rows.iter().all(|r| r.target == CONFIGURED_LABEL));
    let delta = |rows: &[crate::eval::PairedRow]| {
        let row = rows.iter().find(|r| r.target == CONFIGURED_LABEL && r.n == 1);
        row.expect("the query's split").delta
    };
    assert!(delta(&paired.rows) < 0.0);
    assert!(delta(&chunk.tables.rows) > 0.0);
}

#[test]
fn chunk_aware_needs_an_arm_b() {
    let single = EvalOpts {
        metric: Metric::ChunkAware,
        ..EvalOpts::default()
    };
    let err = match crate::eval::run(&Config::default(), &single) {
        Ok(_) => panic!("must fail"),
        Err(e) => format!("{e:#}"),
    };
    assert!(err.contains("needs a paired run"), "{err}");
}
