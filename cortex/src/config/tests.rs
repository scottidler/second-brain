use super::*;

// Suite-wide lock: every test in this crate's test binary that mutates
// `XDG_CONFIG_HOME` (or resolves it indirectly) acquires the SAME
// `crate::testutil::ENV_LOCK` - see that static's doc comment for the race
// this closes.

use crate::testutil::EnvGuard;

#[test]
fn load_inner_defaults_when_primary_config_missing() {
    // cortex-association-sweep design, fail-closed loader:
    // a MISSING config file still defaults (this half of the contract is
    // unchanged - only the present-but-unparseable half hard-errors now).
    let _lock = crate::testutil::lock_env();
    let tmp = tempfile::tempdir().expect("tempdir");
    let _guard = EnvGuard::set("XDG_CONFIG_HOME", tmp.path());
    // No cortex.yml written under tmp/sb/ - the primary path does not exist.

    let config = Config::load_inner(None).expect("missing config must default, not error");
    assert_eq!(config.log_level, "info", "defaulted config carries the default value");
}

#[test]
fn load_inner_fails_loud_on_present_but_unparseable_config() {
    // The fail-closed fix itself: a PRESENT config with a typo'd key must
    // hard-error, never silently fall back to defaults (the old bug -
    // a typo ran the daemon on defaults with zero visible signal).
    let _lock = crate::testutil::lock_env();
    let tmp = tempfile::tempdir().expect("tempdir");
    let _guard = EnvGuard::set("XDG_CONFIG_HOME", tmp.path());

    let sb_root = tmp.path().join("sb");
    std::fs::create_dir_all(&sb_root).expect("create sb config dir");
    // `log-leveel` is a typo'd key that does not exist on `Config`. Config's
    // top-level struct has no `deny_unknown_fields`, so this alone would not
    // trip serde - use genuinely malformed YAML instead, which is the actual
    // failure mode `load_from_file`'s `serde_yaml::from_str` reports.
    std::fs::write(sb_root.join("cortex.yml"), "log-level: [unterminated\n").expect("write malformed cortex.yml");

    let err = Config::load_inner(None).expect_err("a present-but-unparseable config must hard-error");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("cortex.yml"),
        "error should name the config file that failed to load: {msg}"
    );
}

#[test]
fn load_inner_explicit_path_hard_errors_on_unparseable_content() {
    // The explicit `--config <path>` branch already hard-errored before the
    // fail-closed loader; pinning it here so a future refactor of `load_inner` cannot
    // silently regress it back to a warn-and-default.
    let tmp = tempfile::tempdir().expect("tempdir");
    let path = tmp.path().join("explicit.yml");
    std::fs::write(&path, "actions: {association: {threshold: not-a-number}}\n").expect("write");

    let err = Config::load_inner(Some(&path)).expect_err("unparseable explicit config must error");
    assert!(format!("{err:#}").contains("explicit.yml"));
}

#[test]
fn association_config_default_values() {
    let cfg = AssociationConfig::default();
    assert_eq!(cfg.threshold, 0.85);
    assert_eq!(cfg.similarity_source, SimilaritySource::Both);
    assert_eq!(cfg.min_quiescence_secs, 600);
    assert!(cfg.exclude.is_empty());
    // the daemon's own cadence knob, hourly by default (a merge is
    // soft-retire-destructive, so it runs far less often than the
    // read-mostly embed/graph ticks).
    assert_eq!(cfg.interval_secs, 3_600);
}

#[test]
fn association_config_deserializes_interval_secs_kebab_case() {
    let yaml = "interval-secs: 120\n";
    let cfg: AssociationConfig = serde_yaml::from_str(yaml).expect("deserialize");
    assert_eq!(cfg.interval_secs, 120);
}

#[test]
fn association_config_rejects_unknown_field() {
    // deny_unknown_fields on AssociationConfig itself: a typo'd key fails to
    // deserialize even in isolation from the full Config/loader path.
    let yaml = "threshold: 0.9\nsimilarty-source: both\n"; // "similarty" typo
    let err = serde_yaml::from_str::<AssociationConfig>(yaml).expect_err("typo'd key must fail deny_unknown_fields");
    assert!(format!("{err}").contains("unknown field"), "{err}");
}

#[test]
fn association_config_typo_under_full_config_fails_loud() {
    // The end-to-end shape `Config::load_from_file` actually parses: a typo
    // nested under `actions.association` must fail the whole `Config` parse,
    // not just an isolated `AssociationConfig`.
    let yaml = "actions:\n  association:\n    threshhold: 0.9\n"; // "threshhold" typo
    let err = serde_yaml::from_str::<Config>(yaml).expect_err("typo under actions.association must fail");
    assert!(format!("{err}").contains("unknown field"), "{err}");
}

#[test]
fn test_schema_config_default_non_empty() {
    // SchemaConfig::default() must be built from the vault::schema enums, never
    // the empty derived Default that validated nothing.
    let schema = SchemaConfig::default();
    assert!(!schema.types.is_empty());
    assert!(!schema.origins.is_empty());
    assert!(!schema.statuses.is_empty());
    assert!(!schema.methods.is_empty());
}

#[test]
fn test_schema_config_default_matches_enums() {
    use vault::schema::{Method, NoteType, Origin, Status};
    let schema = SchemaConfig::default();
    assert_eq!(schema.types.len(), NoteType::all().len());
    assert_eq!(schema.origins.len(), Origin::all().len());
    assert_eq!(schema.statuses.len(), Status::all().len());
    assert_eq!(schema.methods.len(), Method::all().len());
    // The two newer NoteType variants must flow through.
    assert!(schema.types.contains(&"digest".to_string()));
    assert!(schema.types.contains(&"review".to_string()));
}

#[test]
fn test_embed_kinds_absent_config_disables_claim() {
    // An existing cortex.yml with NO `embed` section must deserialize to the
    // claim-free baseline: summary + transcript-chunk ON, claim OFF. This is
    // the retrieval-gate remediation - claim regressed retrieval and
    // the daemon tick embedded it unconditionally, so absent config must land
    // claim OFF.
    let cfg: Config = serde_yaml::from_str("log-level: info\n").expect("parse minimal config");
    assert!(cfg.embed.kinds.summary, "summary must default ON");
    assert!(cfg.embed.kinds.transcript_chunk, "transcript-chunk must default ON");
    assert!(!cfg.embed.kinds.claim, "claim must default OFF");
}

#[test]
fn test_embed_kinds_explicit_claim_true_enables_claim() {
    // Opting in via config flips claim ON; the other two keep their defaults
    // (container-level #[serde(default)] fills the absent fields).
    let yaml = "embed:\n  kinds:\n    claim: true\n";
    let cfg: Config = serde_yaml::from_str(yaml).expect("parse config with embed.kinds.claim");
    assert!(cfg.embed.kinds.claim, "explicit claim: true must enable claim");
    assert!(cfg.embed.kinds.summary, "summary stays default ON");
    assert!(cfg.embed.kinds.transcript_chunk, "transcript-chunk stays default ON");
}

// --- entity-hub-two-vector-synthesis: graph wikilink stopwords ---------------

#[test]
fn graph_wikilink_stopwords_default_empty() {
    // Code never silently suppresses a link: the default is empty and the
    // shipped `cortex.yml.example` is what seeds the measured offenders.
    assert!(GraphConfig::default().wikilink_stopwords.is_empty());
}

#[test]
fn graph_wikilink_stopwords_deserializes_kebab_case() {
    let yaml = "wikilink-stopwords:\n  - every\n  - brief\n";
    let cfg: GraphConfig = serde_yaml::from_str(yaml).expect("deserialize");
    assert_eq!(cfg.wikilink_stopwords, vec!["every".to_string(), "brief".to_string()]);
}

#[test]
fn graph_wikilink_stopwords_load_under_full_config() {
    // The shape `Config::load_from_file` actually parses.
    let yaml = "graph:\n  wikilink-stopwords:\n    - every\n";
    let cfg: Config = serde_yaml::from_str(yaml).expect("deserialize");
    assert_eq!(cfg.graph.wikilink_stopwords, vec!["every".to_string()]);
}

#[test]
fn graph_config_rejects_unknown_field() {
    // Without deny_unknown_fields a typo'd `wikilink-stopwords` would silently
    // no-op the stopword and a backfill would reinstate every false edge.
    let yaml = "wikilink-stopwrods:\n  - every\n"; // "stopwrods" typo
    let err = serde_yaml::from_str::<GraphConfig>(yaml).expect_err("typo'd key must fail");
    assert!(format!("{err}").contains("unknown field"), "{err}");
}

#[test]
fn graph_typo_under_full_config_fails_loud() {
    let yaml = "graph:\n  wikilink-stopwrods:\n    - every\n";
    let err = serde_yaml::from_str::<Config>(yaml).expect_err("typo under graph: must fail");
    assert!(format!("{err}").contains("unknown field"), "{err}");
}

#[test]
fn entities_config_rejects_unknown_field() {
    let yaml = "max-per-runn: 10\n"; // "runn" typo
    let err = serde_yaml::from_str::<EntitiesConfig>(yaml).expect_err("typo'd key must fail");
    assert!(format!("{err}").contains("unknown field"), "{err}");
}

#[test]
fn entities_typo_under_full_config_fails_loud() {
    let yaml = "entities:\n  max-per-runn: 10\n";
    let err = serde_yaml::from_str::<Config>(yaml).expect_err("typo under entities: must fail");
    assert!(format!("{err}").contains("unknown field"), "{err}");
}

// --- entity-hub-two-vector-synthesis: hub body rendering ---------------------

#[test]
fn entities_render_defaults_are_the_designed_bounds() {
    let cfg = RenderConfig::default();
    assert_eq!(cfg.max_members_per_section, 20);
    assert_eq!(cfg.max_claims_per_member, 3);
    assert_eq!(cfg.summary_byte_budget, 1_200);
    assert_eq!(cfg.max_render_resets_per_run, 20);
    assert_eq!(
        EntitiesConfig::default().render.summary_byte_budget,
        1_200,
        "the nested substruct is defaulted from EntitiesConfig too"
    );
}

#[test]
fn entities_render_deserializes_all_four_kebab_case_keys() {
    // `entities` is FLAT apart from this: `entities.render.*` is a nested
    // substruct, not three loose fields.
    let yaml = "entities:\n  render:\n    max-members-per-section: 5\n    max-claims-per-member: 1\n    summary-byte-budget: 400\n    max-render-resets-per-run: 3\n";
    let cfg: Config = serde_yaml::from_str(yaml).expect("deserialize");
    assert_eq!(cfg.entities.render.max_members_per_section, 5);
    assert_eq!(cfg.entities.render.max_claims_per_member, 1);
    assert_eq!(cfg.entities.render.summary_byte_budget, 400);
    assert_eq!(cfg.entities.render.max_render_resets_per_run, 3);
    // Sibling entities keys keep their defaults.
    assert_eq!(cfg.entities.max_per_run, EntitiesConfig::default().max_per_run);
}

#[test]
fn entities_render_rejects_unknown_field() {
    // A typo'd render key would silently no-op an embedding-window bound or the
    // mass-reset backstop; fail loud instead.
    let yaml = "entities:\n  render:\n    summary-byte-budgett: 400\n";
    let err = serde_yaml::from_str::<Config>(yaml).expect_err("typo under entities.render: must fail");
    assert!(format!("{err}").contains("unknown field"), "{err}");
}

// ---------------------------------------------------------------------------
// Design doc `2026-09-21-staged-tag-proposals.md`: `staging-root` is
// ONE key at the TOP LEVEL, because cortex now has two read-only readers of
// that one directory (the embed loop's transcript source and the sweep's tag
// candidates). Two keys naming one directory can drift.
// ---------------------------------------------------------------------------

/// Parses LITERAL YAML TEXT, not a constructed struct: the whole risk in the
/// hoist is the serde key name. Top-level `Config` does NOT carry
/// `rename_all = "kebab-case"` (it renames per field, as `log-level` does), so
/// without the explicit `#[serde(rename = "staging-root")]` this line would be
/// silently ignored and the default used.
#[test]
fn top_level_staging_root_is_read_by_the_embed_reader() {
    let yaml = "staging-root: ~/x\n";
    let cfg: Config = serde_yaml::from_str(yaml).expect("deserialize");
    assert_ne!(
        cfg.staging_root,
        vault::paths::borg_stages_dir(),
        "the key must be honored, not silently defaulted"
    );
    assert!(
        !cfg.staging_root.to_string_lossy().starts_with('~'),
        "must be tilde-expanded at load, got {}",
        cfg.staging_root.display()
    );
    assert!(cfg.staging_root.ends_with("x"), "got {}", cfg.staging_root.display());
}

/// A leftover `embed.staging-root` from before the hoist must fail LOUDLY
/// rather than being ignored while the default is used. That is what
/// `deny_unknown_fields` on `EmbedConfig` buys.
#[test]
fn leftover_embed_staging_root_is_rejected_by_name() {
    let yaml = "embed:\n  staging-root: ~/x\n";
    let err = serde_yaml::from_str::<Config>(yaml).expect_err("stale embed.staging-root must fail");
    let rendered = format!("{err}");
    assert!(rendered.contains("unknown field"), "{rendered}");
    assert!(rendered.contains("staging-root"), "error must name the key: {rendered}");
}

/// Absent key falls back to borg's own staging default, so the two subsystems
/// agree without the path being hardcoded twice.
#[test]
fn staging_root_defaults_to_borg_stages_dir() {
    let cfg: Config = serde_yaml::from_str("log-level: info\n").expect("deserialize");
    assert_eq!(cfg.staging_root, vault::paths::borg_stages_dir());
}

/// Absent key falls back to borg's own archive default; a set key is read
/// top-level and tilde-expanded.
#[test]
fn archive_root_defaults_to_borg_sources_dir_and_expands_tilde() {
    let cfg: Config = serde_yaml::from_str("log-level: info\n").expect("deserialize");
    assert_eq!(cfg.archive_root, vault::paths::borg_sources_dir());
    let cfg: Config = serde_yaml::from_str("archive-root: ~/arch\n").expect("deserialize");
    assert!(
        !cfg.archive_root.starts_with("~"),
        "tilde must expand: {}",
        cfg.archive_root.display()
    );
    assert!(cfg.archive_root.ends_with("arch"));
}

#[test]
fn intel_config_tolerates_removed_fabric_patterns_and_on_new_note_keys() {
    let yaml = "fabric-patterns: [summarize]\non-new-note: summarize\nbatch-weekly: my_weekly\n";
    let cfg: IntelConfig = serde_yaml::from_str(yaml).expect("stale keys in a deployed cortex.yml must still parse");
    assert_eq!(cfg.batch_weekly.as_deref(), Some("my_weekly"));
}

#[test]
fn stop_timeout_secs_defaults_to_180_and_parses_from_daemon_block() {
    assert_eq!(Config::default().daemon.stop_timeout_secs, 180);
    let cfg: Config = serde_yaml::from_str("daemon:\n  stop-timeout-secs: 240\n").expect("deserialize");
    assert_eq!(cfg.daemon.stop_timeout_secs, 240);
}

#[test]
fn default_stop_budget_holds() {
    assert_eq!(Config::default().stop_budget_shortfall(), None);
}

#[test]
fn stop_budget_names_fabric_timeout_first_on_a_tie_of_120s_defaults() {
    let mut cfg = Config::default();
    cfg.daemon.stop_timeout_secs = 100;
    let shortfall = cfg.stop_budget_shortfall().expect("100 < 120 + 30");
    assert_eq!(shortfall.timeout_key, "fabric.timeout-secs");
    assert_eq!(shortfall.timeout_secs, 120);
    let text = shortfall.to_string();
    assert!(text.contains("daemon.stop-timeout-secs"), "{text}");
    assert!(text.contains("fabric.timeout-secs"), "{text}");
}

#[test]
fn stop_budget_boundary_is_largest_timeout_plus_30() {
    let mut cfg = Config::default();
    cfg.daemon.stop_timeout_secs = 149;
    assert!(cfg.stop_budget_shortfall().is_some(), "149 < 150");
    cfg.daemon.stop_timeout_secs = 150;
    assert_eq!(cfg.stop_budget_shortfall(), None, "150 == 120 + 30");
}

/// Each of the keys, raised alone above the others, is the one named.
#[test]
fn stop_budget_covers_each_timeout() {
    type Raise = fn(&mut Config);
    let cases: [(&str, Raise); 7] = [
        ("fabric.timeout-secs", |c| c.fabric.timeout_secs = 500),
        ("entities.fabric-timeout-secs", |c| c.entities.fabric_timeout_secs = 500),
        ("graph.fact-timeout-secs", |c| c.graph.fact_timeout_secs = 500),
        ("actions.intel.fabric-timeout-secs", |c| {
            c.actions.intel.fabric_timeout_secs = 500
        }),
        ("actions.intel.llm-timeout-secs", |c| {
            c.actions.intel.llm_timeout_secs = 500
        }),
        ("tags.classifier.timeout-secs", |c| c.tags.classifier.timeout_secs = 500),
        ("outdated.timeout-secs", |c| c.outdated.timeout_secs = 500),
    ];
    for (key, raise) in cases {
        let mut cfg = Config::default();
        raise(&mut cfg);
        let shortfall = cfg
            .stop_budget_shortfall()
            .unwrap_or_else(|| panic!("{key} at 500s must trip the guard"));
        assert_eq!(shortfall.timeout_key, key);
        assert_eq!(shortfall.required_secs(), 530);
    }
}

#[test]
fn load_service_config_defaults_when_the_file_is_missing_and_errors_when_unparseable() {
    let dir = tempfile::tempdir().expect("tmpdir");
    let missing = dir.path().join("cortex.yml");
    assert_eq!(
        Config::load_service_config(&missing).unwrap().daemon.stop_timeout_secs,
        180
    );
    std::fs::write(&missing, "daemon: [not, a, map]\n").unwrap();
    assert!(Config::load_service_config(&missing).is_err());
}

#[test]
fn embed_backend_defaults_to_auto() {
    let cfg: Config = serde_yaml::from_str("log-level: info\n").expect("deserialize");
    assert_eq!(cfg.embed.backend, vault::embedding::BackendChoice::Auto);
    assert_eq!(cfg.embed.workers, 0);
}

#[test]
fn embed_backend_parses_case_insensitively() {
    let cfg: Config = serde_yaml::from_str("embed:\n  backend: ONNX\n  workers: 24\n").expect("deserialize");
    assert_eq!(cfg.embed.backend, vault::embedding::BackendChoice::Onnx);
    assert_eq!(cfg.embed.workers, 24);
    let cfg: Config = serde_yaml::from_str("embed:\n  backend: Candle\n").expect("deserialize");
    assert_eq!(cfg.embed.backend, vault::embedding::BackendChoice::Candle);
}

#[test]
fn embed_backend_unknown_value_fails_config_load() {
    let err = serde_yaml::from_str::<Config>("embed:\n  backend: fastembed\n")
        .expect_err("an unknown backend must fail the load")
        .to_string();
    assert!(err.contains("fastembed"), "{err}");
    assert!(err.contains("auto, candle, onnx"), "{err}");
}

#[test]
fn topics_config_defaults_match_the_design_doc() {
    let topics = TopicsConfig::default();
    assert_eq!(
        (topics.k, topics.seed, topics.workers, topics.interval_secs),
        (64, 7, 2, 900)
    );
    assert_eq!(topics.epochs, 5.0);
    let names: Vec<&str> = topics.exclude_types.iter().map(|t| t.as_str()).collect();
    assert_eq!(names, ["entity", "daily", "digest", "review", "system", "moc"]);
}

#[test]
fn topics_config_deserializes_kebab_case_and_note_types() {
    let config: Config =
        serde_yaml::from_str("topics:\n  k: 32\n  interval-secs: 60\n  exclude-types: [entity, session]\n")
            .expect("parse");
    assert_eq!(config.topics.k, 32);
    assert_eq!(config.topics.interval_secs, 60);
    assert_eq!(config.topics.seed, 7, "unset keys keep their default");
    assert_eq!(
        config.topics.exclude_types,
        [vault::schema::NoteType::Entity, vault::schema::NoteType::Session]
    );
}

#[test]
fn topics_config_rejects_an_unknown_field_and_an_unknown_note_type() {
    let typo = serde_yaml::from_str::<Config>("topics:\n  kk: 32\n").expect_err("unknown field");
    assert!(typo.to_string().contains("kk"), "{typo}");
    let bad_type = serde_yaml::from_str::<Config>("topics:\n  exclude-types: [entities]\n").expect_err("unknown type");
    assert!(bad_type.to_string().contains("entities"), "{bad_type}");
}

#[test]
fn the_outdated_scan_is_off_by_default_with_two_judges() {
    let cfg: Config = serde_yaml::from_str("log-level: info\n").expect("deserialize");
    assert!(!cfg.outdated.enabled);
    assert_eq!(cfg.outdated.min_weight, 0.85);
    assert_eq!(cfg.outdated.judge_models, ["gemini-2.5-pro", "claude-sonnet-5"]);
    let cfg: Config = serde_yaml::from_str("outdated:\n  enabled: true\n  judge-models: [one]\n").expect("deserialize");
    assert!(cfg.outdated.enabled);
    assert_eq!(cfg.outdated.judge_models, ["one"]);
    assert_eq!(cfg.outdated.min_weight, 0.85, "an unset key keeps its default");
    assert!(serde_yaml::from_str::<Config>("outdated:\n  judges: [one]\n").is_err());
}

/// Tokio's `interval` panics on a zero period, enabled feature or not.
#[test]
fn a_zero_daemon_interval_is_refused_at_load_by_its_key() {
    let dir = tempfile::tempdir().expect("tmpdir");
    let path = dir.path().join("cortex.yml");
    let load = |key: &str, secs: u64| {
        let (parents, leaf) = key.rsplit_once('.').expect("a nested key");
        let mut yaml = String::new();
        for (depth, parent) in parents.split('.').enumerate() {
            yaml.push_str(&format!("{}{parent}:\n", "  ".repeat(depth)));
        }
        yaml.push_str(&format!("{}{leaf}: {secs}\n", "  ".repeat(key.matches('.').count())));
        std::fs::write(&path, yaml).expect("write");
        [Config::load(Some(&path)), Config::load_service_config(&path)]
    };
    for key in [
        "daemon.poll-interval",
        "daemon.cold-interval-secs",
        "embed.cadence-secs",
        "graph.graph-interval-secs",
        "graph.fact-interval-secs",
        "actions.association.interval-secs",
        "topics.interval-secs",
        "outdated.interval-secs",
        "entities.discover-interval-secs",
    ] {
        for refused in load(key, 0) {
            let message = format!("{:#}", refused.expect_err(key));
            assert!(message.contains(&format!("{key} must be at least 1")), "{message}");
        }
        for loaded in load(key, 1) {
            let intervals = loaded.expect(key).daemon_intervals();
            assert!(intervals.contains(&(key, 1)), "{key}: {intervals:?}");
        }
    }
}

/// An interval added to the daemon without its key would skip the check above.
#[test]
fn every_interval_the_daemon_builds_is_checked() {
    let built = include_str!("../daemon.rs").matches("tokio::time::interval(").count();
    assert_eq!(built, Config::default().daemon_intervals().len());
}
