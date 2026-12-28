//! Config-load tests for the `retrieval:` pipeline section.
//!
//! Covers the three cases from
//! `docs/design/2026-06-06-configurable-retrieval-pipeline.md`:
//! an empty config loads to the eval-best default; a fully specified
//! `retrieval:` block round-trips; unknown keys error.

use super::*;

/// An `oracle.yml` with no `retrieval:` block loads to the eval-best
/// built-in default: vector-only, bm25 demoted (weight 0.3) and off,
/// graph weight 0.0 and off, rrf k=60, rerank on, no transform,
/// stub-exclude on.
#[test]
fn empty_config_loads_eval_best_default() {
    let cfg: Config = serde_yaml::from_str("").expect("empty yaml loads");
    let r = &cfg.retrieval;

    assert!(r.methods.vector.enabled, "vector on by default");
    assert_eq!(r.methods.vector.top_k, 50);

    assert!(!r.methods.bm25.enabled, "bm25 off by default");
    assert_eq!(r.methods.bm25.weight, 0.3);

    assert!(!r.methods.graph.enabled, "graph off by default");
    assert_eq!(r.methods.graph.weight, 0.0, "graph demoted out of fusion");
    assert_eq!(r.methods.graph.hops, 2);
    assert_eq!(r.methods.graph.edge_kinds, vec!["wikilink".to_string()]);

    assert_eq!(r.fusion.method, FusionMethod::Rrf);
    assert_eq!(r.fusion.k, vault::search::RRF_K);

    assert!(r.rerank.enabled, "rerank on by default");
    assert_eq!(r.rerank.method, RerankMethod::CrossEncoder);
    assert_eq!(r.rerank.input_k, 50);
    assert_eq!(r.rerank.latency_budget_ms, 1500);

    assert!(!r.query_transform.enabled, "transform off by default");
    assert_eq!(r.query_transform.method, TransformMethod::Hyde);
    assert_eq!(r.query_transform.variants, 3);

    assert!(r.exclude.stub, "stub-exclude on by default");
    assert_eq!(r.exclude.min_body_chars, 0);
}

/// A config that omits `retrieval:` entirely but sets other fields still
/// gets the full default pipeline (the field is `#[serde(default)]`).
#[test]
fn config_without_retrieval_block_defaults_pipeline() {
    let yaml = "inbound-recompute-interval-secs: 600\n";
    let cfg: Config = serde_yaml::from_str(yaml).expect("loads");
    assert!(cfg.retrieval.methods.vector.enabled);
    assert!(!cfg.retrieval.methods.bm25.enabled);
}

/// A fully specified `retrieval:` block round-trips every field.
#[test]
fn full_retrieval_block_round_trips() {
    let yaml = r#"
retrieval:
  methods:
    vector:
      enabled: true
      top-k: 75
    bm25:
      enabled: true
      top-k: 40
      weight: 0.5
    graph:
      enabled: true
      top-k: 30
      weight: 0.2
      hops: 1
      hop-decay: 0.25
      min-edge-weight: 0.1
      edge-kinds: [wikilink, semantic]
  fusion:
    method: rrf
    k: 42
  rerank:
    enabled: true
    method: cross-encoder
    model: ms-marco-MiniLM-L6-v2
    input-k: 25
    latency-budget-ms: 800
  query-transform:
    enabled: true
    method: multi-query
    pattern: hyde
    model: llama3
    variants: 5
  exclude:
    stub: false
    min-body-chars: 120
"#;
    let cfg: Config = serde_yaml::from_str(yaml).expect("full block loads");
    let r = &cfg.retrieval;

    assert!(r.methods.vector.enabled);
    assert_eq!(r.methods.vector.top_k, 75);
    assert!(r.methods.bm25.enabled);
    assert_eq!(r.methods.bm25.top_k, 40);
    assert_eq!(r.methods.bm25.weight, 0.5);
    assert!(r.methods.graph.enabled);
    assert_eq!(r.methods.graph.top_k, 30);
    assert_eq!(r.methods.graph.weight, 0.2);
    assert_eq!(r.methods.graph.hops, 1);
    assert_eq!(r.methods.graph.hop_decay, 0.25);
    assert_eq!(r.methods.graph.min_edge_weight, 0.1);
    assert_eq!(
        r.methods.graph.edge_kinds,
        vec!["wikilink".to_string(), "semantic".to_string()]
    );

    assert_eq!(r.fusion.k, 42);

    assert!(r.rerank.enabled);
    assert_eq!(r.rerank.model, "ms-marco-MiniLM-L6-v2");
    assert_eq!(r.rerank.input_k, 25);
    assert_eq!(r.rerank.latency_budget_ms, 800);

    assert!(r.query_transform.enabled);
    assert_eq!(r.query_transform.method, TransformMethod::MultiQuery);
    assert_eq!(r.query_transform.pattern, "hyde");
    assert_eq!(r.query_transform.model, "llama3");
    assert_eq!(r.query_transform.variants, 5);

    assert!(!r.exclude.stub);
    assert_eq!(r.exclude.min_body_chars, 120);
}

/// A partial block fills the rest from defaults: only `bm25.enabled` is
/// set, everything else (including vector) keeps its default.
#[test]
fn partial_retrieval_block_fills_defaults() {
    let yaml = r#"
retrieval:
  methods:
    bm25:
      enabled: true
"#;
    let cfg: Config = serde_yaml::from_str(yaml).expect("partial block loads");
    assert!(cfg.retrieval.methods.bm25.enabled, "explicit field honored");
    assert_eq!(cfg.retrieval.methods.bm25.weight, 0.3, "unspecified field defaulted");
    assert!(cfg.retrieval.methods.vector.enabled, "untouched method defaulted on");
}

/// An unknown key under `retrieval:` is a typo and must error, not be
/// silently ignored (the section is hand-edited operator config).
#[test]
fn unknown_retrieval_key_errors() {
    let yaml = r#"
retrieval:
  bogus-key: true
"#;
    let err = serde_yaml::from_str::<Config>(yaml);
    assert!(err.is_err(), "unknown retrieval key must error: {err:?}");
}

/// An unknown key inside a nested method block must also error.
#[test]
fn unknown_nested_key_errors() {
    let yaml = r#"
retrieval:
  methods:
    vector:
      enabledd: true
"#;
    let err = serde_yaml::from_str::<Config>(yaml);
    assert!(err.is_err(), "unknown nested key must error: {err:?}");
}

/// Regression: a derived `Default` yielded `inbound_recompute_interval_secs =
/// 0`, and `tokio::time::interval(0)` panics. The manual `impl Default` must
/// agree with the empty-YAML deserialize path, and the value must be non-zero.
#[test]
fn default_matches_empty_yaml_and_is_nonzero() {
    let from_default = Config::default();
    let from_empty: Config = serde_yaml::from_str("{}").expect("empty yaml loads");
    assert_eq!(
        from_default.inbound_recompute_interval_secs, from_empty.inbound_recompute_interval_secs,
        "Config::default() must agree with deserialize of `{{}}`"
    );
    assert!(
        from_default.inbound_recompute_interval_secs > 0,
        "interval must be non-zero or tokio::time::interval panics"
    );
}

#[test]
fn llm_api_keys_parse_per_vendor() {
    let cfg: Config = serde_yaml::from_str(
        "llm:\n  api-keys:\n    anthropic: ESCOTE_ANTHROPIC_API_KEY\n    gemini: GEMINI_API_KEY\n",
    )
    .expect("llm block loads");
    assert_eq!(
        cfg.llm.api_keys.get(vault::fabric::Vendor::Anthropic),
        Some("ESCOTE_ANTHROPIC_API_KEY")
    );
    assert_eq!(
        cfg.llm.api_keys.get(vault::fabric::Vendor::Gemini),
        Some("GEMINI_API_KEY")
    );
}

#[test]
fn llm_block_absent_is_an_empty_key_map() {
    let cfg: Config = serde_yaml::from_str("").expect("empty yaml loads");
    assert!(cfg.llm.api_keys.is_empty());
}

#[test]
fn llm_unknown_key_errors() {
    let err = serde_yaml::from_str::<Config>("llm:\n  api-key: ESCOTE_ANTHROPIC_API_KEY\n")
        .expect_err("oracle's llm block has no api-key");
    assert!(err.to_string().contains("api-key"), "{err}");
}

#[test]
fn inference_block_absent_is_auto_with_default_threads() {
    let cfg: Config = serde_yaml::from_str("{}").expect("empty yaml");
    assert_eq!(cfg.inference.backend, vault::embedding::BackendChoice::Auto);
    assert_eq!(cfg.inference.threads, 0);
}

#[test]
fn inference_block_parses_backend_case_insensitively() {
    let cfg: Config = serde_yaml::from_str("inference:\n  backend: Candle\n  threads: 4\n").expect("parse");
    assert_eq!(cfg.inference.backend, vault::embedding::BackendChoice::Candle);
    assert_eq!(cfg.inference.threads, 4);
}

#[test]
fn inference_unknown_backend_fails_config_load() {
    let err = serde_yaml::from_str::<Config>("inference:\n  backend: gpu\n")
        .expect_err("an unknown backend must fail the load")
        .to_string();
    assert!(err.contains("gpu"), "{err}");
    assert!(err.contains("auto, candle, onnx"), "{err}");
}

#[test]
fn inference_unknown_key_fails_config_load() {
    let err = serde_yaml::from_str::<Config>("inference:\n  workers: 4\n")
        .expect_err("a typo'd inference key must fail the load")
        .to_string();
    assert!(err.contains("workers"), "{err}");
}

#[test]
fn vector_kind_offsets_default_to_zero_and_parse_kebab_case() {
    let cfg: Config = serde_yaml::from_str("").expect("empty yaml loads");
    assert_eq!(cfg.retrieval.methods.vector.kind_offsets, KindOffsets::default());

    let cfg: Config = serde_yaml::from_str(
        "retrieval:\n  methods:\n    vector:\n      kind-offsets:\n        transcript-chunk: 0.05\n",
    )
    .expect("kind-offsets loads");
    let o = cfg.retrieval.methods.vector.kind_offsets;
    assert_eq!((o.summary, o.transcript_chunk, o.claim), (0.0, 0.05, 0.0));

    let bad = "retrieval:\n  methods:\n    vector:\n      kind-offsets:\n        transcript_chunk: 0.05\n";
    assert!(
        serde_yaml::from_str::<Config>(bad).is_err(),
        "snake_case key must be rejected"
    );
}

/// The recorded verdict is `ship` (confirm delta +0.1507, CI lower bound
/// +0.0860, p95 803 ms against a 1500 ms budget): absent, empty and partial
/// `rerank:` blocks resolve enabled, and an explicit `enabled: false` always
/// turns it off, alone or beside other keys.
#[test]
fn rerank_default_matches_verdict() {
    let enabled = |yaml: &str| -> bool {
        let cfg: Config = serde_yaml::from_str(yaml).expect("config loads");
        cfg.retrieval.rerank.enabled
    };

    assert!(enabled(""), "absent retrieval block");
    assert!(enabled("retrieval: {}"), "absent rerank block");
    assert!(enabled("retrieval:\n  rerank: {}"), "empty rerank block");
    assert!(
        enabled("retrieval:\n  rerank:\n    input-k: 25"),
        "partial block without enabled"
    );
    assert!(
        enabled("retrieval:\n  rerank:\n    latency-budget-ms: 800"),
        "partial block without enabled"
    );
    assert!(enabled("retrieval:\n  rerank:\n    enabled: true"));

    assert!(!enabled("retrieval:\n  rerank:\n    enabled: false"));
    assert!(
        !enabled("retrieval:\n  rerank:\n    enabled: false\n    input-k: 25"),
        "explicit false wins beside other keys"
    );
}

/// The graph scorer defaults to `bfs` with the PPR keys at their documented
/// defaults; `algorithm: ppr` and the `ppr-*` keys parse kebab-case; an
/// unknown algorithm or a snake_case key fails the load.
#[test]
fn graph_algorithm_defaults_to_bfs_and_parses_ppr_keys() {
    let cfg: Config = serde_yaml::from_str("").expect("empty yaml loads");
    let g = &cfg.retrieval.methods.graph;
    assert_eq!(g.algorithm, GraphAlgorithm::Bfs);
    assert!(!g.enabled, "graph stays off by default");
    assert_eq!((g.ppr_alpha, g.ppr_epsilon, g.ppr_max_pushes), (0.15, 1e-4, 20_000));
    assert!(g.ppr_params().validate().is_ok(), "the defaults are valid PPR params");

    let cfg: Config = serde_yaml::from_str(
        "retrieval:\n  methods:\n    graph:\n      algorithm: ppr\n      ppr-alpha: 0.3\n      ppr-epsilon: 0.001\n      ppr-max-pushes: 500\n",
    )
    .expect("ppr block loads");
    let g = &cfg.retrieval.methods.graph;
    assert_eq!(g.algorithm, GraphAlgorithm::Ppr);
    assert_eq!(
        g.ppr_params(),
        vault::search::PprParams {
            alpha: 0.3,
            epsilon: 0.001,
            max_pushes: 500
        }
    );

    for bad in [
        "retrieval:\n  methods:\n    graph:\n      algorithm: pagerank\n",
        "retrieval:\n  methods:\n    graph:\n      ppr_alpha: 0.3\n",
    ] {
        assert!(serde_yaml::from_str::<Config>(bad).is_err(), "{bad:?} must be rejected");
    }
}

/// No `serve-log:` block records every call and keeps every row.
#[test]
fn serve_log_defaults_on_and_keeps_every_row() {
    for yaml in ["", "serve-log: {}"] {
        let cfg: Config = serde_yaml::from_str(yaml).expect("loads");
        assert!(cfg.serve_log.enabled, "{yaml:?}");
        assert_eq!(cfg.serve_log.retention_days, 0, "{yaml:?}");
    }
    assert!(Config::default().serve_log.enabled);
}

#[test]
fn serve_log_block_parses_and_refuses_unknown_keys() {
    let cfg: Config = serde_yaml::from_str("serve-log: {enabled: false, retention-days: 30}").expect("loads");
    assert!(!cfg.serve_log.enabled);
    assert_eq!(cfg.serve_log.retention_days, 30);
    let err = serde_yaml::from_str::<Config>("serve-log: {retention: 30}").expect_err("unknown key");
    assert!(err.to_string().contains("unknown field `retention`"), "{err}");
}

/// No `extra:` block adds no candidate; the graph source's own keys parse
/// kebab-case beside the other rerank keys, and an unknown one fails the load.
#[test]
fn rerank_extra_graph_defaults_off_and_parses() {
    for yaml in [
        "",
        "retrieval:\n  rerank: {input-k: 25}",
        "retrieval:\n  rerank:\n    extra: {graph: {}}",
    ] {
        let cfg: Config = serde_yaml::from_str(yaml).expect("loads");
        let graph = &cfg.retrieval.rerank.extra.graph;
        assert!(!graph.enabled, "{yaml:?}");
        assert_eq!((graph.n, graph.mode), (10, ExtraMode::Substitute), "{yaml:?}");
        assert_eq!(graph.edge_kinds, ["wikilink"], "{yaml:?}");
    }

    let cfg: Config = serde_yaml::from_str(
        "retrieval:\n  rerank:\n    extra:\n      graph: {enabled: true, n: 5, mode: additive, edge-kinds: [wikilink, semantic]}\n",
    )
    .expect("full block loads");
    let graph = &cfg.retrieval.rerank.extra.graph;
    assert!(graph.enabled && cfg.retrieval.rerank.enabled);
    assert_eq!((graph.n, graph.mode), (5, ExtraMode::Additive));
    assert_eq!(graph.edge_kinds, ["wikilink", "semantic"]);

    for bad in [
        "retrieval:\n  rerank:\n    extra: {graph: {edge_kinds: [semantic]}}",
        "retrieval:\n  rerank:\n    extra: {graph: {mode: replace}}",
        "retrieval:\n  rerank:\n    extra: {grpah: {enabled: true}}",
    ] {
        assert!(serde_yaml::from_str::<Config>(bad).is_err(), "{bad:?} must be rejected");
    }
}

#[test]
fn rerank_text_defaults_to_summary_and_parses() {
    for (yaml, want) in [
        ("", RerankText::Summary),
        ("retrieval:\n  rerank: {input-k: 25}", RerankText::Summary),
        ("retrieval:\n  rerank: {text: summary}", RerankText::Summary),
        ("retrieval:\n  rerank: {text: matched}", RerankText::Matched),
    ] {
        let cfg: Config = serde_yaml::from_str(yaml).expect("loads");
        assert_eq!(cfg.retrieval.rerank.text, want, "{yaml:?}");
        assert!(cfg.retrieval.rerank.enabled, "{yaml:?}");
    }
    assert!(serde_yaml::from_str::<Config>("retrieval:\n  rerank: {text: chunk}").is_err());
}

#[test]
fn rerank_extra_bm25_defaults_off_and_parses() {
    for yaml in ["", "retrieval:\n  rerank:\n    extra: {bm25: {}}"] {
        let cfg: Config = serde_yaml::from_str(yaml).expect("loads");
        let bm25 = &cfg.retrieval.rerank.extra.bm25;
        assert!(!bm25.enabled, "{yaml:?}");
        assert_eq!((bm25.n, bm25.mode), (10, ExtraMode::Substitute), "{yaml:?}");
        assert_eq!(bm25.note_types, [NoteType::Session], "{yaml:?}");
    }

    let cfg: Config = serde_yaml::from_str(
        "retrieval:\n  rerank:\n    extra:\n      bm25: {enabled: true, n: 5, mode: additive, note-types: [session, meeting]}\n",
    )
    .expect("full block loads");
    let extra = &cfg.retrieval.rerank.extra;
    assert!(extra.bm25.enabled && !extra.graph.enabled);
    assert_eq!((extra.bm25.n, extra.bm25.mode), (5, ExtraMode::Additive));
    assert_eq!(extra.bm25.note_types, [NoteType::Session, NoteType::Meeting]);

    for bad in [
        "retrieval:\n  rerank:\n    extra: {bm25: {note_types: [session]}}",
        "retrieval:\n  rerank:\n    extra: {bm25: {note-types: [sesion]}}",
    ] {
        assert!(serde_yaml::from_str::<Config>(bad).is_err(), "{bad:?} must be rejected");
    }
}

#[test]
fn the_outdated_filter_parses_and_refuses_an_unknown_key() {
    let parse = |yaml: &str| serde_yaml::from_str::<Config>(yaml);
    assert!(!parse("retrieval: {}").expect("parse").retrieval.outdated.enabled);
    let on = parse("retrieval:\n  outdated:\n    enabled: true\n").expect("parse");
    assert!(on.retrieval.outdated.enabled);
    assert!(parse("retrieval:\n  outdated:\n    drop: true\n").is_err());
}
