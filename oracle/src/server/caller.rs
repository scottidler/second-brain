//! Who made a tool call, and the two places a served call is recorded.

use rmcp::ErrorData as McpError;
use rmcp::handler::server::common::{AsRequestContext, FromContextPart};
use serde_json::{Map, Value, json};
use tracing::warn;

use super::{OracleMcpServer, PipelineRun, RerankRun};
use crate::serve_log::{CLI_CLIENT, Read, Search};
use crate::tools::KnowledgeSearchRequest;

/// `client` when a peer sent no `clientInfo`.
const UNKNOWN_CLIENT: &str = "unknown";

/// The caller of one tool call, as the serve log records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    /// The MCP `clientInfo.name`, or `cli` for `sb oracle call`.
    pub client: String,
    /// The request's `_meta` as JSON, when it carried any.
    pub meta: Option<String>,
}

impl Caller {
    /// `sb oracle call`: no MCP peer and no `_meta`.
    pub fn cli() -> Self {
        Self {
            client: CLI_CLIENT.to_string(),
            meta: None,
        }
    }
}

impl<C: AsRequestContext> FromContextPart<C> for Caller {
    fn from_context_part(context: &mut C) -> Result<Self, McpError> {
        let context = context.as_request_context();
        let client = match context.peer.peer_info() {
            Some(info) => info.client_info.name.clone(),
            None => UNKNOWN_CLIENT.to_string(),
        };
        let meta = (!context.meta.0.is_empty()).then(|| Value::Object(context.meta.0.clone()).to_string());
        Ok(Self { client, meta })
    }
}

/// The schema filters `req` sets, under their request names. `None` when it
/// sets none.
fn filters_json(req: &KnowledgeSearchRequest) -> Option<String> {
    let mut filters = Map::new();
    if let Some(tags) = req.tags.as_ref().filter(|t| !t.is_empty()) {
        filters.insert("tags".to_string(), json!(tags));
        let mode = if req.tags_mode.unwrap_or_default().is_all() { "all" } else { "any" };
        filters.insert("tags_mode".to_string(), json!(mode));
    }
    if let Some(note_type) = &req.note_type {
        filters.insert("note_type".to_string(), json!(note_type.as_str()));
    }
    if let Some(status) = &req.status {
        filters.insert("status".to_string(), json!(status.as_str()));
    }
    (!filters.is_empty()).then(|| Value::Object(filters).to_string())
}

impl OracleMcpServer {
    /// Record one served search. Call it with the index mutex released: the
    /// append can wait on another process's write. A failure is a WARN, never
    /// the tool call's error.
    pub(super) fn log_search(
        &self,
        caller: &Caller,
        req: &KnowledgeSearchRequest,
        mode: &str,
        k: u32,
        run: &PipelineRun,
    ) {
        let Some(log) = &self.serve_log else { return };
        let paths: Vec<String> = run.rows.iter().map(|r| r.path.clone()).collect();
        let filters = filters_json(req);
        let search = Search {
            client: &caller.client,
            meta: caller.meta.as_deref(),
            query: &req.query,
            mode,
            filters: filters.as_deref(),
            k,
            paths: &paths,
            rerank_ran: run.rerank == RerankRun::Ran,
            rerank_top_score: run.rerank_top_score,
            latency: run.latency,
        };
        if let Err(e) = Self::block_in_place_compat(|| log.append_search(&search)) {
            warn!("serve log: search not recorded in {}: {e:#}", log.path().display());
        }
    }

    /// Record one served read, under the same rules as [`Self::log_search`].
    pub(super) fn log_read(&self, caller: &Caller, path: &str) {
        let Some(log) = &self.serve_log else { return };
        let read = Read {
            client: &caller.client,
            meta: caller.meta.as_deref(),
            path,
        };
        if let Err(e) = Self::block_in_place_compat(|| log.append_read(&read)) {
            warn!("serve log: read not recorded in {}: {e:#}", log.path().display());
        }
    }
}

#[cfg(test)]
mod tests;
