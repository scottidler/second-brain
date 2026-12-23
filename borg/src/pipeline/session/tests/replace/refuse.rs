//! A degraded distillation never overwrites a session's note.

use super::*;
use vault::receipts::FailureStage;

const REFUSED: &str = "attachments/refused-distilled.yml";

/// `(name, trace, intent, replace)` of every publish that must refuse.
fn refusing() -> impl Iterator<Item = (&'static str, &'static str, ResolveIntent, bool)> {
    REPLACES
        .into_iter()
        .map(|(name, trace, intent)| (name, trace, intent, true))
        .chain([("replay --fork", FIRST_TRACE, ResolveIntent::Replay, false)])
}

/// Drop the note's body hash, as on a legacy note, so `--fork` resolves it by
/// trace although this publish's transcript differs.
fn forget_hash(note: &Path) {
    let hash = watermark::body_hash(REPLACE_BODY);
    edit(note, &format!("harvest-body-hash: {hash}\n"), "");
}

fn assert_quality_blocked(result: &IngestResult, name: &str) -> String {
    assert_eq!(result.failure_stage, Some(FailureStage::QualityBlocked), "{name}");
    let IngestStatus::Failed { reason } = &result.status else {
        panic!("{name}: {:?}", result.status);
    };
    assert!(reason.contains("degraded (fabric-error)"), "{name}: {reason}");
    reason.clone()
}

#[tokio::test]
async fn a_degraded_distill_never_overwrites_a_note() {
    for (name, trace, intent, replace) in refusing() {
        let published = Published::new().await;
        forget_hash(&published.note);
        let distilled = |trace: &str| std::fs::read(published.staging.path().join(trace).join("distilled.yml")).ok();
        let note = std::fs::read(&published.note).unwrap();
        let staged = (distilled(FIRST_TRACE), distilled(trace));
        assert!(staged.0.is_some());
        published.stub().fail();

        let result = published.publish_as_stubbed(trace, intent, replace).await.unwrap();

        let refused = published.staging.path().join(trace).join(REFUSED);
        let reason = assert_quality_blocked(&result, name);
        assert!(reason.contains(refused.to_str().unwrap()), "{name}: {reason}");
        assert_eq!(std::fs::read(&published.note).unwrap(), note, "{name}");
        assert_eq!((distilled(FIRST_TRACE), distilled(trace)), staged, "{name}");
        assert_eq!(
            all_notes(published.vault.path()),
            vec![published.note.clone()],
            "{name}"
        );
        // The rejected distillation is kept, and nothing was overwritten to copy.
        let rejected: Distilled = serde_yaml::from_str(&std::fs::read_to_string(refused).unwrap()).unwrap();
        assert_eq!(
            rejected.meta.validation.fallback_reason.as_deref(),
            Some("fabric-error"),
            "{name}"
        );
        assert!(published.copies(trace).is_empty(), "{name}");
    }
}

/// Staging the rejected distillation is best effort; the refusal is not.
#[tokio::test]
async fn a_refusal_that_cannot_stage_the_distillation_still_refuses() {
    for (name, trace, intent, replace) in refusing() {
        let published = Published::new().await;
        forget_hash(&published.note);
        let trace_dir = published.staging.path().join(trace);
        std::fs::create_dir_all(&trace_dir).unwrap();
        // A file where the attachments directory belongs.
        std::fs::write(trace_dir.join("attachments"), "in the way").unwrap();
        let note = std::fs::read(&published.note).unwrap();
        published.stub().fail();

        let result = published.publish_as_stubbed(trace, intent, replace).await.unwrap();

        let reason = assert_quality_blocked(&result, name);
        assert!(!reason.contains("refused-distilled"), "{name}: {reason}");
        assert_eq!(std::fs::read(&published.note).unwrap(), note, "{name}");
    }
}

/// With no note to protect, a degraded note is better than none: a nightly new
/// session, and a replace whose note is gone.
#[tokio::test]
async fn a_degraded_distill_still_publishes_a_new_session() {
    let nightly = ("nightly", "hv-n1947000", ResolveIntent::NewNote, false);
    for (name, trace, intent, replace) in [nightly].into_iter().chain(refusing()) {
        let published = Published::new().await;
        std::fs::remove_file(&published.note).unwrap();
        published.stub().fail();

        let result = published.publish_as_stubbed(trace, intent, replace).await.unwrap();

        assert!(matches!(result.status, IngestStatus::Completed), "{name}: {result:?}");
        assert!(result.degraded, "{name}");
        assert_eq!(all_notes(published.vault.path()).len(), 1, "{name}");
        assert!(!published.staging.path().join(trace).join(REFUSED).exists(), "{name}");
    }
}

/// The receipt is degraded, but the distillation is not and the old tags are
/// merged in, so the write goes ahead.
#[tokio::test]
async fn a_failed_tag_classifier_does_not_block_a_replace() {
    for (name, trace, intent) in REPLACES {
        let mut published = Published::new().await;
        set_tags_on_disk(&published.note, &["ai", "rust"]);
        // Fails for want of a key, whether or not another test in this process
        // has loaded a tag vocabulary.
        published.config.tags.classifier.classifier = distillers::tags::ClassifierKind::Jev;
        published.config.tags.classifier.api_key = "SB_TEST_NO_SUCH_KEY".to_string();
        published.stub().reply("new-subject", "The new summary.");

        let result = published.publish_as_stubbed(trace, intent, true).await.unwrap();

        assert!(result.degraded, "{name}: the classifier must really have failed");
        assert!(matches!(result.status, IngestStatus::Completed), "{name}: {result:?}");
        let raw = std::fs::read_to_string(&published.note).unwrap();
        assert!(raw.contains("The new summary."), "{name}: {raw}");
        assert_eq!(tags_of(&published.note), ["ai", "rust"], "{name}");
    }
}

/// A nightly run that wrote its note and died before recording it finds that
/// note again by source and body hash, and finishes even when degraded.
#[tokio::test]
async fn crash_recovery_still_completes_when_degraded() {
    let published = Published::new().await;
    let old_hash = watermark::body_hash(REPLACE_BODY);
    edit(&published.note, &old_hash, &watermark::body_hash(NEW_BODY));
    // The retry is a new process, with a new index.
    identity::reset_index_cache_for_tests(published.vault.path());
    published.stub().fail();

    let result = published
        .publish_as_stubbed("hv-re7ry000", ResolveIntent::NewNote, false)
        .await
        .unwrap();

    assert!(matches!(result.status, IngestStatus::Completed), "{result:?}");
    assert!(result.degraded);
    assert_eq!(result.note_path.as_deref(), published.note.to_str());
    assert_eq!(all_notes(published.vault.path()), vec![published.note.clone()]);
    let trace = frontmatter_of(&published.note).get("trace").cloned();
    assert_eq!(trace, Some("hv-re7ry000".into()), "the note was rewritten");
}
