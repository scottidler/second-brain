//! The relevance judge: grades how well a note answers a query.
//!
//! Injected via the [`RelevanceJudge`] trait so the eval pipeline runs against a
//! deterministic [`MockJudge`] in tests and the LLM-backed `FabricJudge` in
//! production. The contract is strict for anti-circularity: a
//! judge receives ONLY the query plus the note's title and text — never the
//! search mode, score, tags, embeddings, or graph edges.

#[cfg(test)]
use std::collections::HashMap;

use std::process::Command;

use eyre::{Result, bail};
use vault::fabric::ApiKeys;

/// Maximum graded relevance score. `0` = irrelevant, `MAX_SCORE` = perfect.
pub const MAX_SCORE: u8 = 3;
/// Score threshold at/above which a note counts as a relevant "hit" for
/// Recall and MRR (`2` = "good", `3` = "perfect"; `1` = marginal is not a hit).
pub const HIT_THRESHOLD: u8 = 2;

/// Grades the relevance of a note to a query on a `0..=MAX_SCORE` scale.
/// `Sync`, because [`super::chunk`] judges from several threads.
pub trait RelevanceJudge: Sync {
    /// Returns the graded relevance of `note_text` (a note titled `note_title`)
    /// to `query`. Implementations must clamp to `0..=MAX_SCORE`.
    fn judge(&self, query: &str, note_title: &str, note_text: &str) -> Result<u8>;
}

#[cfg(test)]
/// Deterministic, fixture-driven judge for tests (and dry runs). Looks up a
/// score by `(query, note_title)`; unknown pairs return `default`.
#[derive(Debug, Clone, Default)]
pub struct MockJudge {
    scores: HashMap<(String, String), u8>,
    failing: std::collections::HashSet<(String, String)>,
    default: u8,
}

#[cfg(test)]
impl MockJudge {
    /// A judge that returns `default` for every pair unless overridden.
    pub fn new(default: u8) -> Self {
        Self {
            scores: HashMap::new(),
            failing: std::collections::HashSet::new(),
            default: default.min(MAX_SCORE),
        }
    }

    /// Make the `(query, title)` pair's judge call fail (builder style), the
    /// way a fabric error or an unparseable reply does.
    pub fn failing(mut self, query: &str, title: &str) -> Self {
        self.failing.insert((query.to_string(), title.to_string()));
        self
    }

    /// Override the score for a specific `(query, title)` pair (builder style).
    pub fn with(mut self, query: &str, title: &str, score: u8) -> Self {
        self.scores
            .insert((query.to_string(), title.to_string()), score.min(MAX_SCORE));
        self
    }
}

#[cfg(test)]
impl RelevanceJudge for MockJudge {
    fn judge(&self, query: &str, note_title: &str, _note_text: &str) -> Result<u8> {
        if self.failing.contains(&(query.to_string(), note_title.to_string())) {
            bail!("mock judge dropped ({query:?}, {note_title:?})");
        }
        let score = self
            .scores
            .get(&(query.to_string(), note_title.to_string()))
            .copied()
            .unwrap_or(self.default);
        Ok(score.min(MAX_SCORE))
    }
}

/// Production judge: runs the `judge-relevance` Fabric pattern over the
/// `(query, note)` text and parses a single integer score. The pattern is blind
/// by construction — it only ever sees the strings passed to [`judge`].
#[derive(Debug, Clone)]
pub struct FabricJudge {
    /// Fabric binary name (resolved on `PATH`).
    pub binary: String,
    /// Model name; empty = fabric's default model.
    pub model: String,
    /// Per-vendor credential vars (`oracle.yml` `llm.api-keys`), exported
    /// under fabric's names on the child; empty leaves fabric on its own `.env`.
    pub api_keys: ApiKeys,
    /// Fabric pattern name (resolved under `~/.config/sb/patterns/`).
    pub pattern: String,
    /// Truncation budget (chars) for the note text sent to the judge. The
    /// query/title framing rides on top of it ([`judge_input_budget`]).
    pub max_chars: usize,
    /// Per-call fabric timeout.
    pub timeout_secs: u64,
}

/// Default char budget for the judged note text.
const DEFAULT_JUDGE_MAX_CHARS: usize = 8_000;
/// Default per-call fabric timeout for the judge.
const DEFAULT_JUDGE_TIMEOUT_SECS: u64 = 60;

impl FabricJudge {
    /// A judge using the `judge-relevance` pattern, the given model (empty
    /// string = fabric's default model) and per-vendor credential vars.
    pub fn new(model: impl Into<String>, api_keys: ApiKeys) -> Self {
        Self {
            binary: "fabric".to_string(),
            model: model.into(),
            api_keys,
            pattern: "judge-relevance".to_string(),
            max_chars: DEFAULT_JUDGE_MAX_CHARS,
            timeout_secs: DEFAULT_JUDGE_TIMEOUT_SECS,
        }
    }

    /// The exact fabric child this judge runs.
    pub fn command(&self) -> Command {
        vault::fabric::command(&self.binary, &self.pattern, &self.model, &self.api_keys, 0)
    }
}

impl RelevanceJudge for FabricJudge {
    fn judge(&self, query: &str, note_title: &str, note_text: &str) -> Result<u8> {
        let input = format!("# QUERY\n{query}\n\n# NOTE TITLE\n{note_title}\n\n# NOTE\n{note_text}\n");
        let budget = judge_input_budget(&input, note_text, self.max_chars);
        let reply = vault::fabric::run_command(self.command(), &self.pattern, &input, budget, self.timeout_secs)?;
        parse_score(&reply)
    }
}

/// The fabric input budget for one judge call: `max_chars` of note text plus
/// the query/title framing around it. Capping the whole input at `max_chars`
/// instead cut the tail of every note text near the cap, which splits the last
/// claim that `calc::prepare_note_text` had kept whole.
pub fn judge_input_budget(input: &str, note_text: &str, max_chars: usize) -> usize {
    let framing = input.chars().count().saturating_sub(note_text.chars().count());
    max_chars + framing
}

/// Parse a judge reply: a line that is one integer `0..=MAX_SCORE` and nothing
/// else. The pattern asks for that alone, so an integer inside prose ("a 2024
/// paper") is an error, never a grade. Two lines that disagree are one too.
pub fn parse_score(reply: &str) -> Result<u8> {
    let mut grades: Vec<u8> = reply
        .lines()
        .filter_map(|line| line.trim().parse().ok())
        .filter(|grade| *grade <= MAX_SCORE)
        .collect();
    grades.dedup();
    if let [grade] = grades[..] {
        return Ok(grade);
    }
    bail!(
        "judge reply is not one grade: {:?}",
        reply.chars().take(80).collect::<String>()
    )
}

#[cfg(test)]
mod tests;
