use eyre::{Context, Result};
use serde::Deserialize;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct Config {
    pub vault: VaultConfig,
    #[serde(rename = "log-level")]
    pub log_level: String,
    pub schema: SchemaConfig,
    pub actions: ActionsConfig,
    pub state: StateConfig,
    pub daemon: DaemonConfig,
    pub migrations: Vec<MigrationConfig>,
    pub llm: LlmConfig,
    pub sweep: SweepConfig,
    pub backfill: BackfillConfig,
    pub fabric: FabricConfig,
    pub embed: EmbedConfig,
    pub graph: GraphConfig,
    pub entities: EntitiesConfig,
    pub topics: TopicsConfig,
    pub outdated: OutdatedConfig,
    pub tags: TagsSection,
    /// Root of borg's per-trace staging directories. cortex reads
    /// `<staging-root>/<trace>/distilled.yml` READ-ONLY from two places: the
    /// embed loop's transcript source for Video/Article notes
    /// (2026-07-07-distillation-output-restore) and the sweep's
    /// open-vocabulary tag candidates (2026-09-21-staged-tag-proposals).
    /// It is one directory, so it is one key: it was `embed.staging-root`
    /// until the second reader arrived. Defaults to borg's own
    /// `vault::paths::borg_stages_dir()`; an operator who overrode borg's
    /// `staging.root` must point this at the same directory. borg remains the
    /// sole staging writer.
    ///
    /// The explicit `rename` is load-bearing: `EmbedConfig` carries
    /// `rename_all = "kebab-case"` but top-level `Config` does NOT - it renames
    /// per field, as `log-level` does. Without it the YAML key would silently
    /// be `staging_root` and a `staging-root:` line would be ignored.
    #[serde(
        rename = "staging-root",
        deserialize_with = "vault::paths::deserialize_tilde_pathbuf"
    )]
    pub staging_root: PathBuf,
    /// Root of borg's durable per-trace source archive
    /// (2026-10-14-note-sources-intent-tools-channels). The embed loop reads a
    /// Video/Article transcript from `<archive-root>/<trace>/distilled.yml`
    /// FIRST and falls back to `staging-root`, so a trace swept out of staging
    /// still embeds. Defaults to borg's `archive.root` default,
    /// `vault::paths::borg_sources_dir()`. Read-only here; borg is the sole
    /// writer. Same explicit `rename` reason as `staging-root`.
    #[serde(
        rename = "archive-root",
        deserialize_with = "vault::paths::deserialize_tilde_pathbuf"
    )]
    pub archive_root: PathBuf,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            vault: VaultConfig::default(),
            log_level: "info".to_string(),
            schema: SchemaConfig::default(),
            actions: ActionsConfig::default(),
            state: StateConfig::default(),
            daemon: DaemonConfig::default(),
            migrations: Vec::new(),
            llm: LlmConfig::default(),
            sweep: SweepConfig::default(),
            backfill: BackfillConfig::default(),
            fabric: FabricConfig::default(),
            embed: EmbedConfig::default(),
            graph: GraphConfig::default(),
            entities: EntitiesConfig::default(),
            topics: TopicsConfig::default(),
            outdated: OutdatedConfig::default(),
            tags: TagsSection::default(),
            staging_root: vault::paths::borg_stages_dir(),
            archive_root: vault::paths::borg_sources_dir(),
        }
    }
}

/// Knobs for `cortex entities --discover` (graph-augmented-memory):
/// an off-hot-path LLM pass that proposes new glossary entries into
/// `entity-proposals.yml`. Bounded by `max_per_run` (notes per pass) so a
/// backlog never fans unbounded LLM calls; daemon cadence defaults to daily.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, rename_all = "kebab-case", deny_unknown_fields)]
pub struct EntitiesConfig {
    /// Fabric pattern that extracts entity names from a note body.
    pub fabric_pattern: String,
    /// Max ingested notes processed per discovery run (bounds LLM cost).
    pub max_per_run: usize,
    /// Truncate each note body to this many tokens before extraction.
    pub max_input_tokens: usize,
    /// Per-call fabric timeout (seconds).
    pub fabric_timeout_secs: u64,
    /// Daemon cadence (seconds) for the discovery tick. Default 86_400 (daily):
    /// vocabulary grows slowly and the pass is LLM-bound.
    pub discover_interval_secs: u64,
    /// Bounds on the deterministic hub-body renderer (`sb cortex hub
    /// --synthesize --apply`).
    pub render: RenderConfig,
}

impl Default for EntitiesConfig {
    fn default() -> Self {
        Self {
            fabric_pattern: "extract-entities".to_string(),
            max_per_run: 50,
            max_input_tokens: 4_000,
            fabric_timeout_secs: 120,
            discover_interval_secs: 86_400,
            render: RenderConfig::default(),
        }
    }
}

/// Knobs for `sb cortex topics` (`docs/plan/2026-11-14-topic-map.md`):
/// spherical k-means over in-scope summary vectors, frozen centroids,
/// assignment of new notes against them. There is no `enabled` flag: until an
/// operator runs `--train` there is no generation and nothing runs.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, rename_all = "kebab-case", deny_unknown_fields)]
pub struct TopicsConfig {
    /// Topics per generation. Read by `--train` only; a stored generation
    /// keeps the `k` it was trained with.
    pub k: usize,
    /// Training seed, recorded with every generation.
    pub seed: u64,
    /// Passes over the training rows.
    pub epochs: f64,
    /// Rayon threads in the pool built for one `--train` call. Never the
    /// global pool and never the embed inference pool.
    pub workers: usize,
    /// Daemon cadence (seconds) for the assign tick.
    pub interval_secs: u64,
    /// Note types that never get a topic. Generated and aggregate notes
    /// (hubs, daily notes, digests) form topics of their own and carry no
    /// tags to label them.
    pub exclude_types: Vec<vault::schema::NoteType>,
}

impl Default for TopicsConfig {
    fn default() -> Self {
        use vault::schema::NoteType;
        Self {
            k: 64,
            seed: 7,
            epochs: 5.0,
            workers: 2,
            interval_secs: 900,
            exclude_types: vec![
                NoteType::Entity,
                NoteType::Daily,
                NoteType::Digest,
                NoteType::Review,
                NoteType::System,
                NoteType::Moc,
            ],
        }
    }
}

/// Knobs for the staleness scan (`cortex::outdated`,
/// `docs/plan/2026-12-27-oracle-measured-experiments.md`): which session notes
/// a later session of the same repo replaced, by LLM judges.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, rename_all = "kebab-case", deny_unknown_fields)]
pub struct OutdatedConfig {
    /// Run the scan in the daemon. `sb cortex outdated` runs one either way.
    pub enabled: bool,
    /// The lowest `semantic` edge weight that makes two notes a candidate pair.
    pub min_weight: f64,
    /// Fabric model names. A note is flagged only when every one says so.
    pub judge_models: Vec<String>,
    /// Judge calls in flight. Fabric lists every vendor's models on each call,
    /// and Gemini limits that listing per minute: at 12 some calls failed.
    pub workers: usize,
    /// Per-call fabric timeout (seconds).
    pub timeout_secs: u64,
    /// Daemon cadence (seconds). A scan with nothing new makes no judge call.
    pub interval_secs: u64,
}

impl Default for OutdatedConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            min_weight: 0.85,
            judge_models: vec!["gemini-2.5-pro".to_string(), "claude-sonnet-5".to_string()],
            workers: 4,
            timeout_secs: 120,
            interval_secs: 3_600,
        }
    }
}

/// Bounds on the deterministic hub-body renderer
/// (`docs/design/2026-08-15-entity-hub-two-vector-synthesis.md`). Two
/// readability caps, one embedding-window bound, one mass-reset backstop.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, rename_all = "kebab-case", deny_unknown_fields)]
pub struct RenderConfig {
    /// Members rendered per `## From ...` section before the deterministic
    /// `...and N more claim-bearing members` overflow line. The top cohorts run
    /// in the hundreds of members; the cap bounds the body while Obsidian's
    /// backlinks pane keeps the full membership visible.
    pub max_members_per_section: usize,
    /// Claims rendered per member note (claims stay in note order).
    pub max_claims_per_member: usize,
    /// UTF-8 BYTE budget for the `## Summary` digest (definition sentence +
    /// `Sessions:` / `Sources:` lines). Load-bearing for retrieval, not
    /// decoration: the summary is the ONLY embedding surface a hub has, and the
    /// encoder silently truncates at 512 tokens, so an unbounded digest makes
    /// the second vector invisible to the live retriever. 1200 bytes is ~254
    /// tokens on this corpus (4.73 chars/token) - it binds long before the
    /// tokenizer does, which is the intended safety margin.
    pub summary_byte_budget: usize,
    /// Run-level backstop: if resetting the bodies of hubs the builder had
    /// PREVIOUSLY rendered would exceed this count, the run aborts before
    /// writing anything. Catches the failure mode a per-hub load-error check
    /// cannot see - a claim-parse regression that "succeeds" everywhere with
    /// zero claims and would stub the whole hub layer in one silent pass.
    pub max_render_resets_per_run: usize,
}

impl Default for RenderConfig {
    fn default() -> Self {
        Self {
            max_members_per_section: 20,
            max_claims_per_member: 3,
            summary_byte_budget: 1_200,
            max_render_resets_per_run: 20,
        }
    }
}

/// Knobs for the `cortex graph` deterministic-edge pass and its daemon tick.
///
/// All edge-shape constants (kNN `k`, cosine threshold, per-kind weights,
/// fan-out cap) are tunable here rather than hardcoded so the design's
/// "calibrate against the labeled query set" open questions are a config edit.
/// Defaults are the design doc's suggested starting values.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, rename_all = "kebab-case", deny_unknown_fields)]
pub struct GraphConfig {
    /// Daemon cadence (seconds) for the graph tick. Runs after the embed tick
    /// so semantic edges see fresh vectors. Default 900 (15 min).
    pub graph_interval_secs: u64,
    /// Daemon cadence (seconds) for the typed-`fact` backfill tick. The
    /// deterministic `graph_interval` tick is deterministic-only by design; this
    /// is the in-process schedule on which the LLM fact layer (triple extraction
    /// and consolidation) refreshes. Runs in-process so it cannot collide with
    /// the embed tick on the shared embed lock the way a separate-process timer
    /// would. Default 604800 (weekly), matching the cold-note sweep cadence.
    pub fact_interval_secs: u64,
    /// Top-k semantic neighbors retained per note.
    pub semantic_k: usize,
    /// Minimum cosine similarity for a semantic edge.
    pub min_cosine: f32,
    /// Tags/creators/sources held by more than this many notes are
    /// skipped for pairwise edge emission (routed through hub notes
    /// instead) so blanket buckets do not explode the table.
    pub fanout_cap: usize,
    /// Fixed weight for shared-creator edges.
    pub creator_weight: f32,
    /// Fixed weight for shared-source-host edges.
    pub source_weight: f32,
    // --- MemGraphRAG ---
    /// Fabric pattern that extracts subject-predicate-object triples.
    pub fact_pattern: String,
    /// Weight assigned to typed `fact` edges.
    pub fact_weight: f32,
    /// Max ingested notes processed for triple extraction per `--backfill`.
    pub fact_max_per_run: usize,
    /// Truncate each note body to this many tokens before triple extraction.
    pub fact_max_input_tokens: usize,
    /// Per-call fabric timeout (seconds) for triple extraction.
    pub fact_timeout_secs: u64,
    /// Predicates that are single-valued/functional: a subject may have only
    /// one object. Conflicting objects across notes are flagged (never silently
    /// overwritten). Everything else is multi-valued and accumulates.
    pub functional_predicates: Vec<String>,
    /// Predicates dropped by the noise-removal consolidation agent (too generic
    /// to carry retrieval value).
    pub noise_predicates: Vec<String>,
    /// Minimum cosine for a cluster-bridge edge from an isolated note to its
    /// nearest semantic neighbor.
    pub bridge_min_cosine: f32,
    /// Wikilink targets that must never become a link, matched
    /// case-insensitively on the RAW `[[target]]` before resolution. The
    /// auto-linker's blunt `min-word-length` gate case-insensitively rewrites
    /// common English words into links to short-titled hubs (`every` alone
    /// minted 569 false `wikilink` edges into `entities/every.md` and landed
    /// `[[every]]` in 707 note bodies).
    ///
    /// THREE consumers, one list, via the `crate::stopwords::Stopwords`
    /// predicate — a second copy of this vocabulary would guarantee drift:
    ///
    /// - `crate::linking` refuses to WRITE the markup (the writer gate),
    /// - `crate::graph` refuses to mint an EDGE from markup that landed,
    /// - `crate::unlink` retracts landed markup on operator request.
    ///
    /// This lives under `graph:` for compatibility with what is already
    /// deployed, and because it is not the auto-linker's private knob either;
    /// no consumer reads it directly — `cortex::link`/`cortex::unlink` read it
    /// at the composition root and thread it in, exactly as they do the
    /// glossary. Defaults EMPTY — code never silently suppresses a link; the
    /// shipped `cortex.yml.example` seeds the two measured offenders.
    pub wikilink_stopwords: Vec<String>,
}

impl Default for GraphConfig {
    fn default() -> Self {
        Self {
            graph_interval_secs: 900,
            fact_interval_secs: 604_800,
            semantic_k: 10,
            min_cosine: 0.6,
            fanout_cap: 100,
            creator_weight: 0.2,
            source_weight: 0.15,
            fact_pattern: "extract-triples".to_string(),
            fact_weight: 0.5,
            fact_max_per_run: 50,
            fact_max_input_tokens: 4_000,
            fact_timeout_secs: 120,
            functional_predicates: [
                "born-in",
                "released-on",
                "released-by",
                "created-by",
                "founded-by",
                "part-of",
                "authored-by",
                "licensed-under",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
            noise_predicates: ["is", "has", "relates-to", "related-to", "about"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
            bridge_min_cosine: 0.5,
            wikilink_stopwords: Vec::new(),
        }
    }
}

/// Knobs for `cortex embed` and the daemon's embed tick.
///
/// `backend` picks the inference backend (`auto | candle | onnx`, resolved
/// against the detected CPU by `vault::embedding::resolve_backend`), and
/// `workers` is its thread count; see each field.
///
/// `max_chunks_per_call` bounds the input size of any single
/// `embed_batch` invocation, regardless of how many notes the read
/// phase pulled. Without this cap, a backlog of transcript-eligible
/// notes can flatten to thousands of chunks and trigger an 8-replica
/// rayon fan-out that allocates tens of GB. See
/// docs/design/2026-05-19-cortex-embed-memory-bounding.md.
#[derive(Debug, Deserialize)]
#[serde(default, rename_all = "kebab-case", deny_unknown_fields)]
pub struct EmbedConfig {
    /// Inference backend: `auto` (ONNX when the CPU has AVX2+FMA and the
    /// pinned model has an ONNX parity proof, else Candle), or an explicit
    /// `candle` / `onnx` pin with no fallback. Case-insensitive; an unknown
    /// value fails config load.
    pub backend: vault::embedding::BackendChoice,
    /// Inference threads; 0 is the backend default.
    ///
    /// Candle: the size of the DEDICATED inference thread pool
    /// (`embed::in_inference_pool`; 0 = 2) its matmul fans out on.
    /// ONNX: the session's intra-op thread count (0 =
    /// `DEFAULT_ONNX_THREADS`, 16, capped at available parallelism); ORT runs
    /// its own pool, and only tokenization rides the rayon inference pool.
    ///
    /// Why the Candle default is small: 0 used to mean "let the backend pick", which is
    /// `min(8, available_parallelism)`: 8 replicas on a 32-core box, all
    /// contending for the global rayon pool
    /// that every governance action also uses. That contention is what starved
    /// classify for two days on 2026-08-16. Inference now runs in its own pool
    /// sized by this value, so governance is isolated from it by construction;
    /// a small number is right on a scalar-kernel host where extra replicas buy
    /// throughput they cannot cash in.
    pub workers: usize,
    pub max_chunks_per_call: usize,
    /// Hard ceiling on chunks embedded in a single tick, across all notes.
    ///
    /// `batch_size` bounds NOTES (64 by default), not chunks, and one long
    /// transcript can chunk into hundreds - so a tick had no wall-clock bound
    /// at all. On an AVX-only host such as `talos` (no vectorized gemm microkernel) that is how
    /// one tick became a two-day run with no log line between start and finish.
    /// Truncating the flattened chunk list to this cap makes each tick bounded
    /// and spreads the same total work across ticks; the notes that do not fit
    /// keep their stale marker and are picked up next tick. 0 disables the cap.
    pub max_chunks_per_tick: usize,
    /// Daemon cadence (seconds) between embed ticks. CLAUDE.md documents the
    /// embed cadence as configurable (default 10 min); the previous
    /// `daemon_cadence` ignored its config argument and hardcoded the value.
    pub cadence_secs: u64,
    /// Which embedding kinds the default (no-`--kind`) `cortex embed`/`--backfill`
    /// pass and the daemon embed tick generate. See [`EmbedKindsConfig`].
    pub kinds: EmbedKindsConfig,
}

impl Default for EmbedConfig {
    fn default() -> Self {
        Self {
            backend: vault::embedding::BackendChoice::default(),
            workers: 0,
            max_chunks_per_call: crate::embed::DEFAULT_MAX_CHUNKS_PER_CALL,
            max_chunks_per_tick: crate::embed::DEFAULT_MAX_CHUNKS_PER_TICK,
            cadence_secs: crate::embed::DEFAULT_CADENCE_SECS,
            kinds: EmbedKindsConfig::default(),
        }
    }
}

/// Per-kind on/off toggles for the embed loop's default kind set. This is the
/// "methodology selection is legitimate config" carve-out (`general.md`): the
/// daemon embed tick has no per-invocation CLI surface, so which kinds it
/// generates must be config. Mirrors the per-method `enabled` flags in
/// `oracle.yml`'s retrieval pipeline.
///
/// `claim` is default-OFF: the
/// v0.9.0 claim-embedding rollout regressed retrieval (the live `sb oracle eval`
/// gate failed 2026-07-05, nDCG 0.8795 -> 0.8471 with recall down too), and the
/// daemon tick embedded claims unconditionally so the `--drop-kind claim`
/// rollback was non-sticky. Gating it here keeps the claim-free baseline
/// restored across daemon ticks. The explicit `sb cortex embed --kind claim`
/// override still forces claim embedding (CLI > config). Re-measured
/// 2026-10-29 on recipe 2: confirm-split CI [-0.0036, +0.0526], so it stays off
/// (`docs/design/2026-10-29-retrieval-quality-from-rag-scour.md`).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct EmbedKindsConfig {
    pub summary: bool,
    pub transcript_chunk: bool,
    pub claim: bool,
}

impl Default for EmbedKindsConfig {
    fn default() -> Self {
        Self {
            summary: true,
            transcript_chunk: true,
            claim: false,
        }
    }
}

/// Backfill knobs. `max-concurrent` defaults to 2 so a one-pass
/// `--since 30d` over the inbox doesn't hammer Fabric harder than borg's
/// own pipeline.
#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct BackfillConfig {
    #[serde(rename = "max-concurrent")]
    pub max_concurrent: u32,
    /// Filename of the resume checkpoint inside `state.cache-dir`.
    #[serde(rename = "checkpoint-file")]
    pub checkpoint_file: String,
}

impl Default for BackfillConfig {
    fn default() -> Self {
        Self {
            max_concurrent: 2,
            checkpoint_file: "backfill-state.json".to_string(),
        }
    }
}

/// Subset of borg's FabricConfig that the distillers crate needs. Mirrored
/// here (rather than imported) so cortex stays decoupled from borg.
#[derive(Debug, Deserialize, Clone)]
#[serde(default)]
pub struct FabricConfig {
    pub binary: String,
    pub model: String,
    #[serde(rename = "max-content-chars")]
    pub max_content_chars: usize,
    /// Output-token ceiling passed to fabric as `--maxTokens=<n>`; 0 leaves
    /// fabric's own default. Mirrors borg's knob of the same name; see
    /// `borg::config::FabricConfig::max_tokens` for why it is load-bearing.
    #[serde(rename = "max-tokens")]
    pub max_tokens: usize,
    #[serde(rename = "timeout-secs")]
    pub timeout_secs: u64,
    /// NAME of the env var (or a file path) holding the Anthropic credential
    /// the fabric child needs under the literal name `ANTHROPIC_API_KEY`. NOT a
    /// standalone yml knob: [`Config::load`] overwrites it with `llm.api-key` at
    /// load so the two can never diverge (single source). The serde default only
    /// covers a bare `FabricConfig` deserialized outside a full `Config`.
    #[serde(rename = "api-key", alias = "api_key_env", alias = "api_key")]
    pub api_key: String,
}

impl Default for FabricConfig {
    fn default() -> Self {
        Self {
            binary: "fabric".to_string(),
            model: String::new(),
            max_content_chars: 32_000,
            max_tokens: 16384,
            timeout_secs: 120,
            api_key: "ANTHROPIC_API_KEY".to_string(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct SchemaConfig {
    pub types: Vec<String>,
    pub origins: Vec<String>,
    pub statuses: Vec<String>,
    pub methods: Vec<String>,
}

impl Default for SchemaConfig {
    /// Built from the `vault::schema` enums (the single source of truth) so
    /// the validation vocabulary can never drift from the real NoteType /
    /// Origin / Status / Method variants. The previous derived `Default`
    /// produced EMPTY vecs (validated nothing), and the historically
    /// hand-typed defaults had already drifted (missing reddit/image/pdf/...).
    /// Config still overrides these.
    fn default() -> Self {
        use vault::schema::{Method, NoteType, Origin, Status};
        Self {
            types: NoteType::all().iter().map(|t| t.as_str().to_string()).collect(),
            origins: Origin::all().iter().map(|o| o.as_str().to_string()).collect(),
            statuses: Status::all().iter().map(|s| s.as_str().to_string()).collect(),
            methods: Method::all().iter().map(|m| m.as_str().to_string()).collect(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct VaultConfig {
    #[serde(rename = "root-path")]
    pub root_path: Option<String>,
    pub ignore: Vec<String>,
    pub exclude: Vec<String>,
    pub include: Vec<String>,
}

impl Default for VaultConfig {
    fn default() -> Self {
        Self {
            root_path: None,
            ignore: vec![
                ".git".to_string(),
                ".obsidian".to_string(),
                ".cortex".to_string(),
                "assets".to_string(),
                "attachments".to_string(),
            ],
            exclude: Vec::new(),
            include: Vec::new(),
        }
    }
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct ActionsConfig {
    pub naming: NamingConfig,
    pub frontmatter: FrontmatterConfig,
    pub tags: TagsConfig,
    pub scope: ScopeConfig,
    pub linking: LinkingConfig,
    pub intel: IntelConfig,
    pub duplicates: DuplicatesConfig,
    pub association: AssociationConfig,
    #[serde(rename = "broken-links")]
    pub broken_links: BrokenLinksConfig,
    pub quality: QualityConfig,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct NamingConfig {
    pub style: String,
    #[serde(rename = "max-length")]
    pub max_length: u32,
    #[serde(rename = "exempt-patterns")]
    pub exempt_patterns: Vec<String>,
}

impl Default for NamingConfig {
    fn default() -> Self {
        Self {
            style: "lowercase-hyphenated".to_string(),
            max_length: 80,
            exempt_patterns: vec![r"^[\p{Emoji}].*/$".to_string()],
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct FrontmatterConfig {
    pub required: Vec<String>,
    pub exempt: HashMap<String, Vec<String>>,
    #[serde(rename = "path-exempt")]
    pub path_exempt: HashMap<String, Vec<String>>,
    #[serde(rename = "type-fields")]
    pub type_fields: HashMap<String, Vec<String>>,
    #[serde(rename = "auto-title")]
    pub auto_title: bool,
    /// Frontmatter keys the lint reports as `frontmatter.deprecated.<key>`
    /// with a drop fix, on top of the compiled-in list. Deployment-specific:
    /// a key a retired schema field left behind is named here, in the
    /// deployed cortex.yml, rather than in code. Default empty.
    #[serde(rename = "deprecated-drops")]
    pub deprecated_drops: Vec<String>,
}

impl Default for FrontmatterConfig {
    fn default() -> Self {
        Self {
            required: vec![
                "title".to_string(),
                "date".to_string(),
                "type".to_string(),
                "tags".to_string(),
            ],
            exempt: HashMap::new(),
            path_exempt: HashMap::new(),
            type_fields: HashMap::new(),
            auto_title: true,
            deprecated_drops: Vec::new(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct TagsConfig {
    pub style: String,
    pub canonical: Vec<String>,
    pub aliases: HashMap<String, String>,
}

impl Default for TagsConfig {
    fn default() -> Self {
        Self {
            style: "lowercase-hyphenated".to_string(),
            canonical: Vec::new(),
            aliases: HashMap::new(),
        }
    }
}

/// The top-level `tags:` block, identical in `cortex.yml` and `borg.yml`; both
/// parse `classifier` through `distillers::tags::TagsClassifierConfig`. It is
/// top-level rather than under `actions.tags` because the classifier is not a
/// lint rule - `classify` is what runs it. The vocabulary paths stay on
/// `sweep` so cortex keeps one source of truth for them.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct TagsSection {
    pub classifier: distillers::tags::TagsClassifierConfig,
}

#[derive(Debug, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct SweepConfig {
    #[serde(deserialize_with = "vault::paths::deserialize_tilde_pathbuf")]
    pub canonical_path: PathBuf,
    #[serde(deserialize_with = "vault::paths::deserialize_tilde_pathbuf")]
    pub mapping_path: PathBuf,
    #[serde(deserialize_with = "vault::paths::deserialize_tilde_pathbuf")]
    pub proposals_path: PathBuf,
    pub sweep_interval: String,
    pub proposal_threshold: usize,
    /// Read open-vocabulary tag candidates from borg's staged `distilled.yml`
    /// files in addition to note frontmatter. The note-derived arm alone is
    /// structurally empty under tags-only: every published tag is canonical by
    /// construction, so this is where vocabulary growth comes from. A host
    /// with no staging tree skips the arm without error; set this false to
    /// skip it on a host that HAS one.
    pub staged_proposals: bool,
    pub cold: ColdConfig,
}

impl Default for SweepConfig {
    fn default() -> Self {
        Self {
            canonical_path: vault::paths::canonical_tags(),
            mapping_path: vault::paths::tag_mapping(),
            proposals_path: vault::paths::tag_proposals(),
            sweep_interval: "1h".to_string(),
            proposal_threshold: 3,
            staged_proposals: true,
            cold: ColdConfig::default(),
        }
    }
}

/// Knobs for `cortex sweep --cold`. The defaults are calibrated for a
/// vault entering its first audit moment with no prior signal state:
/// 180 days is long enough that short-term reference notes do not
/// surface before they have a chance to accrue signals, short enough
/// that the long tail surfaces within a year; 500 rows is the largest
/// list a reviewer can chew through in one sitting.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct ColdConfig {
    pub older_than_days: u32,
    pub limit: u32,
}

impl Default for ColdConfig {
    fn default() -> Self {
        Self {
            older_than_days: 180,
            limit: 500,
        }
    }
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct ScopeConfig {
    pub rules: Vec<ScopeRule>,
}

#[derive(Debug, Deserialize)]
pub struct ScopeRule {
    #[serde(rename = "match")]
    pub match_criteria: ScopeMatch,
    pub set: HashMap<String, serde_yaml::Value>,
}

#[derive(Debug, Deserialize)]
pub struct ScopeMatch {
    pub tags: Option<Vec<String>>,
    #[serde(rename = "source-contains")]
    pub source_contains: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct LinkingConfig {
    #[serde(rename = "scan-for")]
    pub scan_for: Vec<String>,
    pub entities: LinkingEntities,
    pub targets: LinkingTargets,
    #[serde(rename = "min-word-length")]
    pub min_word_length: usize,
    /// Alias surface form → canonical concept slug. When `find_mention` matches
    /// a surface form, the linker emits a piped wikilink `[[slug|surface]]`.
    /// Loaded from `glossary.yml` (graph-augmented-memory).
    #[serde(default)]
    pub aliases: HashMap<String, String>,
}

impl Default for LinkingConfig {
    fn default() -> Self {
        Self {
            scan_for: vec!["people".to_string(), "projects".to_string(), "concepts".to_string()],
            entities: LinkingEntities::default(),
            targets: LinkingTargets::default(),
            min_word_length: 5,
            aliases: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct LinkingEntities {
    pub people: Vec<String>,
    pub projects: Vec<String>,
    /// Concept glossary: kebab-case slugs (mirroring `canonical-tags.yml`),
    /// loaded from `glossary.yml`. Each is linked at first body mention as
    /// `[[slug]]` (graph-augmented-memory).
    pub concepts: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct LinkingTargets {
    pub types: LinkingFilter,
    pub paths: LinkingFilter,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct LinkingFilter {
    pub exclude: Vec<String>,
    pub include: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct IntelConfig {
    #[serde(rename = "daily-note")]
    pub daily_note: bool,
    #[serde(rename = "weekly-review")]
    pub weekly_review: bool,
    #[serde(rename = "output-path")]
    pub output_path: String,
    #[serde(rename = "batch-weekly")]
    pub batch_weekly: Option<String>,
    #[serde(rename = "max-input-tokens")]
    pub max_input_tokens: usize,
    #[serde(rename = "fabric-timeout-secs")]
    pub fabric_timeout_secs: u64,
    /// Model override for daily digest LLM call. Falls back to top-level llm.model if None.
    pub model: Option<String>,
    #[serde(rename = "max-output-tokens")]
    pub max_output_tokens: u32,
    #[serde(rename = "llm-timeout-secs")]
    pub llm_timeout_secs: u64,
}

/// The `intel.batch-weekly` default: the weekly review's Fabric fallback
/// pattern. sb ships it (`borg/patterns/weekly-digest.md`, installed into
/// `vault::paths::patterns_dir()` by `sb bootstrap`), so the bare name
/// resolves through `vault::fabric::resolve_pattern` to that file. It is not
/// an upstream fabric pattern.
pub const DEFAULT_WEEKLY_PATTERN: &str = "weekly-digest";

impl Default for IntelConfig {
    fn default() -> Self {
        Self {
            daily_note: true,
            weekly_review: true,
            output_path: "notes/ai".to_string(),
            batch_weekly: Some(DEFAULT_WEEKLY_PATTERN.to_string()),
            max_input_tokens: 50000,
            fabric_timeout_secs: 120,
            // None = fall back to the shared `llm.model`. A hardcoded pin here
            // silently overrode `llm.model` for the digest call.
            model: None,
            // Adaptive thinking spends this budget before the answer; 1024 left
            // nothing for the text on a full day's notes (stop_reason=max_tokens).
            max_output_tokens: 16000,
            llm_timeout_secs: 120,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct DuplicatesConfig {
    pub threshold: f64,
    #[serde(rename = "same-type-only")]
    pub same_type_only: bool,
    pub exclude: Vec<String>,
}

impl Default for DuplicatesConfig {
    fn default() -> Self {
        Self {
            threshold: 0.85,
            same_type_only: false,
            exclude: Vec::new(),
        }
    }
}

/// Which similarity signal `cortex associate` uses to decide merge vs.
/// cross-link for a same-slug pair. Selecting the active methodology is
/// legitimate config per the `general.md` carve-out (this picks the
/// system's retrieval methodology, not whether a governance rule runs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SimilaritySource {
    /// Embedding cosine only (via `vault::search::cosine_between`); a pair
    /// with no summary embedding on either side is uncomputable.
    Embedding,
    /// Claim TF-IDF cosine only (`duplicates::cosine_similarity` over claim
    /// text).
    Claim,
    /// Embedding cosine primary, claim TF-IDF fallback when a note has no
    /// `kind=summary` embedding. The default: harvest session notes are
    /// summary-embedded in practice (probed 2026-07-24, 213 rows live), so
    /// embedding is the strong signal and claim only covers the gap.
    #[default]
    Both,
}

/// Knobs for `cortex associate` (`sb cortex associate`): groups harvest
/// session notes sharing a content-derived `slug:` (borg's harvest naming,
/// v0.12.2) and, per pairwise similarity, merges or cross-links them
/// (cortex-association-sweep design). `deny_unknown_fields` so a
/// typo'd key fails the loader loud (see `Config::load_inner`) instead of
/// silently running with a default threshold.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct AssociationConfig {
    /// Merge iff pairwise similarity >= this (mirrors `duplicates.threshold`).
    pub threshold: f64,
    /// Which similarity signal to compute.
    pub similarity_source: SimilaritySource,
    /// Skip a note (and its whole group - quiescence is whole-group) modified
    /// within this many seconds, so an actively-edited note is never merged
    /// mid-edit.
    pub min_quiescence_secs: u64,
    /// Glob paths excluded from association entirely.
    pub exclude: Vec<String>,
    /// Daemon cadence (seconds) for the association tick. A NEW
    /// periodic interval arm, modeled on `graph_interval_secs` /
    /// `discover_interval_secs` - not part of the doc's Data Model YAML
    /// example, added here because the Architecture section requires "own
    /// cadence config" and every sibling periodic action keys its cadence off
    /// its own config struct, never a bare literal. Default 3600 (hourly): a
    /// merge is destructive-ish (soft-retire) so it runs far less often than
    /// the read-mostly embed/graph ticks, matching the design's "e.g. hourly"
    /// suggestion.
    pub interval_secs: u64,
}

impl Default for AssociationConfig {
    fn default() -> Self {
        Self {
            threshold: 0.85,
            similarity_source: SimilaritySource::default(),
            min_quiescence_secs: 600,
            exclude: Vec::new(),
            interval_secs: 3_600,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct QualityConfig {
    #[serde(rename = "min-word-count")]
    pub min_word_count: usize,
}

impl Default for QualityConfig {
    fn default() -> Self {
        Self { min_word_count: 50 }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct BrokenLinksConfig {
    #[serde(rename = "check-wikilinks")]
    pub check_wikilinks: bool,
    #[serde(rename = "check-urls")]
    pub check_urls: bool,
}

impl Default for BrokenLinksConfig {
    fn default() -> Self {
        Self {
            check_wikilinks: true,
            check_urls: false,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct StateConfig {
    #[serde(rename = "cache-dir")]
    pub cache_dir: String,
}

impl Default for StateConfig {
    fn default() -> Self {
        Self {
            cache_dir: ".cortex".to_string(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct DaemonConfig {
    pub actions: HashMap<String, DaemonAction>,
    #[serde(rename = "debounce-secs")]
    pub debounce_secs: u64,
    pub watch: String,
    #[serde(rename = "poll-interval")]
    pub poll_interval: u64,
    #[serde(rename = "daily-at")]
    pub daily_at: Option<String>,
    #[serde(rename = "weekly-at")]
    pub weekly_at: Option<String>,
    /// Cadence (seconds) for the cold-note sweep tick. Default 604_800
    /// (1 week): the cold report is a review surface, not a watchdog;
    /// reviewing more often than weekly out-paces the user.
    #[serde(rename = "cold-interval-secs")]
    pub cold_interval_secs: u64,
    /// Rayon thread-pool cap emitted into the installed systemd unit as
    /// `Environment="RAYON_NUM_THREADS=N"` (candle's gemm degree reads the
    /// same var, so this also bounds embedding fan-out). 0 (the default)
    /// omits the line entirely, letting rayon pick its own platform default.
    /// A cap is a per-host tuning knob (this fleet runs it at 8, ~nproc/4 on
    /// a 32-core box), never a value baked into Rust source.
    #[serde(rename = "rayon-threads")]
    pub rayon_threads: usize,
    /// Optional secret/environment bootstrap for the installed systemd unit.
    /// `None` (the default) omits both the `ExecStartPre` and
    /// `EnvironmentFile` directives, so a host with no secret bootstrap
    /// still gets a valid, complete unit. Same type as borg.yml's
    /// `daemon.env-bootstrap`: [`vault::systemd::EnvBootstrap`].
    #[serde(rename = "env-bootstrap")]
    pub env_bootstrap: Option<vault::systemd::EnvBootstrap>,
    /// Rendered as `TimeoutStopSec=` in the installed unit: how long systemd
    /// waits after SIGTERM before SIGKILL. Check points cannot interrupt an
    /// in-flight call, so this must cover the longest per-call timeout plus
    /// [`STOP_TIMEOUT_MARGIN_SECS`]; `sb cortex daemon --install` and
    /// `sb doctor` both enforce it ([`Config::stop_budget_shortfall`]).
    #[serde(rename = "stop-timeout-secs")]
    pub stop_timeout_secs: u64,
}

/// Seconds `daemon.stop-timeout-secs` must exceed the longest per-call timeout
/// by: the stretch from the call returning to cortex reaching its next check
/// point and exiting.
pub const STOP_TIMEOUT_MARGIN_SECS: u64 = 30;

/// `daemon.stop-timeout-secs` is below the longest per-call timeout plus the
/// margin. Names both config paths so the fix is a one-key edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopBudgetShortfall {
    pub stop_timeout_secs: u64,
    pub timeout_key: &'static str,
    pub timeout_secs: u64,
}

impl StopBudgetShortfall {
    pub fn required_secs(&self) -> u64 {
        self.timeout_secs + STOP_TIMEOUT_MARGIN_SECS
    }
}

impl std::fmt::Display for StopBudgetShortfall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "daemon.stop-timeout-secs ({}) is below {} ({}) + {}s margin = {}s; raise daemon.stop-timeout-secs to at least {}",
            self.stop_timeout_secs,
            self.timeout_key,
            self.timeout_secs,
            STOP_TIMEOUT_MARGIN_SECS,
            self.required_secs(),
            self.required_secs(),
        )
    }
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct DaemonAction {
    pub enable: bool,
}

impl DaemonConfig {
    /// All CONFIGURED action names (every key under `daemon.actions`),
    /// regardless of each action's `enable` flag. Use `is_enabled(name)` to
    /// test whether a specific action is actually on. (Was misnamed
    /// `enabled_actions`, which implied it filtered by `enable` - it never did.)
    pub fn configured_actions(&self) -> Vec<&str> {
        self.actions.keys().map(|s| s.as_str()).collect()
    }

    /// Check whether a given action is enabled.
    pub fn is_enabled(&self, action: &str) -> bool {
        self.actions.get(action).is_some_and(|a| a.enable)
    }
}

impl Default for DaemonConfig {
    fn default() -> Self {
        let mut actions = HashMap::new();
        actions.insert("lint".to_string(), DaemonAction { enable: false });
        actions.insert("broken-links".to_string(), DaemonAction { enable: false });
        Self {
            actions,
            debounce_secs: 5,
            watch: "notify".to_string(),
            poll_interval: 300,
            daily_at: None,
            weekly_at: None,
            cold_interval_secs: 604_800,
            rayon_threads: 0,
            env_bootstrap: None,
            stop_timeout_secs: 180,
        }
    }
}

#[derive(Debug, Deserialize, Default)]
pub struct MigrationConfig {
    pub name: String,
    #[serde(default)]
    pub moves: Vec<MigrationMove>,
    #[serde(rename = "field-renames", default)]
    pub field_renames: HashMap<String, String>,
    #[serde(rename = "field-drops", default)]
    pub field_drops: Vec<String>,
    #[serde(rename = "value-renames", default)]
    pub value_renames: HashMap<String, HashMap<String, String>>,
    /// Copy a scalar field's value onto the note's `tags` list, keyed by the
    /// source field. Forward half of a field-to-tags migration.
    #[serde(rename = "field-to-tags", default)]
    pub field_to_tags: HashMap<String, FieldToTags>,
    /// Remove the named tags wherever they appear. Inverse half, and the
    /// reason it lives only in a `--plan` file: run against the vault by
    /// accident it would strip pre-existing same-name tags too, which is why
    /// the obsidian commit, not this, is the authoritative undo.
    #[serde(rename = "tags-remove", default)]
    pub tags_remove: Vec<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct FieldToTags {
    /// Source values that are NOT propagated (`resources` is the junk drawer
    /// the design doc retires; `system` is a path fact, not an interest).
    #[serde(default)]
    pub exclude: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct MigrationMove {
    pub from: String,
    pub to: String,
    #[serde(rename = "set-frontmatter")]
    pub set_frontmatter: Option<HashMap<String, serde_yaml::Value>>,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct LlmConfig {
    pub provider: String,
    pub model: String,
    #[serde(rename = "api-key")]
    pub api_key: String,
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            provider: "claude".to_string(),
            model: "claude-sonnet-4-6".to_string(),
            api_key: "ANTHROPIC_API_KEY".to_string(),
        }
    }
}

impl Config {
    /// Load configuration with fallback chain:
    /// 1. Explicit --config flag
    /// 2. ~/.config/sb/cortex.yml
    /// 3. Defaults
    pub fn load(config_path: Option<&PathBuf>) -> Result<Self> {
        Self::load_with(config_path, Self::load_from_file)
    }

    /// [`Self::load`] without the refusal of a zero daemon interval, for callers
    /// that build none of the intervals and must still work on such a file.
    pub fn load_without_interval_check(config_path: Option<&PathBuf>) -> Result<Self> {
        Self::load_with(config_path, Self::parse_file)
    }

    fn load_with(config_path: Option<&PathBuf>, read: fn(&Path) -> Result<Self>) -> Result<Self> {
        let mut config = Self::load_inner(config_path, read)?;
        // Fabric (the third-party Go binary) reads its credential from the env
        // var named literally `ANTHROPIC_API_KEY`. `llm.api-key` is the single
        // source of truth for which var/file holds it; mirror it into
        // `fabric.api-key` here (not a second yml knob) so the two can never
        // diverge. The fabric-spawn boundary translates this NAME to
        // `ANTHROPIC_API_KEY` on the child process only. Applied to every load
        // path (explicit --config, primary, defaults).
        config.fabric.api_key = config.llm.api_key.clone();
        Ok(config)
    }

    fn load_inner(config_path: Option<&PathBuf>, read: fn(&Path) -> Result<Self>) -> Result<Self> {
        if let Some(path) = config_path {
            return read(path).context(format!("Failed to load config from {}", path.display()));
        }

        let primary = vault::paths::cortex_config();
        if primary.exists() {
            // Fail-closed (cortex-association-sweep design, panel
            // finding 8): a PRESENT config that fails to parse used to warn and
            // silently fall back to defaults, so a typo'd key ran the daemon on
            // defaults with zero visible signal. A present-but-unparseable file
            // is now a hard error; only a MISSING file defaults.
            return read(&primary).context(format!("failed to load config from {}", primary.display()));
        }

        log::info!("no config file found, using defaults");
        Ok(Self::default())
    }

    fn load_from_file(path: &Path) -> Result<Self> {
        let config = Self::parse_file(path)?;
        config.check_daemon_intervals()?;
        Ok(config)
    }

    fn parse_file(path: &Path) -> Result<Self> {
        let content = fs::read_to_string(path).context("failed to read config file")?;
        // A lingering top-level `schema:` block silently overrides the
        // enum-derived vocabulary (`SchemaConfig::default`, built from
        // `vault::schema`) with a hand-written copy that can drift from the
        // enums. Warn so a leftover block is visible instead of quietly
        // governing lint.
        if let Ok(serde_yaml::Value::Mapping(map)) = serde_yaml::from_str::<serde_yaml::Value>(&content)
            && map.contains_key(serde_yaml::Value::String("schema".to_string()))
        {
            log::warn!("schema: overrides the enum-derived vocabulary; delete it unless you mean to");
        }
        let config: Self = serde_yaml::from_str(&content).context("failed to parse config file")?;
        log::info!("loaded config: {}", path.display());
        Ok(config)
    }

    /// The period of every `tokio::time::interval` the daemon builds, by config
    /// path. The daemon builds each one whether or not its feature is enabled.
    pub fn daemon_intervals(&self) -> [(&'static str, u64); 9] {
        [
            ("daemon.poll-interval", self.daemon.poll_interval),
            ("daemon.cold-interval-secs", self.daemon.cold_interval_secs),
            ("embed.cadence-secs", self.embed.cadence_secs),
            ("graph.graph-interval-secs", self.graph.graph_interval_secs),
            ("graph.fact-interval-secs", self.graph.fact_interval_secs),
            (
                "actions.association.interval-secs",
                self.actions.association.interval_secs,
            ),
            ("topics.interval-secs", self.topics.interval_secs),
            ("outdated.interval-secs", self.outdated.interval_secs),
            ("entities.discover-interval-secs", self.entities.discover_interval_secs),
        ]
    }

    /// Tokio panics on a zero period, which would take the whole daemon down.
    fn check_daemon_intervals(&self) -> Result<()> {
        for (key, secs) in self.daemon_intervals() {
            if secs == 0 {
                eyre::bail!("{key} must be at least 1 second");
            }
        }
        Ok(())
    }

    /// The per-call timeouts a stop can wait out, by config path, in the
    /// order a tie resolves to.
    pub fn per_call_timeouts(&self) -> [(&'static str, u64); 7] {
        [
            ("fabric.timeout-secs", self.fabric.timeout_secs),
            ("entities.fabric-timeout-secs", self.entities.fabric_timeout_secs),
            ("graph.fact-timeout-secs", self.graph.fact_timeout_secs),
            (
                "actions.intel.fabric-timeout-secs",
                self.actions.intel.fabric_timeout_secs,
            ),
            ("actions.intel.llm-timeout-secs", self.actions.intel.llm_timeout_secs),
            ("tags.classifier.timeout-secs", self.tags.classifier.timeout_secs),
            ("outdated.timeout-secs", self.outdated.timeout_secs),
        ]
    }

    /// `Some` when `daemon.stop-timeout-secs` is below the largest per-call
    /// timeout plus [`STOP_TIMEOUT_MARGIN_SECS`]; the shortfall names the
    /// offending timeout key (the first listed on a tie).
    pub fn stop_budget_shortfall(&self) -> Option<StopBudgetShortfall> {
        let (timeout_key, timeout_secs) = self
            .per_call_timeouts()
            .into_iter()
            .fold(None::<(&'static str, u64)>, |best, cur| match best {
                Some(b) if b.1 >= cur.1 => Some(b),
                _ => Some(cur),
            })
            .expect("the timeout list is never empty");
        let shortfall = StopBudgetShortfall {
            stop_timeout_secs: self.daemon.stop_timeout_secs,
            timeout_key,
            timeout_secs,
        };
        (self.daemon.stop_timeout_secs < shortfall.required_secs()).then_some(shortfall)
    }

    /// The config the installed `cortex.service` loads: the file at
    /// `path` (`vault::paths::cortex_config()` in production) when it exists,
    /// defaults when it does not. A present file that fails to parse is an
    /// error, as at daemon start.
    pub fn load_service_config(path: &Path) -> Result<Self> {
        if path.exists() {
            Self::load_from_file(path).context(format!("failed to load config from {}", path.display()))
        } else {
            Ok(Self::default())
        }
    }

    /// Resolve the vault root via the unified resolver. Precedence: CLI > config > marker-gated CWD.
    pub fn vault_root(&self, cli_vault: Option<&PathBuf>) -> Result<PathBuf> {
        vault::paths::resolve_vault_root(cli_vault.map(|p| p.as_path()), self.vault.root_path.as_deref())
    }

    /// Path to oracle's search database. Cortex's embed loop reads from
    /// and writes to the same DB file oracle's indexer maintains, so
    /// both processes see the same notes + embeddings on every query.
    /// Resolved via `vault::paths::oracle_db_path` so cortex and oracle
    /// share one source of truth and can never desync.
    pub fn oracle_db_path(&self) -> PathBuf {
        vault::paths::oracle_db_path()
    }
}

#[cfg(test)]
mod tests;
