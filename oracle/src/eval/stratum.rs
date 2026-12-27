//! Per-type views of an eval run (design:
//! `docs/plan/2026-12-27-oracle-measured-experiments.md`, Per-type split).
//!
//! A stratum row is the ordinary statistic over the queries tagged
//! `stratum-<type>`. Membership is the frozen tag, never what a target
//! retrieved, so no arm can change it. A gain share splits a target's nDCG by
//! the type of the note that earned it. Both are added beside the existing
//! rows and never alter them.

use std::collections::BTreeMap;

use crate::eval::metrics::{self, Judgments, TypeShares};
use crate::eval::paired::{self, PairedRow, PairedScore, Split, Verdict};
use crate::eval::report::ModeReport;

/// Prefix of the query tag that puts a query in a stratum.
pub const STRATUM_TAG_PREFIX: &str = "stratum-";
/// Fewest paired queries a stratum row needs for a verdict (pre-registered).
pub const STRATUM_MIN_N: usize = 30;
/// Gain-share bucket of a pooled path that is no longer in the index.
pub const NOT_IN_INDEX: &str = "not-in-index";
/// Gain-share bucket of an indexed note with an empty `type`.
pub const UNTYPED: &str = "untyped";

/// One target's mean gain share per note type, single-arm.
#[derive(Debug, Clone, PartialEq)]
pub struct ModeShares {
    pub mode: String,
    pub shares: TypeShares,
}

/// The single-arm metrics over one stratum's queries.
#[derive(Debug, Clone)]
pub struct StratumModes {
    pub stratum: String,
    /// Queries carrying the tag, scored or not.
    pub queries: usize,
    pub modes: Vec<ModeReport>,
}

/// One paired row over one stratum's queries.
#[derive(Debug, Clone, PartialEq)]
pub struct StratumRow {
    pub stratum: String,
    pub row: PairedRow,
}

/// One target's mean gain share per note type on each arm, for one split.
#[derive(Debug, Clone, PartialEq)]
pub struct PairedShares {
    pub target: String,
    pub split: Split,
    pub shares_a: TypeShares,
    pub shares_b: TypeShares,
}

/// [`paired::summarize`] over one stratum's scores, then the stratum floor:
/// under [`STRATUM_MIN_N`] paired queries the verdict is `insufficient`,
/// whatever the CI says.
pub fn summarize(
    stratum: &str,
    target: &str,
    split: Split,
    scores: &[PairedScore],
    latency_a: Vec<f64>,
    latency_b: Vec<f64>,
    budget_ms: Option<u64>,
) -> StratumRow {
    let mut row = paired::summarize(target, split, scores, latency_a, latency_b, budget_ms);
    if row.n < STRATUM_MIN_N {
        row.verdict = Verdict::Insufficient;
    }
    StratumRow {
        stratum: stratum.to_string(),
        row,
    }
}

/// Each arm's gain shares against the paired pool [`paired::paired_ndcg`]
/// scores on, so each arm's shares sum to that arm's nDCG. `None` when the
/// pool holds no relevant note.
pub fn paired_shares<'a>(
    list_a: &[String],
    list_b: &[String],
    judgments: &Judgments,
    k: usize,
    bucket: impl Fn(&str) -> &'a str,
) -> Option<(TypeShares, TypeShares)> {
    let pooled = paired::paired_pool(list_a, list_b, judgments, k);
    let shares_a = metrics::gain_shares(list_a, &pooled, k, &bucket)?;
    let shares_b = metrics::gain_shares(list_b, &pooled, k, &bucket)?;
    Some((shares_a, shares_b))
}

/// A gain-share table: one column per type any row holds, plus the `all`
/// column (the row's nDCG). `lead` heads the already-padded label column.
pub(crate) fn render_shares(lead: &str, rows: &[(String, &TypeShares)]) -> String {
    let widths: BTreeMap<&str, usize> = rows
        .iter()
        .flat_map(|(_, shares)| shares.keys())
        .map(|ty| (ty.as_str(), ty.len().max(6)))
        .collect();
    let mut o = format!("{lead} {:>6}", "all");
    for (ty, w) in &widths {
        o.push_str(&format!("  {ty:>w$}"));
    }
    o.push('\n');
    for (label, shares) in rows {
        o.push_str(&format!("{label} {:>6.4}", shares.values().sum::<f64>()));
        for (ty, w) in &widths {
            match shares.get(*ty) {
                Some(share) => o.push_str(&format!("  {share:>w$.4}")),
                None => o.push_str(&format!("  {:>w$}", "-")),
            }
        }
        o.push('\n');
    }
    o
}

#[cfg(test)]
mod tests;
