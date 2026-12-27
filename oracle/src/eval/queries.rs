//! The eval query set (`config/eval/queries.yml`) and its loader.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::str::FromStr;

use eyre::{Context, Result, bail};
use serde::Deserialize;
use vault::schema::NoteType;

use super::stratum::STRATUM_TAG_PREFIX;

/// The full query set loaded from `queries.yml`.
#[derive(Debug, Clone, Deserialize)]
pub struct Queries {
    pub queries: Vec<EvalQuery>,
}

/// One evaluation query. `calibration` is non-empty only on the handful of
/// queries used to validate the LLM judge against hand labels.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct EvalQuery {
    /// Stable identifier; also part of the judgment cache key. Never reuse an id
    /// for a different query (it would alias cached judgments).
    pub id: String,
    /// The search string.
    pub query: String,
    /// Optional tags filter passed to search (OR across the list). In the file
    /// this key also carries `stratum-<type>` tags; [`Queries::load`] moves
    /// those to `strata`, so they never reach the search filter.
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    /// Note types whose stratum this query belongs to, from its
    /// `stratum-<type>` tags.
    #[serde(skip)]
    pub strata: BTreeSet<String>,
    /// Calibration marker. `None` = not a calibration query. `Some(map)` = a
    /// calibration query; the map is note-path -> graded human label (0..3) and
    /// may be empty while awaiting labels (filled via `--emit-calibration`).
    #[serde(default)]
    pub calibration: Option<BTreeMap<String, u8>>,
    /// Paths a past session read after this query returned them, from
    /// `--mine-queries`. A usage signal for the read-after diagnostic; it
    /// scores nothing.
    #[serde(default)]
    pub reads: BTreeSet<String>,
    /// Every past call of this query returned nothing, from `--mine-queries`.
    #[serde(default)]
    pub zero_hit: bool,
}

impl EvalQuery {
    /// Move the `stratum-<type>` tags from `tags` to `strata`. A type that is
    /// not a [`NoteType`] is an error, else a typo would shrink a stratum. A
    /// filter left empty becomes `None`.
    fn split_strata(&mut self) -> Result<()> {
        let Some(tags) = self.tags.take() else {
            return Ok(());
        };
        let (strata, filter): (Vec<String>, Vec<String>) =
            tags.into_iter().partition(|t| t.starts_with(STRATUM_TAG_PREFIX));
        for tag in &strata {
            let name = &tag[STRATUM_TAG_PREFIX.len()..];
            match NoteType::from_str(name) {
                Ok(ty) if ty.as_str() == name => self.strata.insert(name.to_string()),
                _ => bail!("query {}: tag {tag} names no note type", self.id),
            };
        }
        self.tags = (!filter.is_empty()).then_some(filter);
        Ok(())
    }
}

impl Queries {
    /// Load and validate the query set: parse YAML, reject duplicate ids,
    /// out-of-range calibration scores and unknown strata.
    pub fn load(path: &Path) -> Result<Self> {
        tracing::debug!(path = %path.display(), "Queries::load");
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading eval query set {}", path.display()))?;
        let mut parsed: Queries =
            serde_yaml::from_str(&text).with_context(|| format!("parsing eval query set {}", path.display()))?;

        if parsed.queries.is_empty() {
            bail!("eval query set {} contains no queries", path.display());
        }
        let mut seen = HashSet::new();
        for q in &parsed.queries {
            if !seen.insert(q.id.as_str()) {
                bail!("duplicate query id in {}: {}", path.display(), q.id);
            }
            for (note, score) in q.calibration.iter().flatten() {
                if *score > super::judge::MAX_SCORE {
                    bail!(
                        "calibration score for {note} in query {} is {score}; must be 0..{}",
                        q.id,
                        super::judge::MAX_SCORE
                    );
                }
            }
        }
        for q in &mut parsed.queries {
            q.split_strata()
                .with_context(|| format!("in eval query set {}", path.display()))?;
        }
        tracing::debug!(
            count = parsed.queries.len(),
            strata = ?parsed.strata(),
            "Queries::load parsed"
        );
        Ok(parsed)
    }

    /// Every stratum any query belongs to.
    pub fn strata(&self) -> BTreeSet<&str> {
        self.queries
            .iter()
            .flat_map(|q| q.strata.iter().map(String::as_str))
            .collect()
    }

    /// Calibration queries (marked with a `calibration:` key, labeled or not).
    pub fn calibration(&self) -> impl Iterator<Item = &EvalQuery> {
        self.queries.iter().filter(|q| q.calibration.is_some())
    }

    /// Hand-labeled `(note_path, human_score)` pairs across all calibration
    /// queries (only the non-empty maps contribute).
    pub fn labeled(&self) -> impl Iterator<Item = (&str, &BTreeMap<String, u8>)> {
        self.queries.iter().filter_map(|q| match &q.calibration {
            Some(m) if !m.is_empty() => Some((q.id.as_str(), m)),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests;
