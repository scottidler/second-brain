//! End-to-end guard for `sb borg harvest --force`
//! (`docs/plan/2026-12-23-harvest-force-in-place.md`): publish several
//! sessions, link to their notes from elsewhere in the vault, then force them
//! all with a distiller that names every one differently. Every link must keep
//! resolving, and the one session whose distill fails must keep its note as it
//! was.
//!
//! No session here gets a second note: `cfg!(test)` does not cover integration
//! tests, so removing an extra note would call the installed `rkvr`.

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use borg::config::Config;
use borg::harvest::contract::{BodyMessage, SessionExport};
use borg::harvest::select::SelectionConfig;
use borg::harvest::watermark::{self, WatermarkState};
use borg::harvest::{HarvestOpts, HarvestPlan, plan_harvest, publish};
use borg::types::IngestStatus;

use common::fabric::StubFabric;

/// Session id and the marker its transcript carries for the stub.
const SESSIONS: [(&str, &str); 3] = [
    ("aaaa1111", "marker-alpha"),
    ("bbbb2222", "marker-bravo"),
    ("cccc3333", "marker-charlie"),
];
const FAILING: (&str, &str) = SESSIONS[1];

/// Every `.md` file under `root`.
fn all_notes(root: &Path) -> BTreeSet<PathBuf> {
    let mut out = BTreeSet::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "md") {
                out.insert(path);
            }
        }
    }
    out
}

/// Every `[[stem]]` link in the vault, with the note that holds it, asserting
/// that each one names a note that exists.
fn assert_links_resolve(root: &Path) -> Vec<(PathBuf, String)> {
    let notes = all_notes(root);
    let stems: BTreeSet<&str> = notes.iter().filter_map(|p| p.file_stem()?.to_str()).collect();
    let mut links = Vec::new();
    for note in &notes {
        let text = std::fs::read_to_string(note).unwrap();
        for rest in text.split("[[").skip(1) {
            let (stem, _) = rest.split_once("]]").unwrap();
            assert!(
                stems.contains(stem),
                "{} links to missing note {stem:?}",
                note.display()
            );
            links.push((note.clone(), stem.to_string()));
        }
    }
    links
}

fn frontmatter(text: &str) -> serde_yaml::Mapping {
    let (yaml, _body) = vault::frontmatter::split_raw(text).unwrap();
    serde_yaml::from_str(yaml).unwrap()
}

fn key(text: &str, name: &str) -> String {
    frontmatter(text)
        .get(name)
        .and_then(|v| v.as_str())
        .unwrap()
        .to_string()
}

fn transcripts(round: &str) -> BTreeMap<String, Vec<BodyMessage>> {
    SESSIONS
        .iter()
        .map(|(id, marker)| {
            let message = BodyMessage {
                role: Some("human".to_string()),
                text: Some(format!("{marker}: the {round} transcript")),
                subagent: false,
            };
            (id.to_string(), vec![message])
        })
        .collect()
}

/// Plan and publish every session, as one harvest run over `round`'s
/// transcripts.
async fn harvest(
    config: &Config,
    round: &str,
    force: bool,
    state: WatermarkState,
    state_path: &Path,
) -> (HarvestPlan, WatermarkState, Vec<publish::PublishOutcome>) {
    // Days apart, so each session is its own thread.
    let export = SessionExport {
        schema_version: 1,
        generated_at: None,
        host: None,
        cursor: 42,
        sessions: SESSIONS
            .iter()
            .zip(["02", "04", "06"])
            .map(|((id, _), day)| {
                common::session_record(
                    id,
                    &format!("2026-07-{day}T04:00:00+00:00"),
                    &format!("2026-07-{day}T05:00:00+00:00"),
                    20,
                )
            })
            .collect(),
    };
    let reader = common::FakeReader {
        bulk: export.clone(),
        bodies: transcripts(round),
    };
    let opts = HarvestOpts {
        selection: SelectionConfig::compile(6, &[]).unwrap(),
        thread_window: chrono::Duration::hours(2),
        force,
        fork: false,
        republished: Default::default(),
    };
    let plan = plan_harvest(&reader, export, &opts, &state).await.unwrap();
    assert_eq!(plan.publishable().count(), SESSIONS.len());
    let (state, outcomes) = publish::publish_plan(&reader, config, &plan, state, state_path).await;
    (plan, state, outcomes)
}

#[tokio::test]
async fn a_forced_harvest_updates_every_note_where_it_is() {
    let _sandbox = common::XdgSandbox::new();
    unsafe { std::env::set_var("BORG_DISABLE_NOTIFICATIONS", "1") };
    borg::pipeline::permits::GENERAL_PERMITS.init(4);
    borg::pipeline::permits::HEAVY_PERMITS.init(2);

    let vault_dir = TempDir::new().unwrap();
    let vault = vault_dir.path();
    let staging_dir = TempDir::new().unwrap();
    let config = common::test_config(vault, staging_dir.path());
    let stub = StubFabric::at(&config.fabric.binary);
    let state_path = staging_dir.path().join("harvest-state.json");

    for (_, marker) in SESSIONS {
        stub.reply_for(
            marker,
            &format!("first-{marker}"),
            &format!("First distill of {marker}."),
        );
    }
    let (_, state, outcomes) = harvest(&config, "first", false, WatermarkState::default(), &state_path).await;
    let mut session_notes: BTreeMap<&str, PathBuf> = BTreeMap::new();
    for (id, _) in SESSIONS {
        let outcome = outcomes.iter().find(|o| o.primary_id == id).unwrap();
        assert!(matches!(outcome.result.status, IngestStatus::Completed), "{outcome:?}");
        session_notes.insert(id, PathBuf::from(outcome.result.note_path.as_deref().unwrap()));
    }

    // Notes that link to the session notes, the way digests and entity pages do.
    let stems: Vec<&str> = session_notes
        .values()
        .map(|p| p.file_stem().unwrap().to_str().unwrap())
        .collect();
    std::fs::create_dir_all(vault.join("daily")).unwrap();
    for (name, linked) in [("2026-07-06.md", &stems[..]), ("entity.md", &stems[1..])] {
        let body: String = linked.iter().map(|s| format!("- [[{s}]]\n")).collect();
        std::fs::write(vault.join("daily").join(name), body).unwrap();
    }

    let paths_before = all_notes(vault);
    let links_before = assert_links_resolve(vault);
    assert_eq!(links_before.len(), 5);
    let before: BTreeMap<&str, String> = session_notes
        .iter()
        .map(|(id, path)| (*id, std::fs::read_to_string(path).unwrap()))
        .collect();

    for (_, marker) in SESSIONS {
        stub.reply_for(
            marker,
            &format!("renamed-{marker}"),
            &format!("Second distill of {marker}."),
        );
    }
    stub.fail_for(FAILING.1);
    let (plan, state_after, outcomes) = harvest(&config, "second", true, state.clone(), &state_path).await;

    assert_eq!(
        all_notes(vault),
        paths_before,
        "a forced harvest renames and adds nothing"
    );
    assert_eq!(assert_links_resolve(vault), links_before);
    let failed: Vec<&str> = outcomes
        .iter()
        .filter(|o| matches!(o.result.status, IngestStatus::Failed { .. }))
        .map(|o| o.primary_id.as_str())
        .collect();
    assert_eq!(failed, [FAILING.0], "exactly one session fails");

    let second = transcripts("second");
    for (id, marker) in SESSIONS {
        let now = std::fs::read_to_string(&session_notes[id]).unwrap();
        if id == FAILING.0 {
            assert_eq!(now, before[id], "a degraded distill leaves the note byte-identical");
            assert_eq!(state_after.published.get(id), state.published.get(id));
            continue;
        }
        let thread = plan.threads.iter().find(|t| t.primary_id == id).unwrap();
        let hash = watermark::body_hash(&watermark::thread_body_text(&[(id.to_string(), second[id].clone())]));
        assert!(now.contains(&format!("Second distill of {marker}.")), "{now}");
        assert_ne!(key(&before[id], "trace"), thread.trace_id);
        assert_eq!(key(&now, "trace"), thread.trace_id);
        assert_ne!(key(&before[id], "harvest-body-hash"), hash);
        assert_eq!(key(&now, "harvest-body-hash"), hash);
    }
}
