#![allow(clippy::unwrap_used)]

use super::*;
use clap::Parser;

// Wrap LintArgs in a minimal Parser so we can drive try_parse_from
// without standing up the entire sb CLI tree just to assert clap's
// value-enum validation behaviour.
#[derive(Parser)]
struct LintHarness {
    #[command(flatten)]
    lint: LintArgs,
}

#[derive(Parser)]
struct LinkHarness {
    #[command(flatten)]
    link: LinkArgs,
}

#[derive(Parser)]
struct HubHarness {
    #[command(flatten)]
    hub: HubArgs,
}

#[test]
fn lint_format_rejects_unknown_value() {
    let Err(err) = LintHarness::try_parse_from(["sb", "--format", "yaml"]) else {
        panic!("clap must reject --format yaml at parse time");
    };
    let msg = err.to_string();
    assert!(
        msg.contains("possible values"),
        "expected possible-values hint; got: {msg}"
    );
    assert!(msg.contains("human"), "expected 'human' listed; got: {msg}");
    assert!(msg.contains("json"), "expected 'json' listed; got: {msg}");
}

#[test]
fn lint_format_accepts_human_and_json() {
    let Ok(human) = LintHarness::try_parse_from(["sb", "--format", "human"]) else {
        panic!("--format human must parse");
    };
    assert_eq!(human.lint.format, cortex::opts::LintFormat::Human);
    let Ok(json) = LintHarness::try_parse_from(["sb", "--format", "json"]) else {
        panic!("--format json must parse");
    };
    assert_eq!(json.lint.format, cortex::opts::LintFormat::Json);
}

#[test]
fn lint_format_defaults_to_human() {
    let Ok(parsed) = LintHarness::try_parse_from(["sb"]) else {
        panic!("default parse must succeed");
    };
    assert_eq!(parsed.lint.format, cortex::opts::LintFormat::Human);
}

#[test]
fn link_scan_rejects_unknown_value() {
    let Err(err) = LinkHarness::try_parse_from(["sb", "--scan", "everything"]) else {
        panic!("clap must reject unknown --scan values at parse time");
    };
    let msg = err.to_string();
    assert!(
        msg.contains("possible values"),
        "expected possible-values hint; got: {msg}"
    );
}

#[test]
fn link_scan_accepts_each_variant() {
    for (input, expected) in [
        ("people", cortex::opts::ScanScope::People),
        ("projects", cortex::opts::ScanScope::Projects),
        ("concepts", cortex::opts::ScanScope::Concepts),
        ("all", cortex::opts::ScanScope::All),
    ] {
        let Ok(parsed) = LinkHarness::try_parse_from(["sb", "--scan", input]) else {
            panic!("--scan {input} must parse");
        };
        assert_eq!(parsed.link.scan, expected, "input={input}");
    }
}

#[test]
fn link_scan_defaults_to_all() {
    let Ok(parsed) = LinkHarness::try_parse_from(["sb"]) else {
        panic!("default parse must succeed");
    };
    assert_eq!(parsed.link.scan, cortex::opts::ScanScope::All);
}

// --- entity-hub-two-vector-synthesis: --asymmetry CLI wiring ------

#[test]
fn hub_args_default_to_no_flags() {
    let Ok(parsed) = HubHarness::try_parse_from(["sb"]) else {
        panic!("default parse must succeed");
    };
    assert!(!parsed.hub.apply);
    assert!(!parsed.hub.synthesize);
    assert!(!parsed.hub.asymmetry, "--asymmetry defaults to false");
}

#[test]
fn hub_args_asymmetry_flag_parses_and_threads_into_opts() {
    let Ok(parsed) = HubHarness::try_parse_from(["sb", "--asymmetry"]) else {
        panic!("--asymmetry must parse");
    };
    assert!(parsed.hub.asymmetry);
    assert!(!parsed.hub.apply);
    assert!(!parsed.hub.synthesize);

    let opts: cortex::opts::HubOpts = parsed.hub.into();
    assert!(opts.asymmetry, "the flag threads through HubArgs -> HubOpts");
}

#[test]
fn hub_args_asymmetry_combines_with_apply_and_synthesize_at_parse_time() {
    // Nothing here enforces the read-only contract at the parse layer (that is
    // cortex::hub::run's job - --asymmetry is checked first and short-circuits
    // before any write path). Clap just has to accept the combination.
    let Ok(parsed) = HubHarness::try_parse_from(["sb", "--apply", "--synthesize", "--asymmetry"]) else {
        panic!("combined flags must parse");
    };
    assert!(parsed.hub.apply);
    assert!(parsed.hub.synthesize);
    assert!(parsed.hub.asymmetry);
}

#[derive(Parser)]
struct GraphHarness {
    #[command(flatten)]
    graph: GraphArgs,
}

#[test]
fn graph_rebuild_parses_into_opts_and_conflicts_with_backfill() {
    let parsed = GraphHarness::try_parse_from(["sb", "--rebuild"]).expect("--rebuild parses");
    let opts: opts::GraphOpts = parsed.graph.into();
    assert!(opts.rebuild && !opts.backfill);

    let Err(err) = GraphHarness::try_parse_from(["sb", "--rebuild", "--backfill"]) else {
        panic!("clap must reject --rebuild with --backfill");
    };
    assert_eq!(err.kind(), clap::error::ErrorKind::ArgumentConflict);
}

#[derive(Parser)]
struct OutdatedHarness {
    #[command(flatten)]
    outdated: OutdatedArgs,
}

#[test]
fn outdated_scans_by_default_and_clears_on_request() {
    let parse = |argv: &[&str]| OutdatedHarness::try_parse_from(argv).expect("parse").outdated;
    let clear = |argv: &[&str]| opts::OutdatedOpts::from(&parse(argv)).clear;
    assert!(!clear(&["sb"]));
    assert!(clear(&["sb", "--clear"]));
}

#[derive(Parser)]
struct TopicsHarness {
    #[command(flatten)]
    topics: TopicsArgs,
}

#[test]
fn topics_train_overrides_parse_into_opts() {
    let h = TopicsHarness::try_parse_from(["sb", "--train", "--k", "96", "--seed", "11"]).unwrap();
    let opts: opts::TopicsOpts = (&h.topics).into();
    assert!(opts.train && !opts.clear);
    assert_eq!((opts.k, opts.seed), (Some(96), Some(11)));
    let bare = TopicsHarness::try_parse_from(["sb"]).unwrap();
    let opts: opts::TopicsOpts = (&bare.topics).into();
    assert!(!opts.train && !opts.clear && opts.k.is_none() && opts.seed.is_none());
}

#[test]
fn topics_k_and_seed_require_train_and_clear_conflicts_with_train() {
    for argv in [
        vec!["sb", "--k", "8"],
        vec!["sb", "--seed", "3"],
        vec!["sb", "--clear", "--k", "8"],
        vec!["sb", "--clear", "--seed", "3"],
        vec!["sb", "--train", "--clear"],
    ] {
        assert!(TopicsHarness::try_parse_from(&argv).is_err(), "{argv:?} must not parse");
    }
    assert!(TopicsHarness::try_parse_from(["sb", "--clear"]).unwrap().topics.clear);
    let json = TopicsHarness::try_parse_from(["sb", "--format", "JSON"]).unwrap();
    assert_eq!(json.topics.format, Some(crate::cli::output::Format::Json));
}

#[derive(Parser)]
struct CortexHarness {
    #[command(flatten)]
    cortex: CortexCli,
}

/// A zero interval panics the daemon, so every command refuses it except the
/// two that look at or stop a daemon already running.
#[test]
fn only_daemon_stop_and_status_load_a_zero_interval() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cortex.yml");
    std::fs::write(&path, "daemon:\n  poll-interval: 0\n").unwrap();
    let load = |args: &[&str]| {
        let argv = ["sb", "--config", path.to_str().unwrap()]
            .into_iter()
            .chain(args.iter().copied());
        let Ok(harness) = CortexHarness::try_parse_from(argv) else {
            panic!("must parse: {args:?}");
        };
        harness.cortex.load_config()
    };
    for args in [["daemon", "--stop"], ["daemon", "--status"]] {
        assert_eq!(load(&args).unwrap().daemon.poll_interval, 0, "{args:?}");
    }
    for args in [
        &["daemon"][..],
        &["daemon", "--start"],
        &["daemon", "--install"],
        &["daemon", "--uninstall"],
        &["daemon", "--install", "--status"],
        &["lint"],
    ] {
        let message = format!("{:#}", load(args).expect_err("a zero interval"));
        assert!(message.contains("daemon.poll-interval must be at least 1"), "{message}");
    }
}

/// The two still refuse a file that does not parse.
#[test]
fn daemon_status_refuses_a_config_that_does_not_parse() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cortex.yml");
    std::fs::write(&path, "daemon: [\n").unwrap();
    let argv = ["sb", "--config", path.to_str().unwrap(), "daemon", "--status"];
    let Ok(harness) = CortexHarness::try_parse_from(argv) else {
        panic!("must parse");
    };
    assert!(harness.cortex.load_config().is_err());
}
