//! A replace rewrites the session's note in place: which note it picks, what it
//! carries over, what it saves first, and what it never touches. When it refuses
//! is in `replace/refuse.rs`.

use super::*;

/// A replace leaves one note per session, so it must not link to an older one:
/// `--force` (a fresh prior entry) and a stage-2 replay (a `follows:` carried
/// off the replaced note) both land without the key and the body line.
/// `--fork` keeps the older note, so it keeps the link.
#[tokio::test]
async fn a_replace_writes_no_follows_link() {
    let fork_trace = "hv-f0110w05";
    for (name, replace) in [("fork", false), ("replace", true)] {
        let _sandbox = XdgSandbox::new().await;
        let vault_dir = TempDir::new().unwrap();
        let staging_dir = TempDir::new().unwrap();
        let config = test_config(vault_dir.path(), staging_dir.path());
        let first = publish_session(
            &config,
            "Review CI Workflow",
            "8d6b6ef3",
            "hv-pr10r004",
            ResolveIntent::NewNote,
        )
        .await
        .unwrap();
        let prior_entry = watermark::PublishedEntry {
            note_path: first.note_path.unwrap(),
            n_msgs: 42,
            body_hash: watermark::body_hash(REPLACE_BODY),
            trace: Some("hv-pr10r004".to_string()),
        };
        let forced = publish_session_with_follows(
            &config,
            "Follow-up: more CI work",
            "8d6b6ef3",
            fork_trace,
            ResolveIntent::FollowUp,
            Some(prior_entry),
            replace,
        )
        .await
        .unwrap();
        let forced_path = std::path::PathBuf::from(forced.note_path.unwrap());
        assert_eq!(has_follows(&forced_path), (!replace, !replace), "{name}");

        // On the fork arm this replays a note that carries `follows:` and
        // removes the note it names.
        publish_session_with_follows(
            &config,
            "Follow-up: more CI work",
            "8d6b6ef3",
            fork_trace,
            ResolveIntent::Replay,
            None,
            true,
        )
        .await
        .unwrap();
        assert_eq!(all_notes(vault_dir.path()), vec![forced_path.clone()], "{name}");
        assert_eq!(has_follows(&forced_path), (false, false), "{name}: replay");
    }
}

/// `date:` is what the daily and weekly digests select on, so a replace keeps
/// the replaced note's date while a follow-up and a fork are dated today.
#[tokio::test]
async fn a_replace_keeps_the_original_date() {
    let trace = "hv-da7e0001";
    let cases = [
        ("force", "hv-da7e0002", ResolveIntent::FollowUp, true, true),
        ("fork", "hv-da7e0002", ResolveIntent::FollowUp, false, false),
        ("replay", trace, ResolveIntent::Replay, true, true),
        ("replay --fork", trace, ResolveIntent::Replay, false, true),
    ];
    for (name, second_trace, intent, replace, keeps_date) in cases {
        let _sandbox = XdgSandbox::new().await;
        let vault_dir = TempDir::new().unwrap();
        let staging_dir = TempDir::new().unwrap();
        let config = test_config(vault_dir.path(), staging_dir.path());
        let first = publish_session(&config, "Review CI Workflow", "8d6b6ef3", trace, ResolveIntent::NewNote)
            .await
            .unwrap();
        let first_path = std::path::PathBuf::from(first.note_path.unwrap());
        let raw = std::fs::read_to_string(&first_path).unwrap();
        let today = frontmatter_of(&first_path)
            .get("date")
            .and_then(|v| v.as_str())
            .unwrap()
            .to_string();
        std::fs::write(
            &first_path,
            raw.replacen(&format!("date: {today}"), "date: 2026-07-04", 1),
        )
        .unwrap();

        let second = publish_session_with_follows(
            &config,
            "Review CI Workflow",
            "8d6b6ef3",
            second_trace,
            intent,
            None,
            replace,
        )
        .await
        .unwrap();
        let fm = frontmatter_of(std::path::Path::new(&second.note_path.unwrap()));
        let want = if keeps_date { "2026-07-04" } else { today.as_str() };
        assert_eq!(fm.get("date").and_then(|v| v.as_str()), Some(want), "{name}");
        let ingested = fm.get("ingested").and_then(|v| v.as_str()).unwrap();
        assert!(
            ingested.starts_with(&today),
            "{name}: ingested is the rerun: {ingested}"
        );
    }
}

/// Whether a note carries the `follows:` key and the `**Follows:**` body line.
fn has_follows(path: &std::path::Path) -> (bool, bool) {
    let raw = std::fs::read_to_string(path).unwrap();
    (
        frontmatter_of(path).get("follows").is_some(),
        raw.contains("**Follows:**"),
    )
}

const PRIMARY: &str = "8d6b6ef3";
const FIRST_TRACE: &str = "hv-f1257000";
const NEW_BODY: &str = "human: the same session, cleaned\nassistant: so its hash differs\n";

/// The two ways a session's note is replaced: its name, the trace it runs
/// under, and its intent. A forced harvest gets a new trace, a replay keeps it.
const REPLACES: [(&str, &str, ResolveIntent); 2] = [
    ("forced harvest", "hv-f0rced00", ResolveIntent::FollowUp),
    ("replay", FIRST_TRACE, ResolveIntent::Replay),
];

/// One vault with one published session note in it.
struct Published {
    _sandbox: XdgSandbox,
    vault: TempDir,
    staging: TempDir,
    config: Config,
    note: PathBuf,
}

impl Published {
    async fn new() -> Self {
        let sandbox = XdgSandbox::new().await;
        let vault = TempDir::new().unwrap();
        let staging = TempDir::new().unwrap();
        let config = test_config(vault.path(), staging.path());
        let first = publish_session(
            &config,
            "Review CI Workflow",
            PRIMARY,
            FIRST_TRACE,
            ResolveIntent::NewNote,
        )
        .await
        .unwrap();
        Self {
            _sandbox: sandbox,
            vault,
            staging,
            config,
            note: PathBuf::from(first.note_path.unwrap()),
        }
    }

    /// Publish this session again with `NEW_BODY` and the slug `new-subject`.
    async fn publish(&self, trace: &str, intent: ResolveIntent, replace: bool) -> Result<PathBuf> {
        self.stub().reply("new-subject", "The new summary.");
        let result = self.publish_as_stubbed(trace, intent, replace).await?;
        Ok(PathBuf::from(result.note_path.unwrap()))
    }

    /// Publish this session again with `NEW_BODY` and whatever the stub returns.
    async fn publish_as_stubbed(&self, trace: &str, intent: ResolveIntent, replace: bool) -> Result<IngestResult> {
        let member = session_record(PRIMARY, "2026-07-02T04:51:21+00:00", "2026-07-02T06:08:39+00:00", 42);
        process_session_inner(
            NEW_BODY,
            &[member],
            PRIMARY,
            false,
            vec![],
            IngestMethod::Harvest,
            intent,
            None,
            replace,
            &self.config,
            trace,
        )
        .await
    }

    fn stub(&self) -> StubFabric {
        StubFabric::at(&self.config.fabric.binary)
    }

    /// Write a note at `rel` in the vault, citing this session in `source:`.
    fn cite(&self, rel: &str, frontmatter: &str) -> PathBuf {
        let path = self.vault.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            format!("---\ntitle: Cited\nsource: clyde://{PRIMARY}\n{frontmatter}---\n\nMine.\n"),
        )
        .unwrap();
        path
    }

    /// The copies staged under `trace` of notes a publish overwrote.
    fn copies(&self, trace: &str) -> Vec<Vec<u8>> {
        all_notes(self.staging.path())
            .iter()
            .filter(|p| p.starts_with(self.staging.path().join(trace).join("attachments")))
            .inspect(|p| {
                let name = p.file_name().unwrap().to_str().unwrap();
                let seconds = name.strip_prefix("replaced-").and_then(|n| n.strip_suffix(".md"));
                assert!(seconds.is_some_and(|s| s.parse::<i64>().is_ok()), "{name}");
            })
            .map(|p| std::fs::read(p).unwrap())
            .collect()
    }
}

/// Today's date as the publish stamped it.
fn date_of(path: &Path) -> String {
    frontmatter_of(path)
        .get("date")
        .and_then(|v| v.as_str())
        .unwrap()
        .to_string()
}

/// Rewrite the first `from` in the note at `path`.
fn edit(path: &Path, from: &str, to: &str) {
    let raw = std::fs::read_to_string(path).unwrap();
    assert!(raw.contains(from), "{from:?} not in {raw}");
    std::fs::write(path, raw.replacen(from, to, 1)).unwrap();
}

#[tokio::test]
async fn a_replace_keeps_the_path_and_everything_borg_does_not_own() {
    for (name, trace, intent) in REPLACES {
        let published = Published::new().await;
        let note = &published.note;
        edit(note, &format!("date: {}", date_of(note)), "date: 2026-07-04");
        edit(note, "status: unread", "status: read");
        inject_frontmatter(
            note,
            "custom-field: engineering\n\"review: scope\": team\ncortex-quality-score: 87\n",
        );
        set_tags_on_disk(note, &["ai", "rust"]);
        let old_hash = frontmatter_of(note).get("harvest-body-hash").cloned();

        let landed = published.publish(trace, intent, true).await.unwrap();

        assert_eq!(&landed, note, "{name}: same path");
        assert_eq!(all_notes(published.vault.path()), vec![note.clone()], "{name}");
        let fm = frontmatter_of(note);
        let text = |key: &str| fm.get(key).and_then(|v| v.as_str());
        assert_eq!(text("date"), Some("2026-07-04"), "{name}");
        assert_eq!(text("status"), Some("read"), "{name}");
        assert_eq!(text("custom-field"), Some("engineering"), "{name}");
        assert_eq!(text("review: scope"), Some("team"), "{name}: a key that needs quotes");
        assert_eq!(
            fm.get("cortex-quality-score").and_then(|v| v.as_u64()),
            Some(87),
            "{name}"
        );
        assert_eq!(tags_of(note), ["ai", "rust"], "{name}");
        // The publish itself is new.
        assert_eq!(text("trace"), Some(trace), "{name}");
        assert_eq!(text("slug"), Some("review-ci-workflow"), "{name}");
        assert_ne!(fm.get("harvest-body-hash").cloned(), old_hash, "{name}");
        assert_eq!(
            text("harvest-body-hash"),
            Some(watermark::body_hash(NEW_BODY).as_str()),
            "{name}"
        );
        let raw = std::fs::read_to_string(note).unwrap();
        assert!(raw.contains("The new summary."), "{name}: {raw}");
    }
}

#[tokio::test]
async fn a_replace_finds_a_note_that_moved_during_the_distill() {
    for (name, trace, intent) in REPLACES {
        let published = Published::new().await;
        let notes_dir = published.vault.path().join("notes");
        std::fs::create_dir_all(&notes_dir).unwrap();
        let moved = notes_dir.join(published.note.file_name().unwrap());
        published.stub().move_during_distill(&published.note, &moved);

        let landed = published.publish(trace, intent, true).await.unwrap();

        assert_eq!(landed, moved, "{name}");
        assert_eq!(all_notes(published.vault.path()), vec![moved.clone()], "{name}");
        assert!(std::fs::read_to_string(&moved).unwrap().contains("The new summary."));
    }
}

/// A forced harvest after a `--fork` updates the note the harvest state records,
/// not the fork, which is dated later.
#[tokio::test]
async fn a_forced_harvest_after_a_fork_keeps_the_recorded_notes_path() {
    let published = Published::new().await;
    let fork = published.cite("notes/fork.md", "type: session\ndate: 2099-01-01\ntrace: hv-f0rk0000\n");
    let recorded = watermark::PublishedEntry {
        note_path: String::new(),
        n_msgs: 42,
        body_hash: watermark::body_hash(REPLACE_BODY),
        trace: Some(FIRST_TRACE.to_string()),
    };
    let result = publish_session_with_follows(
        &published.config,
        "New Subject",
        PRIMARY,
        "hv-f0rced00",
        ResolveIntent::FollowUp,
        Some(recorded),
        true,
    )
    .await
    .unwrap();
    assert_eq!(result.note_path.as_deref(), published.note.to_str());
    assert!(!fork.exists(), "one note per session");
}

/// Another writer can bring in a newer note while a replay's model call runs.
#[tokio::test]
async fn a_replay_never_overwrites_a_note_another_trace_wrote_meanwhile() {
    let published = Published::new().await;
    let newer = published.staging.path().join("newer.md");
    let text = format!("---\ntitle: N\nsource: clyde://{PRIMARY}\ntype: session\ntrace: hv-00000002\n---\n\nNewer.\n");
    std::fs::write(&newer, &text).unwrap();
    published.stub().move_during_distill(&newer, &published.note);

    let err = published
        .publish(FIRST_TRACE, ResolveIntent::Replay, true)
        .await
        .unwrap_err();

    assert!(format!("{err:#}").contains("is outdated"), "{err:#}");
    assert_eq!(std::fs::read_to_string(&published.note).unwrap(), text);
}

/// The vault scan does not reach an inbox outside the vault, but the receipt
/// names the note there.
#[tokio::test]
async fn a_replay_finds_its_note_in_an_inbox_outside_the_vault() {
    let mut published = Published::new().await;
    let outside = TempDir::new().unwrap();
    published.config.vault.inbox_path = Some(outside.path().display().to_string());
    std::fs::remove_file(&published.note).unwrap();
    let trace = "hv-0u751de0";
    let conn = receipts::open_default().unwrap();
    receipts::record_received(
        &conn,
        trace,
        IngestMethod::Harvest,
        vault::receipts::ReceiptKind::Session,
        "",
    )
    .unwrap();
    drop(conn);
    let first = published.publish(trace, ResolveIntent::NewNote, false).await.unwrap();
    published.stub().reply("another-subject", "Replayed.");

    let again = published
        .publish_as_stubbed(trace, ResolveIntent::Replay, true)
        .await
        .unwrap();

    assert_eq!(again.note_path.as_deref(), first.to_str());
    assert_eq!(all_notes(outside.path()), vec![first]);
}

/// The distillation of a nightly note is staged before anything that can hang,
/// so a hard timeout does not lose it.
#[tokio::test]
async fn a_new_notes_distillation_is_staged_before_the_note_is_written() {
    let published = Published::new().await;
    let staged = published.staging.path().join("hv-n1947001/distilled.yml");
    let _held = NOTE_WRITE_LOCK.lock().await;
    let publish = published.publish("hv-n1947001", ResolveIntent::FollowUp, false);
    let appears = async {
        while !staged.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    };
    tokio::select! {
        _ = publish => panic!("the write lock is held"),
        found = tokio::time::timeout(std::time::Duration::from_secs(10), appears) => found.expect("staged"),
    }
}

/// Cortex promotes by copy then delete, so a scan can see the same note twice.
/// The two copies share `date:` and `ingested:`, and `inbox/` sorts first.
#[tokio::test]
async fn a_replace_prefers_the_promoted_copy_over_the_one_in_the_inbox() {
    for (name, trace, intent) in REPLACES {
        let published = Published::new().await;
        let notes_dir = published.vault.path().join("notes");
        std::fs::create_dir_all(&notes_dir).unwrap();
        let promoted = notes_dir.join(published.note.file_name().unwrap());
        std::fs::copy(&published.note, &promoted).unwrap();

        let landed = published.publish(trace, intent, true).await.unwrap();

        assert_eq!(landed, promoted, "{name}");
        assert_eq!(all_notes(published.vault.path()), vec![promoted], "{name}");
    }
}

#[tokio::test]
async fn a_replace_saves_the_note_it_overwrites() {
    let fork = ("replay --fork", FIRST_TRACE, ResolveIntent::Replay);
    for (position, (name, trace, intent)) in REPLACES.into_iter().chain([fork]).enumerate() {
        let replace = position < REPLACES.len();
        let published = Published::new().await;
        assert!(
            published.copies(FIRST_TRACE).is_empty(),
            "a new note overwrites nothing"
        );
        if !replace {
            // The fork resolves its note by body hash, which a legacy note lacks.
            let hash = watermark::body_hash(REPLACE_BODY);
            edit(&published.note, &format!("harvest-body-hash: {hash}\n"), "");
        }
        let old = std::fs::read(&published.note).unwrap();

        let landed = published.publish(trace, intent, replace).await.unwrap();

        assert_eq!(landed, published.note, "{name}");
        assert_ne!(std::fs::read(&landed).unwrap(), old, "{name}: rewritten");
        assert_eq!(published.copies(trace), [old], "{name}");
    }
}

#[tokio::test]
async fn a_replace_that_cannot_save_the_note_changes_nothing() {
    for (name, trace, intent) in REPLACES {
        let published = Published::new().await;
        let trace_dir = published.staging.path().join(trace);
        std::fs::create_dir_all(&trace_dir).unwrap();
        // A file where the attachments directory belongs.
        std::fs::write(trace_dir.join("attachments"), "in the way").unwrap();
        let distilled = trace_dir.join("distilled.yml");
        let before = (std::fs::read(&published.note).unwrap(), std::fs::read(&distilled).ok());
        assert_eq!(
            before.1.is_some(),
            trace == FIRST_TRACE,
            "{name}: a replay has one staged"
        );

        let err = published.publish(trace, intent, true).await.unwrap_err();

        assert!(format!("{err:#}").contains("save a copy"), "{name}: {err:#}");
        assert_eq!(std::fs::read(&published.note).unwrap(), before.0, "{name}");
        assert_eq!(std::fs::read(&distilled).ok(), before.1, "{name}");
        assert_eq!(
            all_notes(published.vault.path()),
            vec![published.note.clone()],
            "{name}"
        );
    }
}

/// A hand-written note can cite a session, and a superseded note points at
/// another session's note. Both are dated newer than the session's own note, so
/// only their exclusion keeps the replace off them.
#[tokio::test]
async fn a_replace_ignores_notes_that_are_not_the_sessions_own() {
    for (name, trace, intent) in REPLACES {
        let published = Published::new().await;
        let cited = published.cite("notes/cited.md", "date: 2099-01-01\ntype: note\norigin: assisted\n");
        let superseded = published.cite(
            "notes/merged.md",
            "date: 2099-01-01\ntype: session\nsuperseded-by: survivor\n",
        );
        let survivor = published.vault.path().join("notes/survivor.md");
        std::fs::write(
            &survivor,
            "---\ntitle: Other\nsource: clyde://another\ntype: session\n---\n\nOther.\n",
        )
        .unwrap();
        let before = (std::fs::read(&cited).unwrap(), std::fs::read(&survivor).unwrap());

        let landed = published.publish(trace, intent, true).await.unwrap();

        assert_eq!(landed, published.note, "{name}");
        assert_eq!(
            std::fs::read(&cited).unwrap(),
            before.0,
            "{name}: the cited note is untouched"
        );
        assert_eq!(
            std::fs::read(&survivor).unwrap(),
            before.1,
            "{name}: the chain is not followed"
        );
        assert!(!superseded.exists(), "{name}: a superseded note is an extra");
        assert_eq!(all_notes(published.vault.path()).len(), 3, "{name}");

        // With only those notes left, a replace publishes a new one.
        std::fs::remove_file(&published.note).unwrap();
        let landed = published.publish(trace, intent, true).await.unwrap();
        assert_eq!(landed, published.vault.path().join("inbox/new-subject.md"), "{name}");
        assert_eq!(std::fs::read(&cited).unwrap(), before.0, "{name}: still untouched");
    }
}

#[tokio::test]
async fn a_replay_with_no_note_left_never_takes_an_occupied_filename() {
    // `true` is a plain replay, `false` is `replay --fork`.
    for replace in [true, false] {
        let published = Published::new().await;
        std::fs::remove_file(&published.note).unwrap();
        let inbox = published.vault.path().join("inbox");
        let bare = inbox.join("new-subject.md");
        std::fs::write(&bare, "another session's note").unwrap();

        let landed = published
            .publish(FIRST_TRACE, ResolveIntent::Replay, replace)
            .await
            .unwrap();
        assert_eq!(landed, inbox.join(format!("new-subject--{PRIMARY}.md")));
        assert_eq!(std::fs::read_to_string(&bare).unwrap(), "another session's note");

        // Both names taken: the trace id makes a third one.
        std::fs::write(&landed, "not a session note either").unwrap();
        let third = published
            .publish(FIRST_TRACE, ResolveIntent::Replay, replace)
            .await
            .unwrap();
        assert_eq!(third, inbox.join(format!("new-subject--{PRIMARY}--{FIRST_TRACE}.md")));

        // All three taken: an error, never a silent success.
        std::fs::write(&third, "nor is this one").unwrap();
        let err = published
            .publish(FIRST_TRACE, ResolveIntent::Replay, replace)
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("already holds the filename"), "{err:#}");
        assert_eq!(std::fs::read_to_string(&bare).unwrap(), "another session's note");
        assert_eq!(std::fs::read_to_string(&landed).unwrap(), "not a session note either");
        assert_eq!(std::fs::read_to_string(&third).unwrap(), "nor is this one");
    }
}

/// The note is written before its extras go, so an extra that cannot be removed
/// does not turn a landed note into a failure.
#[tokio::test]
async fn a_replace_that_cannot_remove_an_extra_still_lands() {
    use std::os::unix::fs::PermissionsExt;
    let published = Published::new().await;
    let extra = published.cite("locked/older.md", "date: 2020-01-01\ntype: session\n");
    let locked = extra.parent().unwrap().to_path_buf();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();

    let result = published.publish("hv-f0rced00", ResolveIntent::FollowUp, true).await;

    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(result.unwrap(), published.note);
    assert!(extra.exists(), "the removal must really have failed");
    assert!(
        std::fs::read_to_string(&published.note)
            .unwrap()
            .contains("The new summary.")
    );
}

mod refuse;
