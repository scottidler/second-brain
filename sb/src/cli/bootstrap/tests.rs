use super::*;
use serial_test::serial;

struct EnvGuard {
    key: &'static str,
    original: Option<std::ffi::OsString>,
}

impl EnvGuard {
    fn set(key: &'static str, value: &Path) -> Self {
        let original = std::env::var_os(key);
        // SAFETY: env mutation is intentional for testing path resolution.
        unsafe { std::env::set_var(key, value) };
        Self { key, original }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        // SAFETY: restoring env to avoid leaking state.
        unsafe {
            match self.original.take() {
                Some(v) => std::env::set_var(self.key, v),
                None => std::env::remove_var(self.key),
            }
        }
    }
}

#[test]
fn patterns_array_matches_source_tree() {
    // The explicit `PATTERNS` array is the only mechanism that installs
    // patterns into `~/.config/sb/patterns` (via `include_str!`), so a
    // `.md` file present in `borg/patterns/` but absent from `PATTERNS`
    // is silently never installed on any bootstrap/deploy-provisioned
    // machine. Compare the actual source tree against the array by name
    // rather than a hardcoded count, so an omission cannot slip through
    // (the count-only check that this replaces let `judge-distillation.md`
    // ship orphaned).
    let patterns_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../borg/patterns");
    let mut on_disk: Vec<String> = std::fs::read_dir(&patterns_dir)
        .expect("read borg/patterns")
        .filter_map(|entry| {
            let name = entry.expect("dir entry").file_name().into_string().ok()?;
            name.ends_with(".md").then_some(name)
        })
        .collect();
    on_disk.sort();

    let mut listed: Vec<String> = PATTERNS.iter().map(|(name, _)| name.to_string()).collect();
    listed.sort();

    assert_eq!(
        on_disk, listed,
        "borg/patterns/*.md and PATTERNS in sb/src/cli/bootstrap.rs are out of sync; \
         every pattern file must be listed so bootstrap installs it"
    );
}

#[test]
#[serial(env_xdg)]
fn extract_writes_all_canonical_assets_when_missing() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let _guard = EnvGuard::set("XDG_CONFIG_HOME", tmp.path());

    extract_canonical_assets(false).expect("extract");

    let root = tmp.path().join("sb");
    for filename in [
        "borg.yml",
        "cortex.yml",
        "oracle.yml",
        "canonical-tags.yml",
        "tag-mapping.yml",
        "tag-proposals.yml",
    ] {
        let path = root.join(filename);
        assert!(path.exists(), "{} should have been written", filename);
    }
    let patterns_dir = root.join("patterns");
    assert!(patterns_dir.is_dir(), "patterns dir should exist");
    for (name, _) in PATTERNS {
        assert!(patterns_dir.join(name).exists(), "{} should have been written", name);
    }
}

#[test]
#[serial(env_xdg)]
fn extract_byte_identical_to_embedded_constants() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let _guard = EnvGuard::set("XDG_CONFIG_HOME", tmp.path());

    extract_canonical_assets(false).expect("extract");

    let root = tmp.path().join("sb");
    let pairs: &[(&str, &str)] = &[
        ("borg.yml", BORG_TEMPLATE),
        ("cortex.yml", CORTEX_TEMPLATE),
        ("oracle.yml", ORACLE_TEMPLATE),
        ("canonical-tags.yml", CANONICAL_TAGS_YML),
        ("tag-mapping.yml", TAG_MAPPING_YML),
        ("tag-proposals.yml", TAG_PROPOSALS_YML),
    ];
    for (filename, expected) in pairs {
        let actual = std::fs::read_to_string(root.join(filename)).expect("read");
        assert_eq!(&actual, expected, "{filename} content mismatch");
    }
    for (filename, expected) in PATTERNS {
        let actual = std::fs::read_to_string(root.join("patterns").join(filename)).expect("read pattern");
        assert_eq!(&actual, expected, "{filename} content mismatch");
    }
}

#[test]
#[serial(env_xdg)]
fn extract_is_idempotent_without_force() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let _guard = EnvGuard::set("XDG_CONFIG_HOME", tmp.path());

    extract_canonical_assets(false).expect("first extract");
    let mutated = "operator-edited-vocabulary";
    let canonical_path = tmp.path().join("sb").join("canonical-tags.yml");
    std::fs::write(&canonical_path, mutated).expect("mutate");

    extract_canonical_assets(false).expect("second extract");

    let after = std::fs::read_to_string(&canonical_path).expect("read");
    assert_eq!(after, mutated, "write-if-missing must preserve operator edits");
}

#[test]
#[serial(env_xdg)]
fn extract_force_overwrites_shared_yaml() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let _guard = EnvGuard::set("XDG_CONFIG_HOME", tmp.path());

    extract_canonical_assets(false).expect("first extract");
    let canonical_path = tmp.path().join("sb").join("canonical-tags.yml");
    std::fs::write(&canonical_path, "stale").expect("mutate");

    extract_canonical_assets(true).expect("forced extract");

    let after = std::fs::read_to_string(&canonical_path).expect("read");
    assert_eq!(
        after, CANONICAL_TAGS_YML,
        "--force must refresh shared YAML from binary"
    );
}

#[test]
#[serial(env_xdg)]
fn extract_force_preserves_templates() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let _guard = EnvGuard::set("XDG_CONFIG_HOME", tmp.path());

    extract_canonical_assets(false).expect("first extract");
    let borg_path = tmp.path().join("sb").join("borg.yml");
    let edited = "telegram:\n  bot-token: secret123";
    std::fs::write(&borg_path, edited).expect("operator edits");

    extract_canonical_assets(true).expect("forced extract");

    let after = std::fs::read_to_string(&borg_path).expect("read");
    assert_eq!(after, edited, "--force must NOT overwrite per-host templates");
}

// Design doc `2026-09-21-staged-tag-proposals.md`: `otto deploy` runs
// `sb bootstrap --force`, so anything in the force-overwrite set is reset on
// every deploy. `tag-proposals.yml` (written by `sb cortex sweep`) and
// `glossary.yml` (written by `sb cortex concept-promote`) are machine-generated
// state, and an always-write there silently reverted every promotion.

#[test]
#[serial(env_xdg)]
fn extract_force_preserves_tag_proposals() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let _guard = EnvGuard::set("XDG_CONFIG_HOME", tmp.path());

    extract_canonical_assets(false).expect("first extract");
    let proposals_path = tmp.path().join("sb").join("tag-proposals.yml");
    let queue = "scanned-at: 2026-09-21T00:00:00Z\nproposals:\n  - tag: ci-cd\n    frequency: 46\n    sources: []\n";
    std::fs::write(&proposals_path, queue).expect("populate queue");

    extract_canonical_assets(true).expect("forced extract");

    let after = std::fs::read_to_string(&proposals_path).expect("read");
    assert_eq!(after, queue, "--force must NOT overwrite the generated proposal queue");
}

#[test]
#[serial(env_xdg)]
fn extract_force_preserves_glossary() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let _guard = EnvGuard::set("XDG_CONFIG_HOME", tmp.path());

    extract_canonical_assets(false).expect("first extract");
    let glossary_path = tmp.path().join("sb").join("glossary.yml");
    let promoted = "concepts:\n  reciprocal-rank-fusion:\n    aliases: [rrf]\n";
    std::fs::write(&glossary_path, promoted).expect("promote a concept");

    extract_canonical_assets(true).expect("forced extract");

    let after = std::fs::read_to_string(&glossary_path).expect("read");
    assert_eq!(after, promoted, "--force must NOT revert a concept promotion");
}

/// Both generated files are still SEEDED on a fresh machine: write-if-missing,
/// not never-write.
#[test]
#[serial(env_xdg)]
fn extract_seeds_generated_state_when_absent() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let _guard = EnvGuard::set("XDG_CONFIG_HOME", tmp.path());

    extract_canonical_assets(true).expect("forced extract on a fresh machine");

    let proposals = std::fs::read_to_string(tmp.path().join("sb").join("tag-proposals.yml")).expect("read proposals");
    assert_eq!(proposals, TAG_PROPOSALS_YML, "fresh machine gets the seed queue");
    let glossary = std::fs::read_to_string(tmp.path().join("sb").join("glossary.yml")).expect("read glossary");
    assert_eq!(glossary, GLOSSARY_YML, "fresh machine gets the seed glossary");
}

// Template-parse guards: the shipped `.example` templates must deserialize as
// the typed subsystem Config, not just be byte-identical to themselves. A
// struct field rename/removal that the byte-identity checks can't see would
// break a fresh `sb bootstrap` at first daemon start; these catch it at test
// time.

#[test]
fn borg_template_parses_as_typed_config() {
    serde_yaml::from_str::<borg::config::Config>(BORG_TEMPLATE)
        .expect("borg.yml.example must parse as borg::config::Config");
}

#[test]
fn cortex_template_parses_as_typed_config() {
    serde_yaml::from_str::<cortex::config::Config>(CORTEX_TEMPLATE)
        .expect("cortex.yml.example must parse as cortex::config::Config");
}

/// The stopword is only useful if the shipped starter config actually carries
/// it: the Rust default is empty by design, so a fresh `sb bootstrap` gets the
/// suppression from THIS file or not at all.
#[test]
fn cortex_template_seeds_the_wikilink_stopwords() {
    let cfg = serde_yaml::from_str::<cortex::config::Config>(CORTEX_TEMPLATE).expect("parse");
    assert_eq!(
        cfg.graph.wikilink_stopwords,
        vec!["every".to_string(), "brief".to_string()],
    );
}

#[test]
fn oracle_template_parses_as_typed_config() {
    serde_yaml::from_str::<oracle::Config>(ORACLE_TEMPLATE).expect("oracle.yml.example must parse as oracle::Config");
}

/// Fail unless `template` spells out every one of `keys` under the dotted
/// `block`. A key left out parses to its default, so parsing alone cannot tell
/// a documented key from a missing one.
fn assert_template_spells(template: &str, block: &str, keys: &[&str]) {
    let root: serde_yaml::Value = serde_yaml::from_str(template).expect("template is YAML");
    let node = block.split('.').try_fold(&root, |node, key| node.get(key));
    for key in keys {
        assert!(
            node.and_then(|n| n.get(*key)).is_some(),
            "template does not spell {block}.{key}"
        );
    }
}

#[test]
fn oracle_template_spells_the_measured_options_at_their_defaults() {
    for (block, keys) in [
        ("retrieval.rerank", &["text"][..]),
        ("retrieval.rerank.extra.graph", &["enabled", "n", "mode", "edge-kinds"]),
        ("retrieval.rerank.extra.bm25", &["enabled", "n", "mode", "note-types"]),
        ("retrieval.outdated", &["enabled"]),
    ] {
        assert_template_spells(ORACLE_TEMPLATE, block, keys);
    }
    let shipped = serde_yaml::from_str::<oracle::Config>(ORACLE_TEMPLATE)
        .expect("parse")
        .retrieval;
    let built_in = oracle::Config::default().retrieval;
    assert_eq!(shipped.rerank.text, built_in.rerank.text);
    assert_eq!(
        format!("{:?}", shipped.rerank.extra),
        format!("{:?}", built_in.rerank.extra)
    );
    assert_eq!(format!("{:?}", shipped.outdated), format!("{:?}", built_in.outdated));
}

#[test]
fn cortex_template_spells_the_outdated_scan_at_its_defaults() {
    assert_template_spells(
        CORTEX_TEMPLATE,
        "outdated",
        &[
            "enabled",
            "min-weight",
            "judge-models",
            "workers",
            "timeout-secs",
            "interval-secs",
        ],
    );
    let shipped = serde_yaml::from_str::<cortex::config::Config>(CORTEX_TEMPLATE).expect("parse");
    assert_eq!(
        format!("{:?}", shipped.outdated),
        format!("{:?}", cortex::config::Config::default().outdated)
    );
}
