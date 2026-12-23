#![allow(clippy::unwrap_used)]
use super::*;
use crate::config::Config;

#[test]
fn test_harvest_config_default_values() {
    let h = HarvestConfig::default();
    assert_eq!(h.mode, HarvestMode::DryRun);
    assert_eq!(h.initial_since, "7d");
    assert_eq!(h.thread_window, "2h");
    // Tuned against the real 2026-07-02 catalog (one-shots <=3,
    // substantive threads >=29); 6 sits in that gap.
    assert_eq!(h.min_msgs, 6);
    // Matches clyde's own --dormant-after default, so an omitted key changes
    // nothing about which sessions export as dormant.
    assert_eq!(h.dormant_after, "7d");
    assert_eq!(h.token_cap, 12_000);
    assert_eq!(h.concurrency, ThreadCount::nproc_over(4));
    assert!(h.exclude_patterns.is_empty());
    assert_eq!(h.model, "");
    // The default clyde binary is an absolute, tilde-expanded path - never
    // the literal "~/..." string (the timer's stripped PATH can't resolve
    // "clyde" bare, and a literal "~" would create a directory named "~").
    assert!(h.clyde_binary.is_absolute());
    assert!(!h.clyde_binary.to_string_lossy().starts_with('~'));
    assert!(h.clyde_binary.ends_with("clyde"));
    // No env-bootstrap out of the
    // box - a fresh install with nothing to bootstrap still gets a valid,
    // complete timer service unit.
    assert!(h.env_bootstrap.is_none());
}

#[test]
fn test_harvest_concurrency_override_parses() {
    for (value, expected) in [("1", ThreadCount::absolute(1)), ("nproc/8", ThreadCount::nproc_over(8))] {
        let config: Config = serde_yaml::from_str(&format!("harvest:\n  concurrency: {value}\n")).expect("parse");
        assert_eq!(config.harvest.concurrency, expected);
    }
    assert!(serde_yaml::from_str::<Config>("harvest:\n  concurrency: 0\n").is_err());
    assert_eq!(ThreadCount::absolute(1).resolve_at_least(1), 1, "no ffmpeg floor");
}

#[test]
fn test_harvest_config_dormant_after_parses() {
    let yaml = "harvest:\n  dormant-after: 1d\n";
    let config: Config = serde_yaml::from_str(yaml).expect("should parse");
    assert_eq!(config.harvest.dormant_after, "1d");
}

#[test]
fn test_harvest_config_env_bootstrap_parses_and_uses_distinct_default() {
    let yaml = r#"
harvest:
  env-bootstrap:
    command: "manifest age decrypt ~/repos/scottidler/keep/.secrets -f env"
    env-file: /run/user/1000/sb-harvest.env
"#;
    let config: Config = serde_yaml::from_str(yaml).expect("should parse");
    let bootstrap = config
        .harvest
        .env_bootstrap
        .as_ref()
        .expect("env-bootstrap should be Some");
    assert_eq!(
        bootstrap.command,
        "manifest age decrypt ~/repos/scottidler/keep/.secrets -f env"
    );
    // Tilde-expanded like DaemonConfig's env-bootstrap, and distinct from the
    // daemon's own borg.env so the timer never clobbers it.
    assert!(bootstrap.env_file.is_absolute());
    assert_eq!(bootstrap.env_file, PathBuf::from("/run/user/1000/sb-harvest.env"));
    assert_ne!(bootstrap.env_file, PathBuf::from("/run/user/1000/borg.env"));
}

/// borg.yml's two `env-bootstrap` blocks (`daemon:` and `harvest:`) both
/// deserialize into the one shared `vault::systemd::EnvBootstrap`, the same
/// type cortex.yml's `daemon.env-bootstrap` uses.
#[test]
fn test_env_bootstrap_blocks_deserialize_into_shared_type() {
    let yaml = r#"
daemon:
  env-bootstrap:
    command: manifest age decrypt ~/repos/scottidler/keep/.secrets -f env
    env-file: /run/user/1000/borg.env
harvest:
  env-bootstrap:
    command: manifest age decrypt ~/repos/scottidler/keep/.secrets -f env
    env-file: /run/user/1000/sb-harvest.env
"#;
    let config: Config = serde_yaml::from_str(yaml).expect("should parse");
    let daemon: Option<vault::systemd::EnvBootstrap> = config.daemon.env_bootstrap;
    let harvest: Option<vault::systemd::EnvBootstrap> = config.harvest.env_bootstrap;
    assert_eq!(
        daemon,
        Some(vault::systemd::EnvBootstrap {
            command: "manifest age decrypt ~/repos/scottidler/keep/.secrets -f env".to_string(),
            env_file: PathBuf::from("/run/user/1000/borg.env"),
        })
    );
    assert_eq!(
        harvest,
        Some(vault::systemd::EnvBootstrap {
            command: "manifest age decrypt ~/repos/scottidler/keep/.secrets -f env".to_string(),
            env_file: PathBuf::from("/run/user/1000/sb-harvest.env"),
        })
    );
}

#[test]
fn test_harvest_mode_resolve_dry_run() {
    // Config default DryRun, no CLI flags -> dry-run (fresh install never
    // publishes unattended).
    assert!(HarvestMode::DryRun.resolve_dry_run(false, false));
    // Config default Live, no CLI flags -> live.
    assert!(!HarvestMode::Live.resolve_dry_run(false, false));

    // --live overrides a DryRun config default (the on-demand live run
    // without flipping harvest.mode).
    assert!(!HarvestMode::DryRun.resolve_dry_run(false, true));
    // --dry-run overrides a Live config default.
    assert!(HarvestMode::Live.resolve_dry_run(true, false));

    // Fail-safe: if both ever arrive (clap conflicts_with normally prevents
    // it), --dry-run wins over --live regardless of config mode.
    assert!(HarvestMode::DryRun.resolve_dry_run(true, true));
    assert!(HarvestMode::Live.resolve_dry_run(true, true));
}

#[test]
fn test_harvest_config_absent_section_defaults() {
    // A borg.yml with NO `harvest:` section at all must still deserialize to
    // the full default HarvestConfig (container `#[serde(default)]` fills
    // the whole struct from HarvestConfig::default()).
    let yaml = r#"
server:
  host: "0.0.0.0"
  port: 8181
"#;
    let config: Config = serde_yaml::from_str(yaml).expect("should parse");
    assert_eq!(config.harvest, HarvestConfig::default());
}

#[test]
fn test_harvest_config_empty_block_defaults() {
    let from_yaml: HarvestConfig = serde_yaml::from_str("{}").expect("parse empty");
    assert_eq!(from_yaml, HarvestConfig::default());
}

#[test]
fn test_harvest_config_full_section_parses() {
    let yaml = r#"
harvest:
  clyde-binary: ~/.cargo/bin/clyde
  initial-since: 30d
  mode: live
  min-msgs: 8
  exclude-patterns:
    - "^sure$"
    - "security review"
  thread-window: 4h
  token-cap: 20000
  model: claude-opus-4-8
"#;
    let config: Config = serde_yaml::from_str(yaml).expect("should parse");
    let h = &config.harvest;
    assert_eq!(h.mode, HarvestMode::Live);
    assert_eq!(h.initial_since, "30d");
    assert_eq!(h.min_msgs, 8);
    assert_eq!(
        h.exclude_patterns,
        vec!["^sure$".to_string(), "security review".to_string()]
    );
    assert_eq!(h.thread_window, "4h");
    assert_eq!(h.token_cap, 20_000);
    assert_eq!(h.model, "claude-opus-4-8");
    assert!(h.clyde_binary.is_absolute());
    assert!(h.clyde_binary.ends_with(".cargo/bin/clyde"));
}

#[test]
fn test_harvest_config_partial_block_defaults_unspecified() {
    // Setting only `mode` must leave every other field at its default -
    // mirrors the DistillConfig partial-block guarantee above.
    let yaml = r#"
harvest:
  mode: live
"#;
    let config: Config = serde_yaml::from_str(yaml).expect("should parse");
    assert_eq!(config.harvest.mode, HarvestMode::Live);
    assert_eq!(config.harvest.initial_since, "7d");
    assert_eq!(config.harvest.thread_window, "2h");
    assert_eq!(config.harvest.min_msgs, 6);
    assert_eq!(config.harvest.token_cap, 12_000);
    assert!(config.harvest.exclude_patterns.is_empty());
}

#[test]
fn test_harvest_config_clyde_binary_tilde_expansion() {
    // A literal "~/..." in YAML must be expanded to a real absolute path at
    // config-load time, never carried through as the three literal chars.
    let yaml = r#"
harvest:
  clyde-binary: ~/repos/scottidler/clyde/target/release/clyde
"#;
    let config: Config = serde_yaml::from_str(yaml).expect("should parse");
    assert!(config.harvest.clyde_binary.is_absolute());
    let path = config.harvest.clyde_binary.to_string_lossy();
    assert!(!path.starts_with('~'), "tilde must be expanded, got {path:?}");
    assert!(path.ends_with("repos/scottidler/clyde/target/release/clyde"));
}
