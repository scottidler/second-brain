//! Configured-retrieval-pipeline machinery for the oracle MCP server.
//!
//! Extracted from `server.rs` (which exceeded the 1500-line bloat gate): the
//! BM25 / vector / graph retrievers, the fixed-stage `run_pipeline`
//! (transform -> retrieve -> fuse -> rerank -> exclude -> outdated -> truncate), the
//! legacy `run_search_mode` dispatch, and the rerank/exclude/graph helpers.
//! These are `impl OracleMcpServer` methods living in a child module; they
//! reach `server.rs`'s private consts and sibling helper methods directly.

use super::{GRAPH_HOP_DECAY, OracleMcpServer, RERANK_TEXT_MAX_CHARS};
use crate::config::{ExcludeConfig, GraphAlgorithm, RerankConfig, RerankText, RetrievalConfig};
use crate::tools::SearchMode;
use rmcp::ErrorData as McpError;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};
use tracing::{debug, warn};
use vault::search::{EmbeddingKind, NoteRow, ReadSnapshot, Reranker, SearchIndex, VectorHit, fts_natural_query};

mod extra;
use extra::{ExtraCandidates, RerankInput};

/// Whether the rerank stage ran for one pipeline call. `sb oracle eval`
/// reports it per target, so a rerank-on run whose stage was latched off is
/// never scored as "rerank on".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RerankRun {
    /// `retrieval.rerank.enabled` is false.
    Off,
    /// The cross-encoder reordered the head of the fused list.
    Ran,
    /// Enabled, but this query kept the fused order (too few candidates, none
    /// with text to score, or an over-budget probe short of the latch
    /// threshold).
    FailedOpen,
    /// Enabled, but rerank is latched off for the process (model load failed,
    /// the probe errored, or `RERANK_OVER_BUDGET_LATCH_AFTER` consecutive
    /// queries projected over the budget); the fused order was returned.
    Disabled,
}

/// One retrieval call: the result rows, what the rerank stage did, and how
/// long retrieval took.
#[derive(Debug, Clone)]
pub struct PipelineRun {
    pub rows: Vec<NoteRow>,
    pub rerank: RerankRun,
    /// The best cross-encoder score. `None` unless `rerank` is `Ran`.
    pub rerank_top_score: Option<f32>,
    /// Rows a later note replaced, whose replacement is not a candidate for
    /// this query: path to replacement. Empty unless `retrieval.outdated` is on.
    pub outdated_by: HashMap<String, String>,
    /// Retrieval wall-clock. The query transform and any wait for the index
    /// mutex come before it and are not counted.
    pub latency: Duration,
}

/// The rerank stage's result for one query.
struct Reranked {
    paths: Vec<String>,
    run: RerankRun,
    top_score: Option<f32>,
}

impl Reranked {
    /// The fused order, unscored.
    fn unscored(paths: Vec<String>, run: RerankRun) -> Self {
        Self {
            paths,
            run,
            top_score: None,
        }
    }
}

/// Outcome of the testable rerank core (`rerank_within_budget`). `Disable`
/// tells the caller to latch rerank off for the rest of the process (probe
/// scoring failed); `OverBudget` keeps the fused order for this query and
/// counts toward the consecutive over-budget streak; `FailOpen` keeps the
/// fused order for this query only (too few candidates / no resolvable text);
/// `Reordered` is the reranked list and its best score.
enum RerankOutcome {
    Reordered(Vec<String>, f32),
    FailOpen(Vec<String>),
    OverBudget(Vec<String>),
    Disable(Vec<String>),
}

/// Consecutive over-budget queries after which rerank latches off for the
/// process. One over-budget probe is a latency blip (a first query on a cold
/// cache can project just past the budget); a run of them is a host that
/// cannot afford the stage.
const RERANK_OVER_BUDGET_LATCH_AFTER: u32 = 3;

/// The over-budget streak decision, pure: given whether this query's probe was
/// over budget and the streak before it, the streak after it and whether to
/// latch rerank off. A within-budget query resets the streak to 0.
fn next_over_budget_streak(over_budget: bool, streak: u32) -> (u32, bool) {
    if !over_budget {
        return (0, false);
    }
    let next = streak.saturating_add(1);
    (next, next >= RERANK_OVER_BUDGET_LATCH_AFTER)
}

/// Turn one `RerankOutcome` into the returned list and `RerankRun`, updating
/// the over-budget `streak` and the process `disabled` latch. Takes the two
/// atomics by reference so tests drive it with their own instead of the
/// process globals in `maybe_rerank`. `FailOpen` measured nothing, so it
/// leaves the streak alone.
fn settle_rerank_outcome(outcome: RerankOutcome, streak: &AtomicU32, disabled: &AtomicBool) -> Reranked {
    match outcome {
        RerankOutcome::Reordered(paths, top_score) => {
            streak.store(0, Ordering::Relaxed);
            Reranked {
                paths,
                run: RerankRun::Ran,
                top_score: Some(top_score),
            }
        }
        RerankOutcome::FailOpen(paths) => Reranked::unscored(paths, RerankRun::FailedOpen),
        RerankOutcome::OverBudget(paths) => {
            let (next, latch) = next_over_budget_streak(true, streak.load(Ordering::Relaxed));
            streak.store(next, Ordering::Relaxed);
            if latch {
                warn!(
                    "rerank disabled for this process: {next} consecutive queries over the latency budget \
                     (latch threshold {RERANK_OVER_BUDGET_LATCH_AFTER}); falling back to fused order"
                );
                disabled.store(true, Ordering::Relaxed);
                Reranked::unscored(paths, RerankRun::Disabled)
            } else {
                warn!(
                    "rerank skipped for this query: over the latency budget \
                     ({next}/{RERANK_OVER_BUDGET_LATCH_AFTER} consecutive before the stage latches off); \
                     returning fused order"
                );
                Reranked::unscored(paths, RerankRun::FailedOpen)
            }
        }
        RerankOutcome::Disable(paths) => {
            disabled.store(true, Ordering::Relaxed);
            Reranked::unscored(paths, RerankRun::Disabled)
        }
    }
}

/// The transcript chunk that won a note, as the vector scan read it.
#[derive(Debug, PartialEq, Eq)]
struct WonChunk {
    index: u32,
    vector_hash: String,
}

/// Note path to the chunk that won the note.
type ChunkWinners = HashMap<String, WonChunk>;

/// The notes a transcript chunk won across the query variants' hit lists. A
/// note several variants found is decided by its closest row.
fn chunk_winners(per_variant: &[Vec<VectorHit>]) -> ChunkWinners {
    let mut best: HashMap<&str, &VectorHit> = HashMap::new();
    for hit in per_variant.iter().flatten() {
        best.entry(&hit.note_path)
            .and_modify(|b| {
                if hit.distance < b.distance {
                    *b = hit;
                }
            })
            .or_insert(hit);
    }
    best.into_values()
        .filter(|hit| hit.kind == EmbeddingKind::TranscriptChunk)
        .map(|hit| {
            let won = WonChunk {
                index: hit.chunk_index,
                vector_hash: hit.vector_hash.clone(),
            };
            (hit.note_path.clone(), won)
        })
        .collect()
}

/// Drop each flagged path whose replacement is also in `paths`, and its entry
/// in `outdated_by`, which is left holding the flagged paths that stay. Every
/// flag is read against the list as it came in, so in a chain only the last
/// note present stays.
fn drop_replaced(paths: &mut Vec<String>, outdated_by: &mut HashMap<String, String>) {
    let candidates: HashSet<String> = paths.iter().cloned().collect();
    paths.retain(|path| outdated_by.get(path).is_none_or(|by| !candidates.contains(by)));
    outdated_by.retain(|_, by| !candidates.contains(by));
}

/// How many candidates a retriever pulls for a call: its configured depth, or
/// `limit` when the caller asks for more than that.
fn retrieval_depth(configured: u32, limit: u32) -> u32 {
    configured.max(limit)
}

impl OracleMcpServer {
    /// `paths` without the notes merged away since the list was read.
    fn drop_tombstones(db: &ReadSnapshot<'_>, mut paths: Vec<String>) -> Result<Vec<String>, McpError> {
        let tombstones = db.tombstones_among(&paths).map_err(Self::err)?;
        paths.retain(|path| !tombstones.contains(path));
        Ok(paths)
    }

    /// [`Self::resolve_note_paths`] for search results: the retrievers leave
    /// merge tombstones out, and a note can become one before it is resolved.
    fn resolve_live_paths(db: &SearchIndex, paths: Vec<String>) -> Result<Vec<NoteRow>, McpError> {
        db.read_snapshot(|db| {
            let live = Self::drop_tombstones(db, paths)?;
            Self::resolve_note_paths(db, live.iter().map(String::as_str))
        })
        .map_err(Self::err)?
    }

    #[allow(clippy::too_many_arguments)]
    fn bm25_paths(
        &self,
        db: &SearchIndex,
        query: &str,
        tags: Option<&[String]>,
        tags_all: bool,
        note_types: &[&str],
        status: Option<&str>,
        k: u32,
    ) -> Result<Vec<String>, McpError> {
        let rows = db
            .search_types(&fts_natural_query(query), tags, tags_all, note_types, status, Some(k))
            .map_err(Self::err)?;
        Ok(rows.iter().map(|n| n.path.clone()).collect())
    }

    /// [`Self::vector_hits`] as a ranked list of note paths.
    #[allow(clippy::too_many_arguments)]
    fn vector_paths(
        &self,
        db: &SearchIndex,
        query: &str,
        tags: Option<&[String]>,
        tags_all: bool,
        note_type: Option<&str>,
        status: Option<&str>,
        k: u32,
    ) -> Result<Vec<String>, McpError> {
        let hits = self.vector_hits(db, query, tags, tags_all, note_type, status, k)?;
        Ok(hits.into_iter().map(|h| h.note_path).collect())
    }

    /// Vector (brute-force cosine) retriever primitive: the top `k` notes, each
    /// with the row that won it. Shared by `run_search_mode` and `run_pipeline`.
    #[allow(clippy::too_many_arguments)]
    fn vector_hits(
        &self,
        db: &SearchIndex,
        query: &str,
        tags: Option<&[String]>,
        tags_all: bool,
        note_type: Option<&str>,
        status: Option<&str>,
        k: u32,
    ) -> Result<Vec<VectorHit>, McpError> {
        let active_model = db.active_embedding_model().map_err(Self::err)?;
        let q_vec = match &self.query_embedder {
            Some(embedder) => embedder.embed_one(query),
            None => vault::embedding::embed_query(query, &active_model, &self.config.inference, &self.cpu),
        }
        .map_err(Self::err)?;
        let hits = db
            .search_vector(
                &q_vec,
                k,
                tags,
                tags_all,
                note_type,
                status,
                &self.config.retrieval.methods.vector.kind_offsets,
            )
            .map_err(Self::err)?;
        self.warn_if_no_embeddings(db, &hits)?;
        Ok(hits)
    }

    /// Graph-expansion primitive: expand `seed_paths` along the materialized
    /// `edges` graph and return the neighbor paths ranked by expansion score
    /// (`Σ w_seed(origin) · edge_weight · hop_decay^(hop-1)`), filtered to the
    /// schema filters. The seed-building and final fusion stay with the caller
    /// (`graph_dispatch` for legacy modes, `run_pipeline` for the configured
    /// graph retriever) so both share the exact same scoring logic.
    #[allow(clippy::too_many_arguments)]
    fn expand_to_graph_paths(
        &self,
        db: &SearchIndex,
        seed_paths: &[String],
        tags: Option<&[String]>,
        tags_all: bool,
        note_type: Option<&str>,
        status: Option<&str>,
        hops: u8,
        edge_kinds: Option<&[String]>,
        min_weight: f32,
        hop_decay: f32,
    ) -> Result<Vec<String>, McpError> {
        let scored = Self::bfs_scores(db, seed_paths, hops, edge_kinds, min_weight, hop_decay)?;
        let mut graph_paths: Vec<String> = Vec::new();
        for (path, _) in scored {
            if Self::note_matches_filters(db, &path, tags, tags_all, note_type, status)? {
                graph_paths.push(path);
            }
        }
        Ok(graph_paths)
    }

    /// The BFS scorer behind [`Self::expand_to_graph_paths`]: every reached
    /// neighbor with its expansion score, by score descending then path
    /// ascending (without the tiebreak, tied neighbors fall back to random
    /// HashMap order). No schema filter is applied here.
    fn bfs_scores(
        db: &SearchIndex,
        seed_paths: &[String],
        hops: u8,
        edge_kinds: Option<&[String]>,
        min_weight: f32,
        hop_decay: f32,
    ) -> Result<Vec<(String, f32)>, McpError> {
        let seed_rank: std::collections::HashMap<&str, usize> =
            seed_paths.iter().enumerate().map(|(i, p)| (p.as_str(), i)).collect();

        let reaches = db
            .expand_graph(seed_paths, hops, edge_kinds, min_weight)
            .map_err(Self::err)?;
        let mut scores: std::collections::HashMap<String, f32> = std::collections::HashMap::new();
        for reach in &reaches {
            let rank = *seed_rank.get(reach.origin_seed.as_str()).unwrap_or(&0);
            // w_seed: better-ranked seeds (rank 0 = top) contribute more.
            let w_seed = 1.0_f32 / (rank as f32 + 1.0);
            let decay = hop_decay.powi(reach.hop as i32 - 1);
            *scores.entry(reach.path.clone()).or_insert(0.0) += w_seed * reach.weight * decay;
        }

        let mut scored: Vec<(String, f32)> = scores.into_iter().collect();
        scored.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        Ok(scored)
    }

    /// PPR counterpart of [`Self::expand_to_graph_paths`]: personalized
    /// PageRank from `seed_paths`, each seed weighted by reciprocal rank
    /// (`1/(rank+1)`, the same weight BFS gives its seeds), then the non-seed
    /// notes by PPR score, filtered to the schema filters. Seeds are left out
    /// as in BFS, so the graph list only adds notes the seeds did not hold.
    /// Stops at `max` notes, so no more of them are read than are returned.
    #[allow(clippy::too_many_arguments)]
    fn ppr_graph_paths(
        &self,
        db: &SearchIndex,
        seed_paths: &[String],
        tags: Option<&[String]>,
        tags_all: bool,
        note_type: Option<&str>,
        status: Option<&str>,
        edge_kinds: Option<&[String]>,
        min_weight: f32,
        params: &vault::search::PprParams,
        max: usize,
    ) -> Result<Vec<String>, McpError> {
        let seeds: Vec<(String, f64)> = seed_paths
            .iter()
            .enumerate()
            .map(|(i, p)| (p.clone(), 1.0 / (i as f64 + 1.0)))
            .collect();
        let ppr = db
            .personalized_pagerank(&seeds, edge_kinds, min_weight, params)
            .map_err(Self::err)?;
        debug!(
            pushes = ppr.pushes,
            capped = ppr.capped,
            scored = ppr.scores.len(),
            "ppr_graph_paths"
        );
        let seed_set: std::collections::HashSet<&str> = seed_paths.iter().map(|p| p.as_str()).collect();
        let mut graph_paths: Vec<String> = Vec::new();
        for (path, _) in ppr.scores {
            if graph_paths.len() == max {
                break;
            }
            if !seed_set.contains(path.as_str())
                && Self::note_matches_filters(db, &path, tags, tags_all, note_type, status)?
            {
                graph_paths.push(path);
            }
        }
        Ok(graph_paths)
    }

    /// Run one search mode against `db` and return resolved `NoteRow`s in rank
    /// order. This is the single dispatch shared by the `knowledge_search` MCP
    /// tool and the `eval` harness, so the eval measures the exact production
    /// retrieval path (no divergent re-implementation). `expand_hops` /
    /// `edge_kinds` / `min_edge_weight` are only consulted by the graph modes.
    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::too_many_arguments)]
    pub fn run_search_mode(
        &self,
        db: &SearchIndex,
        mode: SearchMode,
        query: &str,
        tags: Option<&[String]>,
        tags_all: bool,
        note_type: Option<&str>,
        status: Option<&str>,
        limit: u32,
        expand_hops: u8,
        edge_kinds: Option<&[String]>,
        min_edge_weight: f32,
    ) -> Result<Vec<NoteRow>, McpError> {
        let paths = match mode {
            SearchMode::Bm25 => {
                return db
                    .search(
                        &fts_natural_query(query),
                        tags,
                        tags_all,
                        note_type,
                        status,
                        Some(limit),
                    )
                    .map_err(Self::err);
            }
            SearchMode::Vector => self.vector_paths(db, query, tags, tags_all, note_type, status, limit)?,
            SearchMode::Hybrid => {
                let depth = retrieval_depth(vault::search::K_RRF_INPUT, limit);
                let bm25_paths = self.bm25_paths(db, query, tags, tags_all, note_type.as_slice(), status, depth)?;
                let vec_paths = self.vector_paths(db, query, tags, tags_all, note_type, status, depth)?;
                let fused = vault::search::reciprocal_rank_fusion(
                    &[&bm25_paths, &vec_paths],
                    vault::search::RRF_K,
                    limit as usize,
                );
                fused.into_iter().map(|h| h.note_path).collect()
            }
            SearchMode::Graph | SearchMode::GraphHybrid => self.graph_dispatch(
                db,
                query,
                tags,
                tags_all,
                note_type,
                status,
                limit,
                expand_hops,
                edge_kinds,
                min_edge_weight,
                matches!(mode, SearchMode::GraphHybrid),
            )?,
        };
        // Every mode that ranks paths resolves them here, so none can skip the
        // tombstone check.
        Self::resolve_live_paths(db, paths)
    }

    /// Graph-expansion retrieval shared by `mode=graph` and
    /// `mode=graph-hybrid`.
    ///
    /// 1. Seed via hybrid (BM25 ∪ vector, top `max(K_RRF_INPUT, limit)` each, fused).
    /// 2. Expand the seed set `hops` hops along the materialized `edges` graph
    ///    (`SearchIndex::expand_graph` — the edge read lives in vault; oracle
    ///    never builds edges).
    /// 3. Score each expanded neighbor by `Σ w_seed(origin) · edge_weight ·
    ///    decay^(hop-1)`, then convert to a rank list (RRF consumes order, not
    ///    raw scores). Schema filters apply to the neighbors before scoring.
    /// 4. Fuse: `graph` re-fuses the seed list with the graph list;
    ///    `graph-hybrid` carries the raw BM25 and vector lists in too.
    /// 5. `limit` truncates last.
    #[allow(clippy::too_many_arguments)]
    fn graph_dispatch(
        &self,
        db: &SearchIndex,
        query: &str,
        tags: Option<&[String]>,
        tags_all: bool,
        note_type: Option<&str>,
        status: Option<&str>,
        limit: u32,
        hops: u8,
        edge_kinds: Option<&[String]>,
        min_weight: f32,
        include_base_lists: bool,
    ) -> Result<Vec<String>, McpError> {
        let depth = retrieval_depth(vault::search::K_RRF_INPUT, limit);
        let bm25_paths = self.bm25_paths(db, query, tags, tags_all, note_type.as_slice(), status, depth)?;
        let vec_paths = self.vector_paths(db, query, tags, tags_all, note_type, status, depth)?;

        // Seed list = the hybrid-fused order; seed rank feeds w_seed.
        let seed_fused =
            vault::search::reciprocal_rank_fusion(&[&bm25_paths, &vec_paths], vault::search::RRF_K, depth as usize);
        let seed_paths: Vec<String> = seed_fused.iter().map(|h| h.note_path.clone()).collect();

        // Expand and score (edge read lives in vault). Legacy graph modes use
        // the built-in GRAPH_HOP_DECAY; the configured pipeline passes its own.
        let graph_paths = self.expand_to_graph_paths(
            db,
            &seed_paths,
            tags,
            tags_all,
            note_type,
            status,
            hops,
            edge_kinds,
            min_weight,
            GRAPH_HOP_DECAY,
        )?;

        // Fuse. graph: seed ⊕ graph. graph-hybrid: bm25 ⊕ vector ⊕ graph.
        let fused = if include_base_lists {
            vault::search::reciprocal_rank_fusion(
                &[&bm25_paths, &vec_paths, &graph_paths],
                vault::search::RRF_K,
                limit as usize,
            )
        } else {
            vault::search::reciprocal_rank_fusion(&[&seed_paths, &graph_paths], vault::search::RRF_K, limit as usize)
        };
        Ok(fused.into_iter().map(|h| h.note_path).collect())
    }

    /// Run the operator-configured pipeline (`self.config.retrieval`). The
    /// `configured` target of `sb oracle eval` calls this so the eval scores the
    /// exact live pipeline `knowledge_search` runs for a no-`mode` query.
    #[allow(clippy::too_many_arguments)]
    pub fn run_configured_pipeline(
        &self,
        db: &SearchIndex,
        query: &str,
        tags: Option<&[String]>,
        tags_all: bool,
        note_type: Option<&str>,
        status: Option<&str>,
        limit: u32,
    ) -> Result<Vec<NoteRow>, McpError> {
        self.run_configured_pipeline_traced(db, query, tags, tags_all, note_type, status, limit)
            .map(|run| run.rows)
    }

    /// [`Self::run_configured_pipeline`], also reporting whether the rerank
    /// stage ran. The `configured` target of `sb oracle eval` uses this.
    #[allow(clippy::too_many_arguments)]
    pub fn run_configured_pipeline_traced(
        &self,
        db: &SearchIndex,
        query: &str,
        tags: Option<&[String]>,
        tags_all: bool,
        note_type: Option<&str>,
        status: Option<&str>,
        limit: u32,
    ) -> Result<PipelineRun, McpError> {
        let queries = self.transform_queries(&self.config.retrieval, query);
        self.run_pipeline_traced(
            db,
            &self.config.retrieval,
            query,
            &queries,
            tags,
            tags_all,
            note_type,
            status,
            limit,
        )
    }

    /// Stage 1 (query transform) in isolation, with NO DB access. This is the
    /// LLM-bearing step (it shells to `vault::fabric`); it must run BEFORE the
    /// global `SearchIndex` mutex is taken so a slow/flaky transform can't
    /// freeze every other MCP tool call and the watcher task behind the lock.
    /// Fails open to the original query.
    pub fn transform_queries(&self, cfg: &RetrievalConfig, query: &str) -> Vec<String> {
        if cfg.query_transform.enabled {
            match crate::transform::fabric_transform(&cfg.query_transform, query) {
                Ok(qs) if !qs.is_empty() => qs,
                Ok(_) => vec![query.to_string()],
                Err(e) => {
                    warn!("query transform failed; falling back to original query: {e}");
                    vec![query.to_string()]
                }
            }
        } else {
            vec![query.to_string()]
        }
    }

    /// Compose the configured retrieval pipeline for a query that arrived with
    /// no explicit `mode`. Stage order is fixed:
    /// `transform -> retrieve -> fuse -> rerank -> exclude -> outdated -> truncate`. Each
    /// method/stage is gated by its `enabled` flag in `cfg`. Shares the BM25 /
    /// vector / graph primitives with `run_search_mode`, so the legacy modes and
    /// the configured pipeline never diverge.
    #[allow(clippy::too_many_arguments)]
    pub fn run_pipeline(
        &self,
        db: &SearchIndex,
        cfg: &RetrievalConfig,
        query: &str,
        queries: &[String],
        tags: Option<&[String]>,
        tags_all: bool,
        note_type: Option<&str>,
        status: Option<&str>,
        limit: u32,
    ) -> Result<Vec<NoteRow>, McpError> {
        self.run_pipeline_traced(db, cfg, query, queries, tags, tags_all, note_type, status, limit)
            .map(|run| run.rows)
    }

    /// [`Self::run_pipeline`], also reporting what the rerank stage did and
    /// how long retrieval took.
    #[allow(clippy::too_many_arguments)]
    pub fn run_pipeline_traced(
        &self,
        db: &SearchIndex,
        cfg: &RetrievalConfig,
        query: &str,
        queries: &[String],
        tags: Option<&[String]>,
        tags_all: bool,
        note_type: Option<&str>,
        status: Option<&str>,
        limit: u32,
    ) -> Result<PipelineRun, McpError> {
        debug!(
            query = %query,
            vector = cfg.methods.vector.enabled,
            bm25 = cfg.methods.bm25.enabled,
            graph = cfg.methods.graph.enabled,
            rerank = cfg.rerank.enabled,
            rerank_text = ?cfg.rerank.text,
            extra_graph = cfg.rerank.extra.graph.enabled,
            extra_bm25 = cfg.rerank.extra.bm25.enabled,
            transform = cfg.query_transform.enabled,
            outdated = cfg.outdated.enabled,
            limit,
            "run_pipeline"
        );
        let started = Instant::now();

        // Stage 1 (query transform) already ran in `transform_queries` BEFORE
        // the DB lock was taken; `queries` is its output (the original query
        // verbatim when transform is disabled). The original `query` is kept
        // separately for the rerank stage, which scores against it.

        // Stage 2 - retrieve: one ranked list per enabled method, paired with
        // the fusion weight it contributes (vector has no `weight` field, so it
        // always contributes at weight 1.0). Each method retrieves with every
        // query variant and unions the lists before fusion - the identity for
        // the common single-query case, the multi-query union otherwise.
        let mut lists: Vec<(Vec<String>, f32)> = Vec::new();
        let mut winners = ChunkWinners::new();
        if cfg.methods.vector.enabled {
            let per_variant = queries
                .iter()
                .map(|q| {
                    self.vector_hits(
                        db,
                        q,
                        tags,
                        tags_all,
                        note_type,
                        status,
                        retrieval_depth(cfg.methods.vector.top_k, limit),
                    )
                })
                .collect::<Result<Vec<_>, _>>()?;
            if cfg.rerank.text == RerankText::Matched {
                winners = chunk_winners(&per_variant);
            }
            let paths = per_variant
                .into_iter()
                .map(|hits| hits.into_iter().map(|h| h.note_path).collect())
                .collect();
            lists.push((crate::transform::union_lists(paths), 1.0));
        }
        if cfg.methods.bm25.enabled {
            let per_variant = queries
                .iter()
                .map(|q| {
                    self.bm25_paths(
                        db,
                        q,
                        tags,
                        tags_all,
                        note_type.as_slice(),
                        status,
                        retrieval_depth(cfg.methods.bm25.top_k, limit),
                    )
                })
                .collect::<Result<Vec<_>, _>>()?;
            lists.push((crate::transform::union_lists(per_variant), cfg.methods.bm25.weight));
        }
        if cfg.methods.graph.enabled {
            let per_variant = queries
                .iter()
                .map(|q| self.pipeline_graph_paths(db, cfg, q, tags, tags_all, note_type, status, limit))
                .collect::<Result<Vec<_>, _>>()?;
            lists.push((crate::transform::union_lists(per_variant), cfg.methods.graph.weight));
        }

        if lists.is_empty() {
            warn!("run_pipeline: no retrieval methods enabled; returning no results");
            return Ok(PipelineRun {
                rows: Vec::new(),
                rerank: RerankRun::Off,
                rerank_top_score: None,
                outdated_by: HashMap::new(),
                latency: started.elapsed(),
            });
        }

        // Candidate pool kept ahead of the final truncate so the later exclude
        // and rerank stages have headroom and the result still fills `limit`.
        let candidate_limit = (limit as usize)
            .max(vault::search::K_RRF_INPUT as usize)
            .max(if cfg.rerank.enabled { cfg.rerank.input_k as usize } else { 0 });

        // Stage 3 - fuse. Always via weighted RRF, including the single-method
        // case: RRF preserves a lone positive-weight list's order exactly, but a
        // zero-weight list contributes nothing, so a demoted retriever stays out
        // of the result whether it is enabled alone or alongside others. The old
        // single-method passthrough ignored the weight and returned a 0.0-weight
        // method at full strength - inconsistent with the multi-method path.
        let weighted: Vec<(&[String], f32)> = lists.iter().map(|(p, w)| (p.as_slice(), *w)).collect();
        let fused_paths: Vec<String> =
            vault::search::reciprocal_rank_fusion_weighted(&weighted, cfg.fusion.k, candidate_limit)
                .into_iter()
                .map(|h| h.note_path)
                .collect();

        // Stage 4 - rerank (cross-encoder): reorder the top `input_k` fused
        // candidates and any extra ones, latency-budgeted with a fail-open probe.
        let reranked = if cfg.rerank.enabled {
            self.maybe_rerank(db, cfg, query, fused_paths, &winners, tags, tags_all, note_type, status)?
        } else {
            Reranked::unscored(fused_paths, RerankRun::Off)
        };

        // The rest reads one snapshot, taken after inference: a note merged
        // away while the query was embedded or reranked is dropped here, and
        // no stage below sees another state of the index than the one before.
        let candidates = reranked.paths;
        let (rows, outdated_by) = db
            .read_snapshot(|db| -> Result<_, McpError> {
                let live = Self::drop_tombstones(db, candidates)?;

                // Stage 5 - exclude filters: drop stub (quality=low) and
                // short-body notes from the candidates, in rank order.
                let mut kept_paths = self.apply_exclude_filters(db, &live, &cfg.exclude)?;

                // After the exclude filters, so a replacement they drop never
                // costs the result the older note as well.
                let mut outdated_by = HashMap::new();
                if cfg.outdated.enabled {
                    outdated_by = db.outdated_among(&kept_paths).map_err(Self::err)?;
                    drop_replaced(&mut kept_paths, &mut outdated_by);
                    // A replacement merged away since the flag was set is no
                    // note to send the caller to.
                    let replacements: Vec<String> = outdated_by.values().cloned().collect();
                    let merged = db.tombstones_among(&replacements).map_err(Self::err)?;
                    outdated_by.retain(|_, by| !merged.contains(by));
                }

                // Stage 6 - truncate to `limit`, resolve to NoteRows in rank order.
                let page = kept_paths.iter().take(limit as usize).map(String::as_str);
                Ok((Self::resolve_note_paths(db, page)?, outdated_by))
            })
            .map_err(Self::err)??;
        Ok(PipelineRun {
            rows,
            rerank: reranked.run,
            rerank_top_score: reranked.top_score,
            outdated_by,
            latency: started.elapsed(),
        })
    }

    /// Apply the post-fusion exclude filters to a ranked candidate list,
    /// preserving rank order. `stub` drops notes whose cortex `quality` column
    /// is `low` (the only stub signal in the `notes` table - the richer
    /// `[stub-body]` marker lives in frontmatter, not a queryable column).
    /// `min_body_chars` drops notes whose retrieved body is shorter than the
    /// threshold. With both off the list passes through untouched. A path that
    /// no longer resolves is left in place; `resolve_note_paths` skips it later.
    fn apply_exclude_filters(
        &self,
        db: &SearchIndex,
        paths: &[String],
        cfg: &ExcludeConfig,
    ) -> Result<Vec<String>, McpError> {
        if !cfg.stub && cfg.min_body_chars == 0 {
            return Ok(paths.to_vec());
        }
        let mut kept = Vec::with_capacity(paths.len());
        for path in paths {
            if cfg.stub
                && let Some(q) = db.note_quality(path).map_err(Self::err)?
                && q.eq_ignore_ascii_case("low")
            {
                continue;
            }
            if cfg.min_body_chars > 0
                && let Some(note) = db.get_note(path).map_err(Self::err)?
                && note.body.chars().count() < cfg.min_body_chars
            {
                continue;
            }
            kept.push(path.clone());
        }
        Ok(kept)
    }

    /// Build the graph retriever's ranked list for the configured pipeline:
    /// seed from the hybrid (bm25 + vector) fused order - mirroring the legacy
    /// graph modes - then score the graph with the configured `algorithm`
    /// (`bfs` expansion or `ppr`) and cap at the method's `top-k`. Both
    /// algorithms get the same seed list, so they differ only in the scorer.
    /// The legacy `graph`/`graph-hybrid` modes always use BFS. Off by default, so this runs only when the
    /// operator explicitly enables graph; it re-runs bm25/vector for the seed.
    #[allow(clippy::too_many_arguments)]
    fn pipeline_graph_paths(
        &self,
        db: &SearchIndex,
        cfg: &RetrievalConfig,
        query: &str,
        tags: Option<&[String]>,
        tags_all: bool,
        note_type: Option<&str>,
        status: Option<&str>,
        limit: u32,
    ) -> Result<Vec<String>, McpError> {
        let depth = retrieval_depth(vault::search::K_RRF_INPUT, limit);
        let bm25 = self.bm25_paths(db, query, tags, tags_all, note_type.as_slice(), status, depth)?;
        let vec = self.vector_paths(db, query, tags, tags_all, note_type, status, depth)?;
        let seed = vault::search::reciprocal_rank_fusion(&[&bm25, &vec], cfg.fusion.k, depth as usize);
        let seed_paths: Vec<String> = seed.iter().map(|h| h.note_path.clone()).collect();
        let graph = &cfg.methods.graph;
        let mut g = match graph.algorithm {
            GraphAlgorithm::Bfs => self.expand_to_graph_paths(
                db,
                &seed_paths,
                tags,
                tags_all,
                note_type,
                status,
                // Honor the same hard cap as the per-call graph modes: a misconfigured
                // `retrieval.methods.graph.hops` must not bypass the traversal-cost bound.
                graph.hops.min(super::MAX_EXPAND_HOPS),
                Some(&graph.edge_kinds),
                graph.min_edge_weight,
                graph.hop_decay,
            )?,
            GraphAlgorithm::Ppr => self.ppr_graph_paths(
                db,
                &seed_paths,
                tags,
                tags_all,
                note_type,
                status,
                Some(&graph.edge_kinds),
                graph.min_edge_weight,
                &graph.ppr_params(),
                usize::MAX,
            )?,
        };
        g.truncate(retrieval_depth(cfg.methods.graph.top_k, limit) as usize);
        Ok(g)
    }

    /// Cross-encoder rerank of the top `input_k` fused candidates (stage 4).
    ///
    /// The cross-encoder's backend resolves from `inference:` (the same
    /// `backend` and `threads` query embedding uses) against the detected CPU.
    /// Latency-budgeted with a warmup probe: time one `(query, doc)` pair,
    /// project the batch cost linearly (`project_batch_ms`), and if it exceeds
    /// `latency_budget_ms` skip the stage **for this query** (fail-open to the
    /// fused order) with a WARN. `RERANK_OVER_BUDGET_LATCH_AFTER` consecutive
    /// over-budget queries latch the stage off for the process; a
    /// within-budget query resets the streak. A model-load failure or a probe
    /// scoring error latches it off immediately. Reranks only the head; the
    /// tail beyond `input_k` keeps its fused order. The enabled sources of
    /// `rerank.extra` add candidates to the head, under the caller's filters.
    /// `winners` holds the chunks `rerank.text: matched` scores, else nothing.
    /// Returns the list and what the stage did.
    #[allow(clippy::too_many_arguments)]
    fn maybe_rerank(
        &self,
        db: &SearchIndex,
        cfg: &RetrievalConfig,
        query: &str,
        fused_paths: Vec<String>,
        winners: &ChunkWinners,
        tags: Option<&[String]>,
        tags_all: bool,
        note_type: Option<&str>,
        status: Option<&str>,
    ) -> Result<Reranked, McpError> {
        // Once latched (model load failed, probe errored, or the over-budget
        // streak hit the threshold), stay off so every subsequent query does
        // not re-pay the probe.
        static RERANK_DISABLED: AtomicBool = AtomicBool::new(false);
        static RERANK_OVER_BUDGET_STREAK: AtomicU32 = AtomicU32::new(0);
        // Injected into the testable core below so the head/tail split, probe,
        // and budget branch are unit-testable with `MockReranker` without a
        // model load.
        let reranker = match &self.reranker {
            Some(injected) => injected.clone(),
            None => {
                if RERANK_DISABLED.load(Ordering::Relaxed) {
                    return Ok(Reranked::unscored(fused_paths, RerankRun::Disabled));
                }
                match vault::search::get_or_load_reranker(&cfg.rerank.model, &self.config.inference, &self.cpu) {
                    Ok(r) => r,
                    Err(e) => {
                        warn!(
                            "rerank disabled for this process: failed to load model {}: {e}",
                            cfg.rerank.model
                        );
                        RERANK_DISABLED.store(true, Ordering::Relaxed);
                        return Ok(Reranked::unscored(fused_paths, RerankRun::Disabled));
                    }
                }
            }
        };

        let extras = self.extra_candidates(db, cfg, query, &fused_paths, tags, tags_all, note_type, status)?;
        let outcome =
            Self::rerank_within_budget(db, &cfg.rerank, query, fused_paths, winners, &extras, reranker.as_ref())?;
        Ok(settle_rerank_outcome(
            outcome,
            &RERANK_OVER_BUDGET_STREAK,
            &RERANK_DISABLED,
        ))
    }

    /// The rerank stage, pure over an injected [`Reranker`] and the DB - no
    /// model loader, no process-global latch or streak. Returns the reordered
    /// list, or the fused order tagged with why (`OverBudget` for a projected
    /// batch over the budget, `Disable` for a probe scoring error). `extras`
    /// join the scored head per [`RerankInput::plan`]; a list that is not
    /// reordered never holds them. A note in `winners` is scored on that chunk.
    /// Unit-tested with `MockReranker`.
    fn rerank_within_budget(
        db: &SearchIndex,
        cfg: &RerankConfig,
        query: &str,
        fused_paths: Vec<String>,
        winners: &ChunkWinners,
        extras: &[ExtraCandidates],
        reranker: &dyn Reranker,
    ) -> Result<RerankOutcome, McpError> {
        let input_k = cfg.input_k as usize;
        if input_k == 0 {
            return Ok(RerankOutcome::FailOpen(fused_paths));
        }

        // Cloned up front so the fail-open branches can return `fused_paths`
        // without borrow conflicts.
        let input = RerankInput::plan(&fused_paths, input_k, extras);
        // At most one fused note and no extra joined it: nothing to reorder. A
        // lone extra is still scored, because a fused order never holds it.
        if fused_paths.len() <= 1 && input.scored == fused_paths {
            return Ok(RerankOutcome::FailOpen(fused_paths));
        }

        // Resolve candidate texts, truncated.
        let mut items: Vec<(String, String)> = Vec::with_capacity(input.scored.len());
        for path in &input.scored {
            if let Some(note) = db.get_note(path).map_err(Self::err)? {
                let text = match Self::matched_chunk(db, path, winners)? {
                    Some(chunk) => chunk,
                    None if !note.summary.is_empty() => note.summary,
                    None => note.body,
                };
                let text: String = text.chars().take(RERANK_TEXT_MAX_CHARS).collect();
                items.push((path.clone(), text));
            }
        }
        if items.is_empty() {
            return Ok(RerankOutcome::FailOpen(fused_paths));
        }

        // Warmup probe: time one pair, project the full batch linearly.
        let probe_doc = [items[0].1.as_str()];
        let start = Instant::now();
        if let Err(e) = reranker.score(query, &probe_doc) {
            warn!("rerank disabled for this process: probe scoring failed: {e}");
            return Ok(RerankOutcome::Disable(fused_paths));
        }
        let per_pair_ms = start.elapsed().as_secs_f64() * 1000.0;
        let projected = vault::search::project_batch_ms(per_pair_ms, items.len());
        if projected > cfg.latency_budget_ms as f64 {
            warn!(
                "rerank probe over budget: projected {projected:.0} ms for {} pairs \
                 ({per_pair_ms:.0} ms/pair, one batched forward) exceeds budget {} ms",
                items.len(),
                cfg.latency_budget_ms
            );
            return Ok(RerankOutcome::OverBudget(fused_paths));
        }

        // Within budget: rerank the head, then append the rest in fused order.
        let scored = vault::search::rerank_paths(reranker, query, &items).map_err(Self::err)?;
        let Some((_, top_score)) = scored.first() else {
            return Ok(RerankOutcome::FailOpen(fused_paths));
        };
        let top_score = *top_score;
        let out = scored.into_iter().map(|(path, _)| path).chain(input.rest).collect();
        Ok(RerankOutcome::Reordered(out, top_score))
    }

    /// The text of the chunk that won `path`, if one did. A row cortex removed or
    /// replaced since the vector scan is a WARN and `None`, so the search still
    /// answers and never scores a text the vector did not come from.
    fn matched_chunk(db: &SearchIndex, path: &str, winners: &ChunkWinners) -> Result<Option<String>, McpError> {
        let Some(won) = winners.get(path) else {
            return Ok(None);
        };
        let text = db
            .embedding_row_text(path, EmbeddingKind::TranscriptChunk, won.index, &won.vector_hash)
            .map_err(Self::err)?;
        if text.is_none() {
            warn!(
                "rerank: chunk {} of {path} was re-embedded or removed; scoring its summary",
                won.index
            );
        }
        Ok(text)
    }

    /// True when the note at `path` matches the (optional) schema filters.
    /// A missing note fails the check (it cannot be a valid result). `tags`
    /// is OR semantics (any one tag matches), matching the `Filter::and_tags`
    /// mode the caller asked for (`tags_all`) - checked
    /// against the resolved `NoteRow`'s JSON `tags` column rather than the
    /// `note_tags` facet, since the row is already loaded here.
    fn note_matches_filters(
        db: &SearchIndex,
        path: &str,
        tags: Option<&[String]>,
        tags_all: bool,
        note_type: Option<&str>,
        status: Option<&str>,
    ) -> Result<bool, McpError> {
        let Some(note) = db.get_note(path).map_err(Self::err)? else {
            return Ok(false);
        };
        let tags_ok = match tags {
            None | Some([]) => true,
            Some(wanted) => {
                let note_tags: Vec<String> = serde_json::from_str(&note.tags).unwrap_or_default();
                match tags_all {
                    true => wanted.iter().all(|t| note_tags.contains(t)),
                    false => wanted.iter().any(|t| note_tags.contains(t)),
                }
            }
        };
        let ok = tags_ok && note_type.is_none_or(|t| note.note_type == t) && status.is_none_or(|s| note.status == s);
        Ok(ok)
    }
}

#[cfg(test)]
mod tests;
