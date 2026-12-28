use super::*;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use vault::search::Edge;

const REPO: &str = "acme/widgets";
const VERSION: &str = "v1";
const MODELS: [&str; 2] = ["judge-a", "judge-b"];

/// Answers from `(model, older summary, newer summary)` and records each call.
/// `None` is a judge that fails; anything not listed is `current`.
#[derive(Default)]
struct Scripted {
    answers: HashMap<(String, String, String), Option<OutdatedLabel>>,
    calls: Mutex<Vec<(String, String, String)>>,
    stop_after_first: Option<StopHandle>,
}

fn summary_of(text: &str) -> String {
    text.lines().nth(2).unwrap_or_default().to_string()
}

impl Scripted {
    /// Both judges call `older` outdated by `newer`.
    fn replaced(self, older: &str, newer: &str) -> Self {
        MODELS
            .iter()
            .fold(self, |s, m| s.answer(m, older, newer, Some(OutdatedLabel::Outdated)))
    }

    fn answer(mut self, model: &str, older: &str, newer: &str, label: Option<OutdatedLabel>) -> Self {
        self.answers
            .insert((model.to_string(), older.to_string(), newer.to_string()), label);
        self
    }

    /// The calls since the last read, sorted.
    fn take_calls(&self) -> Vec<(String, String, String)> {
        let mut calls = std::mem::take(&mut *self.calls.lock().expect("lock"));
        calls.sort();
        calls
    }
}

impl OutdatedJudge for Scripted {
    fn judge(&self, model: &str, older: &str, newer: &str) -> Result<OutdatedLabel> {
        let key = (model.to_string(), summary_of(older), summary_of(newer));
        self.calls.lock().expect("lock").push(key.clone());
        if let Some(stop) = &self.stop_after_first {
            stop.stop();
        }
        match self.answers.get(&key) {
            Some(None) => bail!("scripted failure"),
            Some(Some(label)) => Ok(*label),
            None => Ok(OutdatedLabel::Current),
        }
    }
}

fn config() -> OutdatedConfig {
    OutdatedConfig {
        judge_models: MODELS.map(String::from).to_vec(),
        workers: 3,
        ..OutdatedConfig::default()
    }
}

/// Session notes `(path, date)`, each with its path as its summary, and a near
/// `semantic` edge between every two of them.
fn index(notes: &[(&str, &str)]) -> SearchIndex {
    let mut db = SearchIndex::open_memory().expect("open");
    for (path, date) in notes {
        db.insert_test_session(path, REPO, date, path, "a claim").expect("note");
    }
    let edges: Vec<Edge> = notes
        .iter()
        .enumerate()
        .flat_map(|(i, (src, _))| notes[i + 1..].iter().map(move |(dst, _)| near(src, dst)))
        .collect();
    db.insert_edges(&edges).expect("edges");
    db
}

fn near(src: &str, dst: &str) -> Edge {
    Edge {
        src: src.to_string(),
        dst: dst.to_string(),
        kind: "semantic".to_string(),
        weight: 0.9,
        predicate: String::new(),
        src_note: String::new(),
    }
}

fn scan_with(db: &mut SearchIndex, judge: &Scripted) -> OutdatedReport {
    scan(db, &config(), judge, VERSION, &StopHandle::never()).expect("scan")
}

fn row(path: &str, by: &str) -> NoteOutdated {
    NoteOutdated {
        path: path.to_string(),
        outdated_by: by.to_string(),
    }
}

const THREE: [(&str, &str); 3] = [("a", "2026-01-01"), ("b", "2026-01-02"), ("c", "2026-01-03")];

#[test]
fn a_second_scan_makes_no_judge_call_and_writes_the_same_rows() {
    let mut db = index(&THREE);
    let judge = Scripted::default().replaced("a", "b");
    let first = scan_with(&mut db, &judge);
    assert_eq!((first.pairs, first.judge_calls, first.judge_failures), (3, 6, 0));
    assert_eq!(judge.take_calls().len(), 6);
    let rows = db.test_note_outdated().expect("rows");
    assert_eq!(rows, [row("a", "b")]);

    let second = scan_with(&mut db, &judge);
    assert_eq!(second.judge_calls, 0);
    assert!(judge.take_calls().is_empty(), "current pairs are stored too");
    assert_eq!(db.test_note_outdated().expect("rows"), rows);
    assert_eq!(second.outdated, rows);
}

#[test]
fn a_note_is_flagged_only_when_every_model_says_outdated() {
    let mut db = index(&THREE[..2]);
    let judge = Scripted::default().answer("judge-a", "a", "b", Some(OutdatedLabel::Outdated));
    assert!(scan_with(&mut db, &judge).outdated.is_empty(), "judge-b says current");
    assert!(db.test_note_outdated().expect("rows").is_empty());
}

#[test]
fn a_failed_reply_flags_nothing_and_is_asked_again() {
    let mut db = index(&THREE[..2]);
    let judge = Scripted::default().replaced("a", "b").answer("judge-b", "a", "b", None);
    let report = scan_with(&mut db, &judge);
    assert_eq!((report.judge_calls, report.judge_failures), (2, 1));
    assert!(report.outdated.is_empty());
    judge.take_calls();

    let judge = Scripted::default().replaced("a", "b");
    assert_eq!(scan_with(&mut db, &judge).outdated, [row("a", "b")]);
    let only_the_failed_one = [("judge-b".to_string(), "a".to_string(), "b".to_string())];
    assert_eq!(judge.take_calls(), only_the_failed_one);
}

#[test]
fn the_latest_replacement_is_named_and_a_chain_is_kept() {
    let mut db = index(&THREE);
    let judge = Scripted::default()
        .replaced("a", "b")
        .replaced("a", "c")
        .replaced("b", "c");
    assert_eq!(scan_with(&mut db, &judge).outdated, [row("a", "c"), row("b", "c")]);

    let mut db = index(&THREE);
    let judge = Scripted::default().replaced("a", "b").replaced("b", "c");
    assert_eq!(scan_with(&mut db, &judge).outdated, [row("a", "b"), row("b", "c")]);
}

#[test]
fn an_empty_or_equal_date_is_never_judged() {
    let mut db = index(&[("a", ""), ("b", "2026-01-02"), ("c", "2026-01-02")]);
    let judge = Scripted::default();
    let report = scan_with(&mut db, &judge);
    assert_eq!((report.pairs, report.judge_calls), (0, 0));
    assert!(judge.take_calls().is_empty());
}

/// A judge that sees no change of text is not asked again, so a changed text,
/// the other order, or another pattern version must each be a new judgment.
#[test]
fn a_judgment_belongs_to_the_ordered_texts_and_the_pattern() {
    assert_ne!(pair_hash("x", "y"), pair_hash("y", "x"));
    assert_ne!(pair_hash("x", "y"), pair_hash("x", "z"));

    let mut db = index(&THREE[..2]);
    let judge = Scripted::default();
    scan_with(&mut db, &judge);
    let report = scan(&db, &config(), &judge, "v2", &StopHandle::never()).expect("scan");
    assert_eq!(report.judge_calls, 2, "a new pattern version re-judges");
}

#[test]
fn a_note_reads_as_title_summary_and_claims_with_no_path_or_date() {
    let note = |path: &str, claims: &str| OutdatedNote {
        path: path.to_string(),
        title: " Title ".to_string(),
        summary: "Summary.".to_string(),
        claims: claims.to_string(),
    };
    assert_eq!(
        note_text(&note("p", "one\n\n two ")),
        "Title\n\nSummary.\n\n- one\n- two"
    );
    assert_eq!(note_text(&note("p", "one")), note_text(&note("renamed", "one")));
    let long = note_text(&note("p", &"é".repeat(NOTE_MAX_CHARS)));
    assert_eq!(long.chars().count(), NOTE_MAX_CHARS);
}

#[test]
fn a_label_on_its_own_line_counts_and_anything_else_is_an_error() {
    for (reply, want) in [
        ("outdated", OutdatedLabel::Outdated),
        ("current\n", OutdatedLabel::Current),
        ("The newer note moves the store.\n\n outdated ", OutdatedLabel::Outdated),
        ("current\ncurrent", OutdatedLabel::Current),
    ] {
        assert_eq!(parse_label(reply).expect(reply), want, "{reply:?}");
    }
    for reply in [
        "",
        "The older note is outdated.",
        "It is not outdated, so the answer is: current",
        "**outdated**",
        "outdated\ncurrent",
        "maybe",
    ] {
        assert!(parse_label(reply).is_err(), "{reply:?} is not a label");
    }
}

#[test]
fn a_model_list_that_would_flag_on_nothing_is_refused() {
    for models in [vec![], vec![" ".to_string()], vec!["m".to_string(), "m".to_string()]] {
        let mut db = index(&THREE[..2]);
        db.replace_note_outdated(&[row("a", "b")]).expect("flags");
        let cfg = OutdatedConfig {
            judge_models: models.clone(),
            ..config()
        };
        let judge = Scripted::default();
        assert!(
            scan(&db, &cfg, &judge, VERSION, &StopHandle::never()).is_err(),
            "{models:?}"
        );
        assert!(judge.take_calls().is_empty());
        assert_eq!(db.test_note_outdated().expect("rows").len(), 1, "nothing was written");
    }
}

#[test]
fn a_stopped_scan_keeps_its_labels_and_the_old_flags() {
    let mut db = index(&THREE);
    db.replace_note_outdated(&[row("b", "c")]).expect("flags");
    let stop = StopHandle::never();
    let judge = Scripted {
        stop_after_first: Some(stop.clone()),
        ..Scripted::default().replaced("a", "b")
    };
    let cfg = OutdatedConfig { workers: 1, ..config() };
    let report = scan(&db, &cfg, &judge, VERSION, &stop).expect("scan");
    assert!(report.stopped);
    assert_eq!(judge.take_calls().len(), 1, "no call starts after a stop");
    assert_eq!(db.test_note_outdated().expect("rows"), [row("b", "c")]);

    let judge = Scripted::default().replaced("a", "b");
    assert_eq!(scan_with(&mut db, &judge).judge_calls, 5, "the bought label was kept");
}

#[test]
fn clear_drops_the_flags_of_the_configured_index() {
    let _lock = crate::testutil::lock_env();
    let dir = tempfile::tempdir().expect("tmp");
    let _env = crate::testutil::EnvGuard::set("XDG_DATA_HOME", dir.path());
    let config = Config::default();
    let path = config.oracle_db_path();
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    let mut db = SearchIndex::open(&path).expect("open");
    for (note, date) in &THREE[..2] {
        db.insert_test_session(note, REPO, date, note, "").expect("note");
    }
    db.replace_note_outdated(&[row("a", "b")]).expect("flags");

    let report = run(&config, &OutdatedOpts { clear: true }, &StopHandle::never()).expect("clear");
    assert_eq!((report.cleared, report.judge_calls), (1, 0));
    assert!(db.test_note_outdated().expect("rows").is_empty());
}

#[test]
fn the_daemon_tick_does_nothing_while_the_scan_is_off() {
    let _lock = crate::testutil::lock_env();
    let dir = tempfile::tempdir().expect("tmp");
    let _env = crate::testutil::EnvGuard::set("XDG_DATA_HOME", dir.path());
    let config = Config::default();
    assert_eq!(daemon_tick(&config, &StopHandle::never()).expect("tick"), None);
    assert!(!config.oracle_db_path().exists(), "the index was not opened");
}

/// The index of [`index`], in a file a second connection can open.
fn file_index(path: &Path, notes: &[(&str, &str)]) -> SearchIndex {
    let mut db = SearchIndex::open(path).expect("open");
    for (note, date) in notes {
        db.insert_test_session(note, REPO, date, note, "a claim").expect("note");
    }
    if let [(older, _), (newer, _)] = notes {
        db.insert_edges(&[near(older, newer)]).expect("edges");
    }
    db
}

/// Always answers `outdated`, after `meanwhile` ran on its own connection.
struct Racing<F: Fn(&SearchIndex, &str, &str) + Sync> {
    path: std::path::PathBuf,
    meanwhile: F,
}

impl<F: Fn(&SearchIndex, &str, &str) + Sync> OutdatedJudge for Racing<F> {
    fn judge(&self, model: &str, older: &str, newer: &str) -> Result<OutdatedLabel> {
        let other = SearchIndex::open(&self.path)?;
        (self.meanwhile)(&other, model, &pair_hash(older, newer));
        Ok(OutdatedLabel::Outdated)
    }
}

fn race(db: &SearchIndex, path: &Path, meanwhile: impl Fn(&SearchIndex, &str, &str) + Sync) -> OutdatedReport {
    let judge = Racing {
        path: path.to_path_buf(),
        meanwhile,
    };
    let cfg = OutdatedConfig { workers: 1, ..config() };
    scan(db, &cfg, &judge, VERSION, &StopHandle::never()).expect("scan")
}

/// The other scan's answer was stored first, so it is the judgment, and the
/// flags follow it rather than the reply this scan got.
#[test]
fn a_label_another_scan_stored_first_decides_the_flag() {
    for (theirs, want) in [
        (OutdatedLabel::Current, vec![]),
        (OutdatedLabel::Outdated, vec![row("a", "b")]),
    ] {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("oracle.db");
        let db = file_index(&path, &THREE[..2]);
        let report = race(&db, &path, |other, model, hash| {
            if model == "judge-b" {
                other
                    .put_outdated_label(key(hash, model, VERSION), theirs, 1)
                    .expect("put");
            }
        });
        assert_eq!(report.judge_calls, 2);
        assert_eq!(report.outdated, want, "{theirs:?}");
        assert_eq!(db.test_note_outdated().expect("rows"), want, "{theirs:?}");
    }
}

/// A later scan saw a newer replacement and published it. The earlier scan
/// finishes last, and its older pair list does not undo that.
#[test]
fn a_scan_that_finishes_last_keeps_what_a_later_scan_judged() {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("oracle.db");
    let db = file_index(&path, &THREE[..2]);
    let report = race(&db, &path, |_, model, _| {
        if model == "judge-a" {
            let mut later = SearchIndex::open(&path).expect("open");
            later
                .insert_test_session("c", REPO, "2026-01-03", "c", "a claim")
                .expect("note");
            later.insert_edges(&[near("a", "c")]).expect("edges");
            let judge = Scripted::default().replaced("a", "b").replaced("a", "c");
            assert_eq!(scan_with(&mut later, &judge).outdated, [row("a", "c")]);
        }
    });
    assert_eq!(report.outdated, [row("a", "c")]);
    assert_eq!(db.test_note_outdated().expect("rows"), [row("a", "c")]);
}

/// A clear drops the flags and keeps the judgments, so a scan that finishes
/// after it publishes exactly what the stored judgments say.
#[test]
fn a_clear_during_a_scan_lands_before_the_swap() {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("oracle.db");
    let mut db = file_index(&path, &THREE[..2]);
    db.replace_note_outdated(&[row("b", "a")]).expect("flags");
    race(&db, &path, |other, _, _| {
        other.clear_note_outdated().expect("clear");
    });
    assert_eq!(db.test_note_outdated().expect("rows"), [row("a", "b")]);
}
