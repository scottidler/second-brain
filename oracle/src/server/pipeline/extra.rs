//! Rerank extra candidates (design:
//! `docs/plan/2026-12-27-oracle-measured-experiments.md`): notes the fused head
//! lacks, added to the rerank input. A fused list below weight 0.5545 can never
//! enter a full head; this seam gives a source an exact number of slots.

use super::OracleMcpServer;
use crate::config::{ExtraMode, RetrievalConfig};
use rmcp::ErrorData as McpError;
use std::collections::HashSet;
use tracing::debug;
use vault::schema::NoteType;
use vault::search::SearchIndex;

/// What one enabled source proposes, best first.
pub(super) struct ExtraCandidates {
    pub(super) paths: Vec<String>,
    pub(super) mode: ExtraMode,
}

/// The fused list split into what rerank scores and what follows it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct RerankInput {
    /// The kept fused head, then the extras in source order.
    pub(super) scored: Vec<String>,
    /// The displaced head notes and the rest of the fused list, in fused order.
    pub(super) rest: Vec<String>,
}

impl RerankInput {
    /// Add `extras` to the top `input_k` of `fused`. A path the head or an
    /// earlier source holds is dropped. `Substitute` extras fill unused slots
    /// first, then displace the last fused ranks, so they never raise the pair
    /// count above `input_k`; `Additive` extras are scored on top of it.
    pub(super) fn plan(fused: &[String], input_k: usize, extras: &[ExtraCandidates]) -> Self {
        let (head, tail) = fused.split_at(input_k.min(fused.len()));
        let mut claimed: HashSet<&str> = head.iter().map(String::as_str).collect();
        let mut added: Vec<String> = Vec::new();
        let mut substituted = 0usize;
        for source in extras {
            for path in &source.paths {
                if source.mode == ExtraMode::Substitute && substituted == input_k {
                    break;
                }
                if !claimed.insert(path) {
                    continue;
                }
                added.push(path.clone());
                if source.mode == ExtraMode::Substitute {
                    substituted += 1;
                }
            }
        }
        let (kept, displaced) = head.split_at(head.len().min(input_k - substituted));
        Self {
            scored: kept.iter().cloned().chain(added).collect(),
            rest: displaced
                .iter()
                .chain(tail.iter().filter(|p| !claimed.contains(p.as_str())))
                .cloned()
                .collect(),
        }
    }
}

/// The note types a source limited to `configured` may propose when the caller
/// filters on `requested`. An empty list is every type; `None` means the two
/// exclude each other and the source has nothing to propose.
fn proposable_types<'a>(configured: &[NoteType], requested: Option<&'a str>) -> Option<Vec<&'a str>> {
    match requested {
        None => Some(configured.iter().map(NoteType::as_str).collect()),
        Some(t) => (configured.is_empty() || configured.iter().any(|c| c.as_str() == t)).then(|| vec![t]),
    }
}

impl OracleMcpServer {
    /// What each enabled source of `retrieval.rerank.extra` proposes for this
    /// query, in slot order. The caller's filters apply to every proposal. The
    /// graph source is PPR seeded from the fused head, with the `ppr-*` and
    /// `min-edge-weight` keys of `retrieval.methods.graph`. The bm25 source is
    /// the best keyword matches of its own note types outside the fused head.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn extra_candidates(
        &self,
        db: &SearchIndex,
        cfg: &RetrievalConfig,
        query: &str,
        fused: &[String],
        tags: Option<&[String]>,
        tags_all: bool,
        note_type: Option<&str>,
        status: Option<&str>,
    ) -> Result<Vec<ExtraCandidates>, McpError> {
        let head = &fused[..fused.len().min(cfg.rerank.input_k as usize)];
        let mut extras = Vec::new();
        let graph = &cfg.rerank.extra.graph;
        if graph.enabled && !head.is_empty() {
            let paths = self.ppr_graph_paths(
                db,
                head,
                tags,
                tags_all,
                note_type,
                status,
                Some(&graph.edge_kinds),
                cfg.methods.graph.min_edge_weight,
                &cfg.methods.graph.ppr_params(),
                graph.n as usize,
            )?;
            debug!(proposed = paths.len(), mode = ?graph.mode, "extra_candidates: graph");
            extras.push(ExtraCandidates {
                paths,
                mode: graph.mode,
            });
        }
        let bm25 = &cfg.rerank.extra.bm25;
        // FTS5 rejects an empty expression, and a blank query matches nothing.
        if bm25.enabled
            && !query.trim().is_empty()
            && let Some(note_types) = proposable_types(&bm25.note_types, note_type)
        {
            // The head can hold at most `head.len()` of the matches.
            let depth = bm25.n.saturating_add(head.len() as u32);
            let mut paths = self.bm25_paths(db, query, tags, tags_all, &note_types, status, depth)?;
            paths.retain(|p| !head.contains(p));
            paths.truncate(bm25.n as usize);
            debug!(proposed = paths.len(), mode = ?bm25.mode, "extra_candidates: bm25");
            extras.push(ExtraCandidates { paths, mode: bm25.mode });
        }
        Ok(extras)
    }
}
