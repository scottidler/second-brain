//! `sb oracle eval --mine-queries`: Scott's own past `knowledge_search`
//! queries, read from the Claude Code transcripts clyde catalogs, as an eval
//! query set.
//!
//! clyde's `session export` is the session list: it spans every host clyde
//! has indexed and carries each session's resolved `scope`. Only `personal`
//! sessions qualify; a `work`, missing or unknown scope drops the session
//! before its transcript is opened (fail closed). Scope is clyde's decision,
//! never re-derived from a cwd or repo path: a `scottidler/` repo can be
//! `work`, and a personal session often has no repo at all.
//!
//! The export body carries message text only, not tool calls, so the queries
//! come from the transcript files the export points at: the live
//! `transcript-path`, else the staged copy, plus the session's subagent
//! transcripts.
//!
//! The tool results in those files also label the queries, with no human and
//! no LLM: the paths read after a search returned them (`reads:`), and the
//! queries whose every call returned nothing (`zero-hit: true`).

use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use eyre::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::cache::stable_hash;

/// The one clyde scope whose sessions are mined.
pub const PERSONAL_SCOPE: &str = "personal";
/// Tool name suffix of oracle's search tool in a transcript (`mcp__oracle__knowledge_search`).
const SEARCH_TOOL: &str = "knowledge_search";
/// Tool name suffix of oracle's read tool.
const READ_TOOL: &str = "note_read";
/// Prefix of every mined query id.
const MINED_ID_PREFIX: &str = "mined-";

/// The slice of clyde's `session export` envelope the miner reads. Unknown
/// fields are ignored: the envelope is clyde's additive-within-major contract.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct ExportEnvelope {
    pub sessions: Vec<ExportSession>,
}

/// One exported session: its id, scope and transcript locations.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct ExportSession {
    pub session_id: String,
    /// `work` | `personal` in clyde's contract; `None` when the key is absent.
    #[serde(default)]
    pub scope: Option<String>,
    pub transcript_path: PathBuf,
    pub project_dir: PathBuf,
    #[serde(default)]
    pub staged_path: Option<PathBuf>,
}

/// Why a session's scope admits or drops it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeVerdict {
    Personal,
    Work,
    /// Missing, or a value outside clyde's vocabulary.
    Unknown,
}

impl ExportSession {
    /// The session's scope verdict. Only [`ScopeVerdict::Personal`] is mined.
    pub fn scope_verdict(&self) -> ScopeVerdict {
        match self.scope.as_deref() {
            Some(PERSONAL_SCOPE) => ScopeVerdict::Personal,
            Some("work") => ScopeVerdict::Work,
            _ => ScopeVerdict::Unknown,
        }
    }

    /// The transcript files to read: the live transcript if it is a file, else
    /// the staged copy, then every `*.jsonl` under that layout's `subagents/`,
    /// sorted. Empty when neither the live nor the staged transcript exists.
    pub fn transcript_files(&self) -> Result<Vec<PathBuf>> {
        let (parent, subagents) = if self.transcript_path.is_file() {
            (
                self.transcript_path.clone(),
                self.project_dir.join(&self.session_id).join("subagents"),
            )
        } else {
            match &self.staged_path {
                Some(staged) if staged.join(format!("{}.jsonl", self.session_id)).is_file() => (
                    staged.join(format!("{}.jsonl", self.session_id)),
                    staged.join("subagents"),
                ),
                _ => return Ok(Vec::new()),
            }
        };
        let mut files = vec![parent];
        if subagents.is_dir() {
            let mut subs = Vec::new();
            for entry in std::fs::read_dir(&subagents).with_context(|| format!("reading {}", subagents.display()))? {
                let path = entry
                    .with_context(|| format!("reading {}", subagents.display()))?
                    .path();
                if path.extension().is_some_and(|e| e == "jsonl") && path.is_file() {
                    subs.push(path);
                }
            }
            subs.sort();
            files.extend(subs);
        }
        Ok(files)
    }
}

/// One `knowledge_search` call in a transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchCall {
    pub query: String,
    /// The paths the call returned, in rank order. `None` when the transcript
    /// does not show them: the call failed, has no result, or its result was
    /// too large to be stored inline.
    pub ranked: Option<Vec<String>>,
    /// The paths in `ranked` that a later `note_read` opened.
    pub reads: BTreeSet<String>,
}

/// A tool call whose result has not been seen yet.
enum Pending {
    /// Index of the search in the output.
    Search(usize),
    /// A read of `path`, and the searches that had returned it by then.
    Read { path: String, after: Vec<usize> },
}

/// Every `knowledge_search` call with a query in one JSONL transcript, in
/// order, with its ranked paths and the reads that followed it.
///
/// A read counts for every search whose result, already in the transcript when
/// the read was issued, holds the read path. A read that failed or found no
/// note does not count. Claude Code also logs each API request, which repeats
/// earlier calls under their own ids, so an id counts once. Lines that are not
/// JSON are skipped: a transcript is a log, and a torn last line is normal.
pub fn searches_in_transcript(text: &str) -> Vec<SearchCall> {
    let mut searches: Vec<SearchCall> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut pending: HashMap<String, Pending> = HashMap::new();
    for line in text.lines() {
        // Transcripts run to gigabytes: parse only a line that can matter.
        if !line.contains(SEARCH_TOOL) && !line.contains(READ_TOOL) && !pending.keys().any(|id| line.contains(id)) {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(items) = value.pointer("/message/content").and_then(Value::as_array) else {
            continue;
        };
        for item in items {
            match str_field(item, "type") {
                Some("tool_use") => {
                    let id = str_field(item, "id");
                    if id.is_some_and(|id| !seen.insert(id.to_string())) {
                        continue;
                    }
                    let Some(call) = open_call(item, &mut searches) else {
                        continue;
                    };
                    if let Some(id) = id {
                        pending.insert(id.to_string(), call);
                    }
                }
                Some("tool_result") => {
                    let Some(call) = str_field(item, "tool_use_id").and_then(|id| pending.remove(id)) else {
                        continue;
                    };
                    let result = result_json(item);
                    match call {
                        Pending::Search(i) => searches[i].ranked = result.as_ref().and_then(ranked_paths),
                        Pending::Read { path, after } => {
                            if read_succeeded(item, result.as_ref()) {
                                for i in after {
                                    searches[i].reads.insert(path.clone());
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    searches
}

fn str_field<'a>(item: &'a Value, key: &str) -> Option<&'a str> {
    item.get(key).and_then(Value::as_str)
}

/// The search or read a `tool_use` item opens; a search is also pushed to
/// `searches`. `None` for any other tool, and for a blank query or path.
fn open_call(item: &Value, searches: &mut Vec<SearchCall>) -> Option<Pending> {
    let input = |key: &str| {
        item.pointer(&format!("/input/{key}"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    let name = str_field(item, "name")?;
    if is_tool(name, SEARCH_TOOL) {
        searches.push(SearchCall {
            query: input("query")?,
            ranked: None,
            reads: BTreeSet::new(),
        });
        return Some(Pending::Search(searches.len() - 1));
    }
    if !is_tool(name, READ_TOOL) {
        return None;
    }
    let path = input("path")?;
    let after = searches
        .iter()
        .enumerate()
        .filter(|(_, s)| s.ranked.as_ref().is_some_and(|r| r.contains(&path)))
        .map(|(i, _)| i)
        .collect();
    Some(Pending::Read { path, after })
}

/// `name` is `tool`, bare or behind an `mcp__<server>__` prefix.
fn is_tool(name: &str, tool: &str) -> bool {
    name == tool || name.strip_suffix(tool).is_some_and(|prefix| prefix.ends_with("__"))
}

/// The JSON a `tool_result` item carries, as a string or as text blocks.
/// `None` when it is not JSON: an error message, or the notice that replaces
/// an oversized result.
fn result_json(item: &Value) -> Option<Value> {
    match item.get("content")? {
        Value::String(text) => serde_json::from_str(text).ok(),
        Value::Array(blocks) => {
            let text: String = blocks.iter().filter_map(|b| str_field(b, "text")).collect();
            serde_json::from_str(&text).ok()
        }
        _ => None,
    }
}

/// The paths of a `knowledge_search` result, in rank order. `None` when it is
/// not that shape, so an unknown shape never reads as zero hits.
fn ranked_paths(result: &Value) -> Option<Vec<String>> {
    result
        .get("results")?
        .as_array()?
        .iter()
        .map(|hit| str_field(hit, "path").map(str::to_string))
        .collect()
}

/// A `note_read` opened its note: no tool error and no `found: false`. An
/// oversized result is not JSON, but the note was read.
fn read_succeeded(item: &Value, result: Option<&Value>) -> bool {
    let errored = item.get("is_error").and_then(Value::as_bool) == Some(true);
    let not_found = result.and_then(|r| r.get("found")).and_then(Value::as_bool) == Some(false);
    !errored && !not_found
}

/// The dedup key of a query: lowercased, whitespace collapsed.
pub fn dedup_key(query: &str) -> String {
    query.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// One distinct query with the labels of all its calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MinedQuery {
    /// The first-seen spelling.
    pub query: String,
    /// Paths read after a call of this query returned them.
    pub reads: BTreeSet<String>,
    /// Every call returned zero results. A call whose result is not in the
    /// transcript is unknown, so it makes this false.
    pub zero_hit: bool,
}

/// What one mining pass found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mined {
    /// Distinct queries, first-seen order.
    pub queries: Vec<MinedQuery>,
    pub sessions_total: usize,
    pub sessions_personal: usize,
    pub sessions_work: usize,
    /// Missing or unknown scope: dropped.
    pub sessions_unknown_scope: usize,
    /// Personal sessions whose live and staged transcripts are both gone.
    pub sessions_without_transcript: usize,
    /// `knowledge_search` calls read from personal sessions, before dedup.
    pub calls: usize,
    /// Calls among `calls` whose ranked paths the transcript does not show.
    pub calls_without_results: usize,
}

impl Mined {
    /// Distinct (query, read path) pairs.
    pub fn read_after_pairs(&self) -> usize {
        self.queries.iter().map(|q| q.reads.len()).sum()
    }

    pub fn zero_hit_queries(&self) -> usize {
        self.queries.iter().filter(|q| q.zero_hit).count()
    }
}

/// Mine `envelope`: drop every session that is not `personal` before opening
/// anything, then collect the `knowledge_search` calls of the rest and
/// merge the calls of each distinct query.
/// A transcript that exists but cannot be read is an error.
pub fn mine(envelope: &ExportEnvelope) -> Result<Mined> {
    tracing::debug!(sessions = envelope.sessions.len(), "mine");
    let mut mined = Mined {
        sessions_total: envelope.sessions.len(),
        ..Mined::default()
    };
    let mut index: HashMap<String, usize> = HashMap::new();
    for session in &envelope.sessions {
        match session.scope_verdict() {
            ScopeVerdict::Personal => mined.sessions_personal += 1,
            ScopeVerdict::Work => {
                mined.sessions_work += 1;
                continue;
            }
            ScopeVerdict::Unknown => {
                tracing::debug!(session = %session.session_id, scope = ?session.scope, "dropping: unknown scope");
                mined.sessions_unknown_scope += 1;
                continue;
            }
        }
        let files = session.transcript_files()?;
        if files.is_empty() {
            mined.sessions_without_transcript += 1;
            continue;
        }
        for file in files {
            let bytes = std::fs::read(&file).with_context(|| format!("reading transcript {}", file.display()))?;
            for call in searches_in_transcript(&String::from_utf8_lossy(&bytes)) {
                mined.calls += 1;
                mined.calls_without_results += usize::from(call.ranked.is_none());
                let zero_hit = call.ranked.is_some_and(|r| r.is_empty());
                match index.entry(dedup_key(&call.query)) {
                    Entry::Occupied(slot) => {
                        let merged = &mut mined.queries[*slot.get()];
                        merged.reads.extend(call.reads);
                        merged.zero_hit &= zero_hit;
                    }
                    Entry::Vacant(slot) => {
                        slot.insert(mined.queries.len());
                        mined.queries.push(MinedQuery {
                            query: call.query,
                            reads: call.reads,
                            zero_hit,
                        });
                    }
                }
            }
        }
    }
    tracing::debug!(
        queries = mined.queries.len(),
        calls = mined.calls,
        calls_without_results = mined.calls_without_results,
        read_after_pairs = mined.read_after_pairs(),
        zero_hit = mined.zero_hit_queries(),
        "mine done"
    );
    Ok(mined)
}

/// One query in the written set (the `queries.yml` shape `Queries::load` reads).
#[derive(Debug, Serialize)]
#[serde(rename_all = "kebab-case")]
struct QueryEntry<'a> {
    id: String,
    query: &'a str,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    reads: &'a BTreeSet<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    zero_hit: bool,
}

#[derive(Debug, Serialize)]
struct QuerySet<'a> {
    queries: Vec<QueryEntry<'a>>,
}

/// The query set as `queries.yml` YAML. Ids are `mined-<hash of the dedup
/// key>`, so the same query keeps its id (and its cached judgments) across runs.
/// The labels are not part of the id, and an absent label is not written.
pub fn render_yaml(mined: &Mined) -> Result<String> {
    let set = QuerySet {
        queries: mined
            .queries
            .iter()
            .map(|q| QueryEntry {
                id: format!("{MINED_ID_PREFIX}{}", stable_hash(&dedup_key(&q.query))),
                query: &q.query,
                reads: &q.reads,
                zero_hit: q.zero_hit,
            })
            .collect(),
    };
    let body = serde_yaml::to_string(&set).context("serializing mined queries")?;
    Ok(format!(
        "# Mined by `sb oracle eval --mine-queries` from {} personal-scope sessions \
         ({} knowledge_search calls, {} distinct).\n{body}",
        mined.sessions_personal,
        mined.calls,
        mined.queries.len()
    ))
}

/// Run `clyde session export --include-archived` (archived sessions can still
/// have a staged transcript) and parse its envelope. A non-zero exit or an
/// unparseable envelope is an error carrying clyde's stderr.
pub fn export_from_clyde(binary: &str) -> Result<ExportEnvelope> {
    tracing::debug!(binary, "export_from_clyde");
    let output = Command::new(binary)
        .args(["session", "export", "--include-archived"])
        .output()
        .with_context(|| format!("running `{binary} session export` (is clyde installed?)"))?;
    if !output.status.success() {
        bail!(
            "`{binary} session export` exited {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    serde_json::from_slice(&output.stdout).with_context(|| format!("parsing `{binary} session export` output"))
}

/// Mine through clyde and write the query set to `out`. An empty result is an
/// error: an eval over zero queries measures nothing.
pub fn mine_to_file(clyde: &str, out: &Path) -> Result<Mined> {
    let envelope = export_from_clyde(clyde)?;
    let mined = mine(&envelope)?;
    if mined.queries.is_empty() {
        bail!(
            "no knowledge_search queries found in {} personal-scope sessions (of {})",
            mined.sessions_personal,
            mined.sessions_total
        );
    }
    let yaml = render_yaml(&mined)?;
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    std::fs::write(out, yaml).with_context(|| format!("writing mined queries to {}", out.display()))?;
    Ok(mined)
}

#[cfg(test)]
mod tests;
