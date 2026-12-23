//! What a replace carries over from the notes it retires, and what it drops.

use super::*;

/// A publish that retires the session's older notes must not link to one of
/// them: `--force` (a fresh prior entry) and a stage-2 replay (a `follows:`
/// carried off the replaced note) both land without the key and the body line.
/// `--fork` keeps the older note, so it keeps the link.
#[tokio::test]
async fn a_replace_that_retires_the_older_notes_writes_no_follows_link() {
    let fork_trace = "hv-f0110w05";
    for (name, retire_prior) in [("fork", false), ("replace", true)] {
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
            false,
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
            false,
            Some(prior_entry),
            retire_prior,
        )
        .await
        .unwrap();
        let forced_path = std::path::PathBuf::from(forced.note_path.unwrap());
        assert_eq!(has_follows(&forced_path), (!retire_prior, !retire_prior), "{name}");

        // On the fork arm this replays a note that carries `follows:` and
        // retires the note it names.
        publish_session_with_follows(
            &config,
            "Follow-up: more CI work",
            "8d6b6ef3",
            fork_trace,
            ResolveIntent::Replay,
            true,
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
    for (name, second_trace, intent, retire_prior, keeps_date) in cases {
        let _sandbox = XdgSandbox::new().await;
        let vault_dir = TempDir::new().unwrap();
        let staging_dir = TempDir::new().unwrap();
        let config = test_config(vault_dir.path(), staging_dir.path());
        let first = publish_session(
            &config,
            "Review CI Workflow",
            "8d6b6ef3",
            trace,
            ResolveIntent::NewNote,
            false,
        )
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
            false,
            None,
            retire_prior,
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
