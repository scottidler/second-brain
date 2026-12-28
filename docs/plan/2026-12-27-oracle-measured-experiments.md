# Planning Doc: Seven measured oracle experiments

**Author:** Scott Idler (via agent)
**Date:** 2026-12-27
**Status:** Implemented
**Review Passes Completed:** 5/5 (draft; correctness: two acceptance commands replaced after running them, the session claim verdict moved to the grown set, arm composition stated; clarity: operator steps named, serve-log columns defined; edge cases: equal and empty dates, outdated chains, tombstones on every retrieval path; excellence: voice and cross-doc consistency) + panel round 1 folded in (7 must-fix, 9 cheap-win, 3 defer; 0 open, 0 disputed). Round 1 was a single-reviewer round: the Architect seat answered, the Staff Engineer seat hit its 10-minute clock and returned no review. Synthesis: `~/.cache/review-panel/runs/ef235e59/synthesis.md`.

## Summary

Seven changes to how oracle retrieves and how harvested knowledge is served: a serve log, a per-type eval split, a session-note lane, graph neighbors in the rerank pool, rerank on the matched chunk, staleness for session notes, and a first slice of the second harvest pathway. Measurement lands first and is released first. Each tuning change then runs as a paired arm and its default flips only on a `ship` verdict. Scott, 2026-12-27: "all 7. we keep what works".

## Problem Statement

### Background

- Source: the 2026-12-27 scour (19 sources ingested, 0 failed) plus a read of this repo's retrieval history. Scott asked for what is new beyond both.
- Retrieval today (ripr, sb v0.22.14, `53de4f3`): vector-first, `bge-small-en-v1.5`, cross-encoder rerank on by default over a 50-candidate head. bm25, graph and query-transform are built and off.
- The ship rule is the one Scott approved in `docs/design/2026-10-29-retrieval-quality-from-rag-scour.md`: paired arms, tune and confirm splits, `ship` iff the confirm CI lower bound is above 0 and p95 is within budget. This doc keeps it and only tightens it.
- Knowledge enters two ways: ingests Scott triggers, and the nightly harvest of Claude Code sessions (`sb-harvest.timer`).
- Live index, ripr, 2026-12-27: 5,415 notes, 31,363 transcript-chunk rows over 2,298 notes, 0 claim rows, 736 session notes.

### Problem

1. **Oracle records almost nothing about what it serves.**
   - `knowledge_search` (`oracle/src/server.rs`) writes nothing. Only `note_read` bumps `notes.search_hit_count`.
   - Live: 168 reads ever across 5,415 notes. 11 of 736 session notes were ever read.
   - Rerank scores, latency and zero-hit queries are lost. `rerank_paths` (`vault/src/search/rerank.rs`) drops the scores.
2. **The eval cannot see session notes.**
   - The operator set (247 queries) was frozen 2026-10-29. 707 of 736 session notes were ingested in December.
   - In the live judgment cache, session notes are 71 judged pairs over 16 queries.
   - `sb oracle eval` has no per-type row: `note_type` appears in 0 files under `oracle/src/eval.rs` and `oracle/src/eval/`.
   - Confirm-split MDD is 0.09 nDCG. A re-mine today yields 471 distinct queries against 331 on 2026-10-29, so 140 uncurated queries already exist.
3. **Session notes are the weakest-indexed type.**
   - 736 notes, 0 transcript-chunk rows (`NoteType::transcript_eligible` excludes Session), 0 claim rows. One summary vector each.
   - YouTube and article notes carry about 15 and 10 vectors each.
   - 732 session notes carry claims that are never embedded.
4. **Nothing outside the vector hits can reach the reranker.**
   - `reciprocal_rank_fusion_weighted` scores the weakest of 50 vector hits at `1/(60+50) = 0.0091`. A second list at weight 0.3 tops out at `0.3/61 = 0.0049`.
   - So when vector returns a full 50 hits, the limit is 50 or less and rerank runs, an extra fused list below weight `61/110 = 0.5545` changes nothing. The 2026-10-29 Phase 8 measured exactly that for graph.
   - Above that weight a list does enter the head, but how many slots it takes varies per query with the rank interleave.
5. **Rerank scores summary text even when a transcript chunk won the slot.**
   - `rerank_within_budget` (`oracle/src/server/pipeline.rs`) reads `note.summary`, else `note.body`.
   - `search_vector` discards which row won. `VectorHit` is `{note_path, distance}`.
   - The chunk text is already stored: `note_embeddings.text`, 31,363 rows, 0 empty.
6. **Stale knowledge ranks equal to current knowledge.**
   - A later session often reverses an earlier decision. No currency signal exists in the pipeline.
   - Separate defect: merge tombstones (`superseded-by`) must "never surface in retrieval" per `2026-07-24-cortex-association-sweep.md`. Oracle never reads the column. Every arm of `stale_embedding_targets` skips tombstones, so the one live tombstone keeps its old embedding row and is servable.
7. **The second harvest pathway has no design.**
   - `2026-07-18-harvest-knowledge-goals.md` names mining how Scott works into candidate rule edits as the paramount goal.
   - It was parked in `2026-07-20-harvest-completion.md` pending a one-week soak of the first pathway.

### Goals

- Every search is recorded locally, with ranks, rerank top score and latency. (Scott, item 1)
- The eval reports by note type, and the operator set grows from mined traffic. (Scott, item 2)
- Items 3 to 6 each get a verdict under the pre-registered rule. A default flips only on `ship`. (Scott: "we keep what works")
- Tombstones never appear in a search result. (existing requirement, association-sweep doc)
- The second pathway has a measured baseline that its own planning doc starts from. (Scott, item 7)

### Non-Goals

- **Loosening the ship rule.** Excluded. An undetectable change reads `hold`. Deciding any arm on tune plus confirm together is a loosening and is excluded with it.
- **A judge-robust rule** (median of three judges). Parked. This doc keeps the incumbent-only rule Scott approved. Revisit if two arms here flip under a second judge.
- **Changing the mining scope gate.** Excluded. `--mine-queries` stays fail closed on clyde `scope: personal`.
- **Feeding the serve log into ranking.** Excluded. `2026-05-18-decay-signals-cold-note-review.md` defers signal-aware reranking to its own doc.
- **A chunk lane for session notes** (making Session transcript-eligible). Parked. Revisit if the session claim arm ships and the session stratum still trails.
- **Fused-list graph or bm25 weight sweeps.** Excluded. The extra-candidates seam gives exact control of slot count; a fused weight does not.
- **LLM-synthesized eval queries, human calibration labels, judge sees the matched chunk.** Already rejected in the 2026-10-29 doc.
- **Reusing `superseded-by` for semantic staleness.** Excluded. It is the merge tombstone: harvest identity follows it, embed skips it, `dedupe --purge` archives it.
- **Writing to `~/repos/scottidler/claude`.** Excluded from every phase here. The second pathway's sink is an operator step in its own doc.
- **talos.** Out of scope. Arms and re-embeds run on ripr only.

## Proposed Solution

### Overview

```
spike -> per-type eval -> miner labels -> tombstones + serve log -> release 1
      -> grow set, freeze strata -> rerank extra candidates (graph) -> session lane
      -> matched-chunk rerank -> staleness -> second-pathway baseline -> release 2
```

- Measurement and the tombstone fix (Phases 0 to 4) ship unconditionally and are released before any arm runs. The serve log then collects live traffic through every experiment, and every arm runs on tombstone-free retrieval.
- Tuning (Phases 6 to 9) ships code with defaults off. Each default flips only on `ship`.
- Arms follow the 2026-10-29 procedure: a `sqlite3 .backup` copy of `oracle.db` under an absolute `XDG_DATA_HOME`, the live data dir bound read-only with `/usr/bin/bwrap`, numbers pasted into the implementation notes.
- Both arms pin `retrieval.rerank.latency-budget-ms: 60000`, as the 2026-10-29 Phase 8 did. The fail-open probe latches rerank off for the whole process, which would silently turn an arm into rerank-off. `--latency-budget-ms 1500` gates p95.

### Decision rule (pre-registered)

- The 2026-10-29 rule stands: nDCG@10 on the confirm split, 95% bootstrap CI (10,000 resamples, fixed seed) lower bound above 0, p95 within the phase's budget. Settings are picked on tune and decided on confirm.
- **Strata are frozen before any arm runs.** A query is in the session stratum when the Phase 5 baseline, pooled over the legacy targets, holds a session note graded 2 or higher for it. Phase 5 writes the tag `stratum-session` on those queries in the vault set. No arm can change membership.
- **Minimum stratum n.** A stratum row with fewer than 30 paired queries on the confirm split prints `insufficient`. `insufficient` blocks shipping. Today's code returns `insufficient` only at n of 1 or less, so two positive queries could ship; Phase 1 adds the floor.
- Phases 7 and 9 decide on the session-stratum confirm row. Every other phase decides on the all-query confirm row.
- **Non-inferiority guard.** For a stratum-decided phase, the all-query confirm CI lower bound must be above -0.02.
- **Phase 8 primary metric** is chunk-aware nDCG@10 (below). Summary-and-claims nDCG is its non-inferiority guard at the same -0.02 margin.
- **Phase 9 gate** is flag correctness, not nDCG (below). Relevance grades cannot reward removing a relevant but outdated note.
- **Composition.** Arm A of each phase is the state with every earlier `ship` applied, so what is measured is what would be live.
- **Multiplicity.** The confirm split decides five verdicts here. The chance of one false `ship` is higher than for one test. The notes say so beside the verdict table.
- **Judge pin.** The judgment cache stores `""` for fabric's default model, which resolved to `claude-sonnet-5` on 2026-10-30. Phase 0 checks it still does. If the default moved, the run stops: old and new grades must never mix.

### Architecture

**Tombstones out of retrieval (defect).**
- Every retrieval primitive (`SearchIndex::search`, `search_vector`, graph expansion, `find_similar`) skips notes with a non-empty `superseded_by`.
- `SearchIndex::remove_out_of_scope_embeddings` deletes embedding rows of tombstoned notes. It is an explicit delete with no sentinel, modelled on `remove_out_of_scope_topics`. The embed tick calls it. The stale-target path cannot do this job: it never returns a tombstone.

**Serve log (item 1).** A separate SQLite file beside the index, WAL mode, created mode 0600.
- Path: `vault::paths::oracle_serve_log_path()` -> `~/.local/share/sb/oracle/serve-log.db`. It follows `XDG_DATA_HOME`, so an arm never writes the live log, and an arm copy of `oracle.db` never carries private queries.
- Writers: `knowledge_search` and `note_read` append after the index mutex is released. A failed append logs at WARN and never fails the tool call.
- Several `sb oracle serve` processes run at once (the logger already writes one file per pid). WAL plus a busy timeout covers that.
- Each row carries `client` (the MCP client name from `peer_info()`, or `cli` for `sb oracle call`) and `meta` (the request `_meta` as JSON, nullable). Phase 0 records what `_meta` holds.
- The pipeline never reads the log. `sb oracle eval` calls the pipeline directly, so eval runs add no rows.
- Reader: `sb oracle log [--since <dur>] [--gaps]`.
- `--gaps` lists searches from MCP clients (never `cli`, which cannot issue a follow-up read) that returned zero results, or whose rerank top score is in the lowest decile of the window and that have no later `reads` row from the same pid for a returned path. The decile is relative, so there is no score threshold to tune.
- This does not conflict with the 2026-06-06 non-goal "no new persistent store": that covers rerank and query-transform stages and a second embeddings writer. The log is write-behind telemetry.

**Miner labels (item 1).** `--mine-queries` already reads each transcript's `knowledge_search` calls. The tool results in the same transcripts carry ranked paths, and later `note_read` calls give read-after pairs (153 of 187 reads follow a search that returned that path).
- The miner adds, per query: `reads:` (paths read after that search) and `zero-hit: true` where every call returned nothing.
- Ids stay `mined-<stable_hash(dedup_key)>`, so cached judgments carry over.
- `sb oracle eval` prints one diagnostic line: read-after pairs, and the share the judge grades 2 or higher. No human labels.

**Per-type split (item 2).** Two additions to both reports.
- Stratum rows: the ordinary paired delta, CI, n and MDD over the queries carrying a `stratum-<type>` tag. IDCG is untouched.
- Gain share: per query `DCG_T / IDCG_all` per type. The shares sum to nDCG.
- Pooled paths no longer in the index get their own bucket (967 pairs today). Never dropped.

**Rerank extra candidates (items 3b and 4).** One seam, two sources.
- After fusion and before rerank, each enabled source proposes up to `n` paths the head lacks. The caller's type, tag and status filters apply to them.
- `graph`: `ppr_graph_paths` seeded from the fused head. Seeds are already dropped from its output.
- `bm25`: `bm25_paths` restricted to `note-types`.
- Slot order when both are on: graph first, then bm25, duplicates dropped.
- `mode: substitute`: the extras replace the last fused ranks of the rerank input, so the pair count stays `input-k`. The displaced notes are appended after the reranked list in fused order, so nothing is lost from a deep result.
- `mode: additive`: rerank scores `input-k` plus the extras.
- When rerank fails open or is latched off, the result is the original fused order with no extras.
- An `additive` ship also needs one run at the live `latency-budget-ms` with rerank running on every query. 60 pairs at the 31 ms per pair the probe once measured projects 1,860 ms.
- The fused-list graph method is untouched and stays off.

**Session claim vectors (item 3a).** `embed.claim-types` narrows which note types get claim rows when `embed.kinds.claim` is true. Empty means every type.
- The claim arm of `stale_embedding_targets` gains the type predicate.
- Narrowing the list strands rows on now-ineligible notes, and the stale-target path no longer returns them. `remove_out_of_scope_embeddings` deletes them, with no sentinel, so widening the list later re-embeds those notes.
- No recipe bump: the recipe versions the embedded text, not which notes carry rows.

**Matched-chunk rerank (item 5).**
- `search_vector` returns the winning row's `kind` and `chunk_index` on `VectorHit`.
- `retrieval.rerank.text: summary | matched`. Under `matched`, a note won by a transcript chunk is scored on that row's `note_embeddings.text`. Every other note keeps today's text.
- **Chunk-aware grade**: `max(note-text grade, chunk grade)`. The chunk grade is the best `judge-relevance` grade over the note's stored chunk rows, judged in windows that fit the judge input cap. It is fixed per note, the same in both arms, and repeatable: the text is in the index snapshot and never expires.
- Staged sources are not used. They expire after `staging.retention-days`, are cut at 22,000 chars, and lose their cached grade once gone.

**Staleness (item 6).** Cortex writes, oracle reads. No note is edited.
- Candidates: `semantic` edges between two session notes with the same `repo` at weight `outdated.min-weight` or higher (238 edges at 0.85 today). The later `date` is the possible replacement.
- Two notes with the same `date`, or either with an empty `date`, are never a pair. Unparseable dates index as an empty string and would sort earliest.
- Judgment: fabric pattern `judge-outdated` over both notes' summary and claims, by each of `outdated.judge-models`. The pattern is registered in the pattern list the bootstrap test enforces.
- `outdated_judgments(pair_hash, judge_model, pattern_version, label, judged_at)` holds every label, flagged or not, keyed by the three leading columns. `pair_hash` covers both notes' content hashes and their order. No path column, so a rename costs nothing and an unchanged pair is never re-judged.
- `note_outdated(path, outdated_by)` is derived from it: a pair is flagged only when every judge model says the later note replaces the earlier. A note flagged by several later notes points at the latest. Chains are not collapsed.
- Oracle: when a flagged note and its replacement are both in the candidate head, the flagged note leaves the head. When the replacement is absent, the flagged note stays and its result carries `outdated-by: <path>`.
- **Flag correctness** (the Phase 9 gate), measured with no human labels:
  - Reversed-order controls: every candidate pair is also judged with the two notes swapped. A pair flagged in both orders is a judge error.
  - Unrelated controls: an equal number of same-repo session pairs with no semantic edge. Any flag there is a false flag.
  - Gate: reversed-order error rate and unrelated false-flag rate both at or below 5%, over at least 100 controls each.
  - Reported, not gated: Cohen's kappa and positive agreement between the judges, and the currency measure (share of queries whose top 10 holds a flagged note together with its replacement, arm A against arm B).

**Second pathway (item 7).** A read-only baseline, no rule mined.
- Over a fixed window of sessions, count operator correction events and classify each as covered by an existing rule or novel.
- The recurrence rate of already-ruled corrections scores the existing rules. It sidesteps the self-referential drift named in the goals doc, because nothing new is proposed.
- The design of mining and proposing rule edits goes in its own planning doc, as the goals doc requires.

### Data Model

`serve-log.db`:
- `searches(id, ts, pid, client, meta, query, mode, filters, k, result_count, rerank_ran, rerank_top_score, latency_ms)`
- `search_results(search_id, rank, path)`
- `reads(id, ts, pid, client, meta, path)`

`oracle.db` (cortex-written):
- `outdated_judgments(pair_hash, judge_model, pattern_version, label, judged_at)`, primary key on the first three.
- `note_outdated(path PRIMARY KEY, outdated_by)`, both foreign keys to `notes(path)` with `ON DELETE CASCADE`, like `note_topics`.

### API Design

- `sb oracle log [--since <dur>] [--gaps] [--format yaml|json]`
- `sb oracle eval`: per-type rows always printed; `--metric ndcg|chunk-aware` (default `ndcg`).
- `sb oracle eval --mine-queries <PATH>`: output gains `reads:` and `zero-hit:` per query.
- `sb cortex outdated [--clear]`: one scan, or drop every `note_outdated` row. Judgments are kept.
- `oracle.yml`:
  - `serve-log: {enabled: true, retention-days: 0}` (0 keeps every row)
  - `retrieval.rerank.text: summary`
  - `retrieval.rerank.extra.graph: {enabled: false, n: 10, mode: substitute, edge-kinds: [wikilink]}`
  - `retrieval.rerank.extra.bm25: {enabled: false, n: 10, mode: substitute, note-types: [session]}`
  - `retrieval.outdated.enabled: false`
- `cortex.yml`:
  - `embed.claim-types: []`
  - `outdated: {enabled: false, min-weight: 0.85, judge-models: [gemini-2.5-pro, claude-sonnet-5]}`

### Implementation Plan

#### Phase 0: Prove the arm environment and price the session claim arm, zero code
**Model:** opus
Approved by author: fabric judge calls (LLM spend) for this phase, and copying the October judgment cache into `~/.local/share/sb/oracle/` (2026-12-27)
- Bind proof with `/usr/bin/bwrap` by full path. `bwrap` on PATH is now a 2 KB script under `~/.bun/bin`.
- Judge pin: `fabric --dry-run` names `claude-sonnet-5` as the default model. If not, stop.
- Copy the 13,221-row judgment cache out of the old session scratchpad to `~/.local/share/sb/oracle/eval-cache-2026-10-30.db`. It is the only copy.
- Snapshot arm from today's index. Single-arm baseline on the 247 set. Judge calls go to an external LLM, on the author's yes.
- Probe what a Claude Code tool call carries in MCP `_meta` and client info, with a scratch stdio server. Never the live one.
- Session claim arm with no code: embed claims on an arm copy, delete non-session claim rows on that copy, paired eval. On the 247 set this run prices the arm (n and sd). The deciding run is Phase 7a, on the grown set.
- **Success criteria:**
  - `touch` under the bind prints `Read-only file system`.
  - The baseline run exits 0 with 0 pooled notes unjudged.
  - The notes record the `_meta` keys seen, and the session claim arm's delta, CI and paired n.

#### Phase 1: Per-type eval split and the stratum floor
**Model:** opus
- Carry `note_type` on `JudgeText`. Stratum rows (by query tag) and gain share in `EvalReport` and `PairedReport`.
- A stratum row under 30 paired queries reads `insufficient`.
- **Success criteria:**
  - Test: adding per-type rows leaves every existing paired row bit-identical.
  - Test: per-type gain shares sum to the all-type nDCG within 1e-9.
  - Test: a stratum of 29 queries with every delta positive reads `insufficient`, and 30 reads `ship`.

#### Phase 2: Miner labels
**Model:** opus
- `eval/mine.rs`: parse tool results for ranked paths, collect read-after pairs and zero-hit queries. Scope gate unchanged.
- **Success criteria:**
  - Test: a fixture transcript yields the search's ranked paths and its follow-up read.
  - Test: a work-scope session contributes zero rows. It fails when the scope check is removed.
  - Test: ids equal `render_yaml`'s for the same query text.

#### Phase 3: Tombstones out of retrieval, and the serve log
**Model:** opus
- The tombstone filter on every retrieval primitive, and `remove_out_of_scope_embeddings` in the embed tick.
- `vault::paths::oracle_serve_log_path`, the store, the two append sites, `sb oracle log`.
- `rerank_paths` returns scores with paths. `PipelineRun` carries the top score and latency.
- **Success criteria:**
  - Test: a tombstoned note never appears in a `knowledge_search` result, in any mode.
  - `knowledge_search_does_not_bump_access` still passes, and a log open failure leaves `knowledge_search` returning its results.
  - Test: two concurrent writers lose no rows, and the file is created mode 0600.

#### Phase 4: Release 1
**Model:** sonnet
Approved by author: `bump release` and `otto deploy` on ripr (2026-12-27)
- Update `config/templates/oracle.yml.example`, `oracle/AGENTS.md`, `vault/src/search/AGENTS.md` and root `CLAUDE.md` for Phases 1 to 3.
- `bump release`, then `otto deploy` on ripr, on the author's yes.
- **Success criteria:**
  - `sb --version` on ripr prints the released version.
  - A live `knowledge_search` adds one row to `serve-log.db`.
  - The live count of embedding rows on tombstoned notes is 0.

#### Phase 5: Grow the operator set and freeze the strata
**Model:** sonnet
Approved by author: fabric judge calls (LLM spend) for this phase, and appending queries and stratum tags to the vault file `system/eval/oracle-queries.yml` (2026-12-27)
- Operator step, run by the main session, not a phase agent.
- Re-mine, curate with the 2026-10-29 rules (dedupe, drop one-word and session-specific), keep ids.
- Append to `~/repos/scottidler/obsidian/system/eval/oracle-queries.yml`, on the author's yes. The file is in the private vault, outside this repo.
- Baseline over the legacy targets on a fresh snapshot, on the author's yes (judge spend). From it, write `stratum-<type>` tags on the queries in the same file.
- **Success criteria:**
  - Every pre-existing id is unchanged: the id diff is additions only.
  - `sb oracle eval --queries <vault set>` exits 0 with 0 pooled notes unjudged.
  - The notes record the session-stratum n on tune and confirm, and whether confirm clears 30.

#### Phase 6: Rerank extra candidates, graph source
**Model:** opus
Approved by author: fabric judge calls (LLM spend) for this phase (2026-12-27)
- The seam in `rerank_within_budget`, the `graph` source, config.
- Arms on tune: `substitute | additive`, `n` in 5 and 10, `wikilink | wikilink + semantic`. Decide on confirm with `--latency-budget-ms 1500`. Judge spend on the author's yes.
- **Success criteria:**
  - Test: with every source off, rankings are bit-identical on the regression fixture.
  - Test: a graph-only note reaches the top 10 at fused graph weight 0.0.
  - Test: `substitute` scores exactly `input-k` pairs on `MockReranker`, appends the displaced notes after the reranked list, and a fail-open query returns the fused order with no extras.

#### Phase 7: Session lane
**Model:** opus
Approved by author: fabric judge calls (LLM spend) for this phase (2026-12-27)
- 7a: re-run the zero-code session claim arm on the grown set, session-stratum confirm row. On `ship`, build `embed.claim-types`. On `hold` or `insufficient`, build nothing and record the verdict.
- 7b: the `bm25` source on the Phase 6 seam. Paired arm, session-stratum confirm row. Judge spend on the author's yes.
- **Success criteria:**
  - Test (7a, if built): with `claim-types: [session]`, no non-session note is a claim stale target. Narrowing deletes the stranded rows, and widening again re-embeds those notes.
  - Test (7b): a session note outside the vector head reaches the rerank input.
  - Both verdicts and their stratum n are in the notes.

#### Phase 8: Chunk-aware metric and matched-chunk rerank
**Model:** opus
Approved by author: fabric judge calls (LLM spend) for this phase (2026-12-27)
- `--metric chunk-aware` in the paired report. Winner threaded out of `search_vector`. A production reader for row text. `rerank.text`.
- Paired arm, `summary` against `matched`. Judge spend on the author's yes.
- **Success criteria:**
  - Test: `rerank.text: summary` reranks byte-identical text to today.
  - Test: a note's chunk-aware grade is the same whichever arm surfaced it, and the same on a second run from the cache.
  - Test: a chunk-won note is scored on text that opens with its title prefix. A note with no vector winner falls back to summary.

#### Phase 9: Staleness
**Model:** opus
Approved by author: fabric judge calls (LLM spend) for this phase (2026-12-27)
- `outdated_judgments`, `note_outdated`, `sb cortex outdated`, the `judge-outdated` pattern, the daemon tick, oracle's head filter and `outdated-by` on results.
- Flag-correctness controls, then the paired arm with the non-inferiority guard. Judge spend on the author's yes.
- **Success criteria:**
  - Test: a second scan over a frozen corpus makes zero judge calls and writes identical `note_outdated` rows.
  - Test: a flagged note leaves the head only when its replacement is in it. A pair with an empty or equal `date` is never judged.
  - The notes record both control rates over at least 100 controls each, the guard's CI, and the verdict.

#### Phase 10: Second-pathway baseline
**Model:** opus
Approved by author: LLM classification calls, on `scope: personal` sessions only (2026-12-27)
- A scratch tool over `clyde session export`, fail closed on `scope: personal` (the query miner's gate): correction events in a fixed window, each classified covered or novel by an LLM call, on the author's yes (judge spend).
- Work-scoped sessions are never read into an LLM call. Only counts go into the notes, no session text. The tool is not committed.
- The notes end with the requirements the rule-mining doc must answer. That doc is opened afterward with `/plan:create` by the operator session.
- **Success criteria:**
  - The notes carry the window, the session count, the correction count and the covered share.
  - `git -C ~/repos/scottidler/claude status --short` is unchanged before and after.

#### Phase 11: Release 2
**Model:** sonnet
Approved by author: `bump release` and `otto deploy` on ripr (2026-12-27)
- Flip each default whose verdict is `ship`. Update `config/templates/*.example`, the crate `AGENTS.md` files and root `CLAUDE.md`.
- `bump release`, then `otto deploy` on ripr, on the author's yes.
- **Success criteria:**
  - `sb --version` on ripr prints the released version.
  - For every `ship`, the live config resolves the new default (shown by `sb doctor` or the pipeline's startup log line).
  - `otto ci` exits 0 on the released commit.

## Acceptance Criteria

- [ ] A live search is logged: `sqlite3 "file:$HOME/.local/share/sb/oracle/serve-log.db?mode=ro" "select count(*) from searches"` prints 1 or more.
  - Observed on main: `sqlite3 "file:$HOME/.local/share/sb/oracle/serve-log.db?mode=ro" "select count(*) from searches"` prints `Error: unable to open database "file:/home/saidler/.local/share/sb/oracle/serve-log.db?mode=ro": unable to open database file`, exit 1. Phase 3 creates the file.
- [ ] The eval reports by type: `rg -l 'note_type' oracle/src/eval.rs oracle/src/eval/ | wc -l` prints 1 or more.
  - Observed on main: prints `0` (0 files).
- [ ] Tombstones hold no vectors: `sqlite3 "file:$HOME/.local/share/sb/oracle/oracle.db?mode=ro" "select count(*) from note_embeddings e join notes n on n.path=e.note_path where coalesce(n.superseded_by,'')!=''"` prints `0`.
  - Observed on main: prints `1`.
- [ ] The chunk-aware metric exists: `sb oracle eval --help | rg -c -- '--metric'` prints `1`.
  - Observed on main: no output, exit 1 (0 matching lines).
- [ ] Every one of items 3 to 6 has a recorded verdict: the implementation notes hold a row with delta, CI, n and `ship | hold | insufficient` for Phases 6, 7a, 7b, 8 and 9.
  - Observed on main: cannot run yet. Phases 6 to 9 produce the rows.

## Resolved Decisions

- 2026-12-27: the mining scope gate does not change. 722 of 735 session notes are `scope: work`, so session-hitting queries are scarce. Phase 5 measures the session stratum. Under 30 on confirm, the session arms read `insufficient` and nothing ships. (Agent's call; panel agreed. Widening scope is Scott's to order.)
- 2026-12-27: no arm decides on tune plus confirm together. It would roughly double n for 7a, and it departs from the confirm-only rule Scott approved. (Panel raised it; excluded as a loosening.)
- 2026-12-27: strata are frozen query tags from the Phase 5 baseline. Selecting them from each arm's pool biased the delta toward any arm that surfaces session notes. (Panel, Architect, confirmed in `eval/paired.rs`.)
- 2026-12-27: the stratum floor is 30 paired confirm queries. (Panel: two positive queries would ship today.)
- 2026-12-27: Phase 9 is gated on flag correctness with reversed-order and unrelated controls, with nDCG as a -0.02 non-inferiority guard. Kappa is agreement, not correctness, and reads low when one label is rare. (Panel.)
- 2026-12-27: every judge label is stored in `outdated_judgments`; `note_outdated` is derived. (Panel: a not-outdated pair had no row and would be re-judged every tick.)
- 2026-12-27: out-of-scope embedding rows get one explicit delete with no sentinel. (Panel: the stale-target path never sees tombstones or narrowed types.)
- 2026-12-27: Phase 8's metric grades stored chunk text, not staged sources. (Panel: sources expire and truncate. The Architect's claim that the source never contains the matched chunk was rejected.)
- 2026-12-27: `--gaps` uses the lowest decile of rerank top scores in the window. No `gap-score` config. (Panel: the default was measured before the code that exposes scores.)
- 2026-12-27: two releases. The first carries the serve log and the tombstone fix ahead of every arm. (Panel.)
- 2026-12-27: `substitute` stays the default candidate mode, now fully specified; `additive` remains a tuned arm. (The Architect called `substitute` fatally flawed; rejected, both are measured.)
- 2026-12-27: the serve log is built even though transcripts carry ranks and reads. Transcripts cannot give rerank scores, latency, or `sb oracle call` traffic, and they get reaped.
- 2026-12-27: log rows never enter the operator set directly. The set grows only through the scope-gated miner.
- 2026-12-27: staleness is cortex-owned derived data in the index, not frontmatter. Landed notes stay untouched by semantic passes (harvest-knowledge-goals, section 3), and no human approval step is needed (Scott, 2026-10-14: no manual note review). (Panel found no flaw in the choice.)
- 2026-12-27: session claims are measured with zero code first. Config is built only on `ship`.
- 2026-12-27: the incumbent-judge rule stands for every arm here.
- 2026-12-27: Scott's "all 7" lifts the one-week-soak park on the second pathway. Its first slice is the baseline only.
- 2026-12-27: three criteria read "the notes record X". Accepted for measurement phases. (Panel, defer.)
- 2026-12-27: Phase 10 classifies personal-scope sessions only, because its LLM call leaves the host. The baseline misses work sessions. (Author approved.)

## Alternatives Considered

### Serve log as a table in `oracle.db`
- **Pros:** one file.
- **Cons:** every arm is a `.backup` of `oracle.db`, so private queries would copy into every scratch arm.
- **Why not chosen:** a separate file keeps arms clean and follows the `eval-cache.db` precedent.

### Transcript miner only, no server log
- **Pros:** no new store.
- **Cons:** no rerank scores, no latency, no non-transcript callers.
- **Why not chosen:** Scott asked for the log, and no flaw blocks it. The miner is built too.

### BM25 or graph at a fused weight above 0.5545
- **Cons:** the number of head slots the list takes varies per query. Both the 2026-06-06 and 2026-10-29 docs measured fused-list dilution.
- **Why not chosen:** the seam fixes the slot count at `n` and is tuned as an arm.

### Restrict the pool to one type and recompute IDCG
- **Cons:** re-bases per type, n collapses, and it measures ranking among one type, which no arm changes.
- **Why not chosen:** stratum rows keep the same statistic on fewer queries.

### Source-aware grade from staged sources
- **Cons:** sources expire after 14 days by default, are cut at 22,000 chars, and a rerun after expiry changes the grade.
- **Why not chosen:** stored chunk text is complete, in the snapshot, and never expires.

### Stamp `superseded-by` for semantic staleness
- **Cons:** a re-harvest of the older session would resolve to and overwrite the newer note. Data loss.
- **Why not chosen:** a second meaning on one key is not allowed, and this one destroys notes.

### Staleness judged at harvest, inside borg
- **Cons:** borg would open oracle's DB for nearest neighbors. That breaks the one-way data flow.
- **Why not chosen:** cortex already owns semantic edges and LLM passes.

### Proposals file with a human approve step for staleness
- **Cons:** waits on Scott, who does not review notes.
- **Why not chosen:** all-judge agreement plus the control gate is the automated equivalent, and the table is dropped with one command.

## Technical Considerations

### Dependencies
- No new crates. `rusqlite`, `chrono`, `serde_json` are already oracle deps.
- `/usr/bin/bwrap`, fabric, `clyde session export`.
- Phase 7b depends on Phase 6. Phases 7 and 9 depend on Phases 1 and 5. Phase 8's verdict depends on its own metric.

### Blast Radius
- This repo only, for code. Live `~/.config/sb/*.yml` change only in the two release phases.
- Outside the repo: the vault query set (Phase 5), the live index and serve log (Phases 4 and 11), fabric judge spend (Phases 0, 5 to 10).
- `~/repos/scottidler/claude` is read by nothing here and written by nothing here.

### Performance
- Serve-log append happens after the index mutex is released. One small transaction per search.
- `substitute` keeps rerank at `input-k` pairs. `additive` at `n: 10` scores 20% more pairs; three over-budget queries in a row latch rerank off, so an `additive` ship needs the live-budget run.
- `note_outdated` is one indexed lookup per head.

### Security
- The serve log holds every query, work scope included. It stays in `~/.local/share` on ripr, mode 0600: not in the repo, not in the Syncthing'd vault.
- `serve-log.enabled: false` is the kill switch. `retention-days` above 0 sweeps old rows.
- The operator set stays in the private vault.

### Testing Strategy
- Each phase's tests are shown failing with the change broken, per the 2026-10-29 practice.
- Regression fixtures pin today's ranking with every new option off.

### Rollout Plan
- Release 1 after Phase 3. Release 2 after Phase 10. Code for a `hold` stays in, default off.
- Rollback: set the option off. For staleness, `sb cortex outdated --clear`.

## Risks and Mitigations

| Risk | Likelihood | Impact | Mitigation |
|------|------------|--------|------------|
| Session stratum under 30 on confirm | High | Med | Phase 5 measures it before any session code; `insufficient` blocks shipping; 7a costs no code |
| Chunk judging spend is large | Med | Med | Chunks judged only for pooled notes with chunk rows; windowed; grades cached |
| Judges fail the control gate | Med | Med | Verdict `hold`; judgments are kept for a later pattern revision |
| Serve log grows without bound | Low | Low | `retention-days`; rows are small |
| Additive mode trips the rerank latch | Med | Med | `substitute` is the default candidate; live-budget run required to ship |
| Index drift between arms | Low | Med | Arms A and B cut from one snapshot |
| Fabric's default judge model moved | Low | High | Phase 0 pin check stops the run |
| One false `ship` across five verdicts | Low | Med | Noted beside the verdict table; every default has an off switch |

## Open Questions

None.

## References

- `docs/design/2026-10-29-retrieval-quality-from-rag-scour.md` and its implementation notes
- `docs/design/2026-06-06-configurable-retrieval-pipeline.md`
- `docs/design/2026-05-18-decay-signals-cold-note-review.md`
- `docs/design/2026-07-24-cortex-association-sweep.md`
- `docs/design/2026-07-18-harvest-knowledge-goals.md`, `2026-07-20-harvest-completion.md`
- `docs/design/2026-10-14-automated-note-quality-loop.md`
- `docs/plan/2026-11-14-topic-map.md`
