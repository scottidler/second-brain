# Implementation Notes: Seven measured oracle experiments

## Phase 0: Prove the arm environment and price the session claim arm, zero code

Run on ripr, 2026-12-27, binary `sb v0.22.14` (a pinned copy). `$P0` = `/media/saidler/4tb/claude-tmp/claude-1000/s/016336041387/scratchpad/phase0`. Everything under it stays for later phases, but it is a session scratchpad: a cleanup can remove it.

### Design decisions
- Arm wrapper `$P0/arm.sh <data-home> <cmd>`: `/usr/bin/bwrap --dev-bind / /`, then `--ro-bind` of the live oracle dir, then `env XDG_DATA_HOME=<data-home>`. It also binds the live borg data dir, the vault and `~/.config/sb` read-only, because each arm's `sb/borg` is a symlink to the live borg dir.
- Both arms are byte copies of one `sqlite3 .backup` snapshot. Arm A is untouched. Arm B has the session claim rows.
- Arm A's `eval-cache.db` is a copy of the October cache, so cached grades are reused and new grades land in the arm only.
- Arm config `$P0/oracle-arm.yml` is the live `oracle.yml` plus `retrieval.rerank: {enabled: true, latency-budget-ms: 60000}`. Both arms use it.
- The baseline ran before the paired eval, on the same cache, so the paired run bought only the extra pooled pairs.

### Deviations
- The doc calls the October judgment cache "the only copy". It is not: 8 run homes under the old scratchpad (`xj/runs/*/sb/oracle/eval-cache.db`) hold the same count of 13,221 default-judge rows. All of them are in that one scratchpad, so the durable copy was still needed. The file copied is `xj/master-cache.db`, which also holds the three other judges.
- The baseline ran without `--latency-budget-ms 1500`. The CLI rejects it on a single-arm run: `Error: --latency-budget-ms needs --compare-db or --compare-config`. The paired run has it.
- The judge pin check needs a closed stdin. `fabric --dry-run hi` in a background shell waits on stdin forever; `fabric --dry-run hi </dev/null` answers.

### Tradeoffs
- Embed every claim, then delete the non-session rows, vs a type predicate in code: the phase is zero code. The deleted rows had no `embedding_examined` sentinels.
- The one live merge tombstone is still servable in both arms. The fix is Phase 3, and both arms carry it equally.

### Open questions
- The session claim arm's confirm CI lower bound on `configured` is -0.0215, below the -0.02 non-inferiority margin Phase 7a must clear on all queries. Unless the grown set moves it, 7a fails the guard whatever the session stratum reads.
- The session stratum is close to its floor before Phase 5 adds a query: 29 confirm queries hold a session note graded 2 or higher, against the floor of 30.

### Evidence

**Bind proof**

- `touch` on a new file in the live oracle dir, under `/usr/bin/bwrap`: `touch: cannot touch '/home/saidler/.local/share/sb/oracle/probe': Read-only file system`, exit 1.
- `touch` on the live DB: `touch: setting times of '/home/saidler/.local/share/sb/oracle/oracle.db': Read-only file system`, exit 1.
- `touch` inside the arm: exit 0.
- `/home/saidler/.bun/bin/bwrap` is a Bash script that ends in `exec /usr/bin/bwrap`. It was not used.

**Judge pin**

- Read immediately before each eval: `Model: claude-sonnet-5`. The run script stops if the line differs.
- The deployed `judge-relevance` pattern is identical to the repo's, which has not changed since the pattern was added. Rubric version `v1`.

**October judgment cache**

- `xj/master-cache.db` copied to `~/.local/share/sb/oracle/eval-cache-2026-10-30.db`. No file existed there. sha256 of both: `7046529dc17a37e846f51f1eabb3fea9f87ab82e77918352a70ed960771ebc04`. `integrity_check` is `ok`. The originals are still in place.

  | judge_model | rubric | rows |
  |---|---|---|
  | `''` (fabric default) | v1 | 13221 |
  | gemini-4-argon | v1 | 8788 |
  | gpt-5.5 | v1 | 8788 |
  | median3 | v1 | 8788 |

- The live `eval-cache.db` has 10,038 rows before and after. All of them are in the copy.

**Snapshot**

- 2026-12-27T11:12:52-08:00, `sqlite3 .backup` of the live index. sha256 of the snapshot and both fresh arms: `89c3eb8e65f1ce79e67a148b8d9c632440666c18df0b6a1be541a5ba94441f75`.
- Census (kind, recipe, rows, notes): `summary|1|5415|5415`, `transcript-chunk|2|31363|2298`.

**Baseline, arm A, 247 queries**

- 11:15:22 to 11:32:14 PST, exit 0. `judgments: 5597 total, 0 from truncated bodies`. 0 pooled notes unjudged: the harness fails the run on any pooled note without a grade. 0 WARN or ERROR lines.
- 929 new judge calls (cache 13,221 to 14,150).

```
mode                     nDCG@K   Recall@K      MRR   n(ndcg/rec/mrr)    p50 ms    p95 ms   rerank
----------------------------------------------------------------------------------------------------
bm25                     0.2454     0.2130   0.3601    226/194/194         0.9       2.3   -
vector                   0.6199     0.6537   0.7438    226/194/194        43.6      47.8   -
hybrid                   0.6434     0.6875   0.7468    226/194/194        43.4      48.4   -
graph                    0.3618     0.4896   0.3746    226/194/194       357.6     449.9   -
graph-hybrid             0.4687     0.5308   0.5618    226/194/194       357.9     447.8   -
graph-hybrid (no fact)   0.4687     0.5308   0.5618    226/194/194       404.1     513.6   -
configured               0.7659     0.7931   0.8423    226/194/194       394.6     792.9   ran 247/247
```

**MCP `_meta` and client info**

- Scratch stdio server that logs every inbound message, loaded with `claude -p --strict-mcp-config --mcp-config <scratch>`. Claude Code 2.1.358. Two calls to one no-op tool.
- `tools/call` `_meta` keys, both calls: `claudecode/toolUseId` and `progressToken`. Values seen: `{"claudecode/toolUseId": "toolu_016HhFESULxGuPmqabHGYdEW", "progressToken": 2}` and `{"claudecode/toolUseId": "toolu_016MHkZkcFpDhVAJLuY27u2S", "progressToken": 3}`.
- There is no session id, cwd or model in `_meta`.
- `initialize` `clientInfo`: `{"name": "claude-code", "title": "Claude Code", "version": "2.1.358", "description": "Anthropic's agentic coding tool", "websiteUrl": "https://claude.com/claude-code"}`, protocol `2025-11-25`. So `client` in the serve log reads `claude-code`.
- Before `initialize`, the client sends a `server/discover` request with `_meta` keys `io.modelcontextprotocol/protocolVersion` (`2026-07-28`), `io.modelcontextprotocol/clientInfo` and `io.modelcontextprotocol/clientCapabilities`. The scratch server answered `-32601` and the client fell back to `initialize`.
- `tools/list` carries `_meta` key `com.anthropic/tool-search`.

**Session claim arm (arm B)**

- Scratch `cortex.yml` = the live one plus `embed.kinds.claim: true`. `sb cortex embed -v --kind claim --backfill` on arm B: `embed complete: scanned=3224 embedded=3749 skipped_empty=0 failed=0`, exit 0, 0 WARN or ERROR lines, log names `$P0/armB/sb/oracle/oracle.db`.
- Claim rows by type before the delete (rows, notes): youtube 1546, 1540; session 1243, 732; article 737, 729; github 166, 166; social 44, 44; image 13, 13.
- Deleted 2,506 non-session claim rows. Census after: `claim|2|1243|732`, `summary|1|5415|5415`, `transcript-chunk|2|31363|2298`.
- Paired eval, 11:32:27 to 11:49:45 PST, exit 0. `judgments: 5995 total, 0 from truncated bodies`, 0 unjudged. 348 new judge calls (cache 14,150 to 14,498). `configured rerank: arm A ran 247/247, arm B ran 247/247`.

```
target                 split     nDCG A  nDCG B    delta              95% CI    n          MDD     p95 A     p95 B   verdict
------------------------------------------------------------------------------------------------------------------------------
bm25                   tune      0.9214  0.9214  +0.0000  [+0.0000, +0.0000]   49 insufficient       2.3       2.5   insufficient
bm25                   confirm   0.8709  0.8709  +0.0000  [+0.0000, +0.0000]   44 insufficient       2.3       2.3   insufficient
vector                 tune      0.7764  0.7746  -0.0018  [-0.0215, +0.0185]  121       0.0285      48.7      49.7   hold
vector                 confirm   0.7818  0.7735  -0.0084  [-0.0242, +0.0081]   96       0.0231      48.7      49.6   hold
hybrid                 tune      0.7759  0.7758  -0.0001  [-0.0164, +0.0164]  123       0.0238      49.6      50.6   hold
hybrid                 confirm   0.7852  0.7763  -0.0089  [-0.0226, +0.0051]   97       0.0195      49.3      50.1   hold
graph                  tune      0.5559  0.5537  -0.0022  [-0.0174, +0.0139]  120       0.0225     430.9     451.5   hold
graph                  confirm   0.5578  0.5428  -0.0150  [-0.0287, -0.0022]   96       0.0190     438.2     423.8   hold
graph-hybrid           tune      0.6567  0.6589  +0.0022  [-0.0128, +0.0181]  120       0.0219     431.1     417.1   hold
graph-hybrid           confirm   0.6728  0.6556  -0.0172  [-0.0330, -0.0022]   96       0.0220     432.1     428.3   hold
graph-hybrid (no fact) tune      0.6567  0.6589  +0.0022  [-0.0128, +0.0181]  120       0.0219     495.1     483.6   hold
graph-hybrid (no fact) confirm   0.6728  0.6556  -0.0172  [-0.0330, -0.0022]   96       0.0220     504.0     478.3   hold
configured             tune      0.8434  0.8467  +0.0033  [-0.0100, +0.0169]  125       0.0189     791.6     804.7   hold
configured             confirm   0.8477  0.8398  -0.0080  [-0.0215, +0.0047]  100       0.0191     788.5     819.8   hold
```

- **Price of the arm**, `configured`, confirm split: delta -0.0080, 95% CI [-0.0215, +0.0047], paired n 100, sd 0.068, verdict `hold`. Tune: delta +0.0033, CI [-0.0100, +0.0169], n 125, sd 0.075. The harness prints no sd; these are `MDD * sqrt(n) / 2.8` from the table.
- This is a pricing run over all queries, not the Phase 7a verdict. The per-stratum row does not exist until Phase 1.
- Session stratum, estimated from arm A's cache after the paired run: 64 of 247 queries hold a session note graded 2 or higher, 35 on tune and 29 on confirm. The cache spans both arms and grades from October, so this is not the frozen Phase 5 count.

**Live state after**

- The live index has the same census as the snapshot and no claim rows. Both daemons kept running. The only new file in the live oracle dir is the cache copy. No process from this phase is left running.

### Tests proven to fail

Documentation only. No test was added.

## Phase 1: Per-type eval split and the stratum floor

### Design decisions
- Stratum tags live in the query's `tags:` key, as Phase 5 writes them. `oracle/src/eval/queries.rs:Queries::load` moves them to `EvalQuery::strata`. `tags:` is also the search filter, so leaving them there would filter every tagged query down to notes tagged `stratum-session`, which is none.
- A `stratum-<type>` whose type is not a `NoteType` fails the load: `queries.rs:EvalQuery::split_strata`. A typo would otherwise shrink a stratum silently.
- Stratum rows and shares are separate lists on both reports (`strata`, `gain_shares`), not a new field on `PairedRow`: `oracle/src/eval/stratum.rs`. The existing rows keep their type, order and text.
- The floor is in `stratum.rs:summarize`, on top of `paired::summarize`. It applies to tune and confirm. `paired::verdict` is unchanged, so the all-query rows have no floor.
- A paired stratum row's p95 is over that stratum's queries, the same way an all-query row's is over its split.
- `note_type` is not in `content_hash`, so every cached judgment still hits: `oracle/src/eval.rs:judge_text`.
- Indexed notes with an empty `type` get an `untyped` bucket, separate from `not-in-index`.

### Deviations
- The `not-in-index` bucket exists and is tested, but a complete run cannot fill it today. A pooled path that neither arm's index holds has no judge text, and `evaluate` fails the run on it. That rule is older than this phase and has its own test. The doc's 967 pairs are rows in the judgment cache, and the cache is only read for pooled paths.

### Tradeoffs
- Gain share is printed for all queries, not per stratum: the doc defines it per query over all types, and a second table per stratum would add 14 or more lines.
- The golden bits in `per_type_rows_leave_every_paired_row_bit_identical` were printed by the pre-phase code (`d0866be`), vs comparing tagged and untagged runs of the new code, which would miss a change that moved both.

### Open questions
- On the `configured` target the Phase 0 estimate of the session stratum gives 29 paired confirm queries, one under the floor. For `vector`, `hybrid` and the graph modes it gives 28, because one tagged query has no relevant note in those pair pools. Paired n can be lower than the tag count, so Phase 5 should read n from the row.

### Evidence

**Replay of the Phase 0 paired run**, new code, copies of the same two arms and cache, exit 0. The query file was a scratch copy with `stratum-session` on the 64 queries Phase 0 estimated.

- `fabric` was a stub that always fails, so no LLM call was possible. The cache has 40,862 rows before and after. The stub was called twice, both `fabric --version` from the CLI's startup check.
- All 7 mode rows and 14 paired rows equal Phase 0's in every printed column except latency.
- Session stratum, `configured`:

```
target                 split     nDCG A  nDCG B    delta              95% CI    n          MDD     p95 A     p95 B   verdict
configured             tune      0.8257  0.8457  +0.0200  [-0.0040, +0.0465]   35       0.0373     850.7     799.4   hold   stratum session
configured             confirm   0.8551  0.8482  -0.0068  [-0.0443, +0.0259]   29       0.0507     836.8     802.3   insufficient   stratum session
```

- Session gain share, `configured`, confirm split, all queries: 0.1453 of 0.8477 on arm A, 0.1468 of 0.8398 on arm B.

### Tests proven to fail

```bite
[
  {"break": "a stratum member's sample leaves the all-query row", "file": "oracle/src/eval.rs", "old": "                all.push(score, latency);", "new": "                if q.strata.is_empty() { all.push(score, latency); }", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::tests::per_type_rows_leave_every_paired_row_bit_identical"]},
  {"break": "the floor is 29", "file": "oracle/src/eval/stratum.rs", "old": "STRATUM_MIN_N: usize = 30;", "new": "STRATUM_MIN_N: usize = 29;", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::tests::stratum_of_29_is_insufficient_and_30_ships"]},
  {"break": "the floor no longer blocks a ship", "file": "oracle/src/eval/stratum.rs", "old": "        row.verdict = Verdict::Insufficient;", "new": "        row.verdict = Verdict::Ship;", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::stratum::tests::floor_overrides_the_verdict_and_nothing_else", "eval::tests::stratum_of_29_is_insufficient_and_30_ships"]},
  {"break": "the floor also blocks a stratum exactly at it", "file": "oracle/src/eval/stratum.rs", "old": "if row.n < STRATUM_MIN_N {", "new": "if row.n <= STRATUM_MIN_N {", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::stratum::tests::at_the_floor_the_ordinary_rule_decides", "eval::tests::stratum_of_29_is_insufficient_and_30_ships"]},
  {"break": "stratum membership comes from the pool's note types", "file": "oracle/src/eval.rs", "old": ".filter(|(q, _)| q.strata.contains(*stratum))", "new": ".filter(|(_, run)| run.texts.values().any(|t| t.note_type == *stratum))", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::tests::stratum_membership_is_the_tag_never_the_pool"]},
  {"break": "a share is the raw DCG, not DCG over IDCG", "file": "oracle/src/eval/metrics.rs", "old": "+= dcg / idcg;", "new": "+= dcg;", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::metrics::tests::gain_shares_split_the_ndcg_and_drop_no_path", "eval::tests::per_type_gain_shares_sum_to_the_ndcg", "eval::stratum::tests::paired_shares_use_the_pair_pool"]},
  {"break": "a query with no relevant note yields empty shares", "file": "oracle/src/eval/metrics.rs", "old": "        return None;\n    }\n    let mut shares", "new": "        return Some(TypeShares::new());\n    }\n    let mut shares", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::metrics::tests::gain_shares_are_none_without_a_relevant_note"]},
  {"break": "mean shares are sums", "file": "oracle/src/eval/metrics.rs", "old": "share / per_query.len() as f64", "new": "*share", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::metrics::tests::mean_shares_count_an_absent_type_as_zero", "eval::tests::per_type_gain_shares_sum_to_the_ndcg"]},
  {"break": "a path out of the index is folded into untyped", "file": "oracle/src/eval.rs", "old": "None => stratum::NOT_IN_INDEX,", "new": "None => stratum::UNTYPED,", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::tests::a_pooled_path_out_of_the_index_has_its_own_bucket"]},
  {"break": "the live path loses the note type", "file": "oracle/src/eval.rs", "old": "note_type: note.note_type,", "new": "note_type: String::new(),", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::tests::attach_texts_carries_the_type_outside_the_content_hash"]},
  {"break": "stratum tags stay in the search filter", "file": "oracle/src/eval/queries.rs", "old": "        self.tags = (!filter.is_empty()).then_some(filter);", "new": "        self.tags = Some(strata.into_iter().chain(filter).collect());", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::queries::tests::load_moves_stratum_tags_out_of_the_search_filter"]},
  {"break": "any casing of a type names a stratum", "file": "oracle/src/eval/queries.rs", "old": "Ok(ty) if ty.as_str() == name =>", "new": "Ok(_) =>", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::queries::tests::rejects_a_stratum_that_names_no_note_type"]},
  {"break": "the pair pool keeps every judgment", "file": "oracle/src/eval/paired.rs", "old": ".filter(|(path, _)| pool.contains(path.as_str()))", "new": ".filter(|_| !pool.is_empty())", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::paired::tests::paired_pool_keeps_both_top_k_lists_and_nothing_else"]},
  {"break": "arm B's share row prints arm A's shares", "file": "oracle/src/eval/paired.rs", "old": "(\"B\", &s.shares_b)", "new": "(\"B\", &s.shares_a)", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::paired::tests::render_appends_the_per_type_tables"]},
  {"break": "the stratum header prints the mode count", "file": "oracle/src/eval/report.rs", "old": "s.stratum, s.queries", "new": "s.stratum, s.modes.len()", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::report::tests::render_appends_the_per_type_tables"]},
  {"break": "a type the row never surfaced prints as zero", "file": "oracle/src/eval/stratum.rs", "old": "\"  {:>w$}\", \"-\"", "new": "\"  {:>w$}\", \"0\"", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::stratum::tests::render_shares_dashes_a_type_the_row_never_surfaced"]}
]
```

## Phase 2: Miner labels

### Design decisions
- The transcript parser returns one `SearchCall` per call, with ranked paths and reads: `oracle/src/eval/mine.rs:searches_in_transcript`. `mine` merges them per distinct query into `MinedQuery`.
- A read counts for every earlier search in the same file that returned the path: `mine.rs:open_call`. The doc says "paths read after that search", and the `--gaps` rule reads the same way. The search's result must be in the transcript before the read was issued.
- A read that errored or answered `found: false` is no pair: `mine.rs:read_succeeded`.
- A call whose result the transcript does not show is unknown: `mine.rs:ranked_paths`. It gives no pairs, and its query is never `zero-hit`. The CLI prints the count of such calls.
- A `tool_use` id counts once per file. Claude Code writes `api-request-blob` lines that repeat earlier calls and results under the same ids. Counted again, an old read would follow a newer search.
- Absent labels are not written, and the loader defaults both keys: `oracle/src/eval/queries.rs:EvalQuery`.
- The diagnostic is looked up in the grades the run already made: `oracle/src/eval/report.rs:ReadAfter::tally`. It takes no judge, so it cannot call one. It sits after the calibration line, and no other line changes.

### Deviations
- The printed `knowledge_search` call count drops, because the replayed calls are no longer counted. The distinct queries, their order and their ids are the same.
- `queries_in_transcript` is gone. `searches_in_transcript` replaces it, and its test moved over.
- `oracle/AGENTS.md` got its miner sentences here, not in Phase 4, as Phase 1 did for its rows.

### Tradeoffs
- Reads are matched inside one transcript file vs across a session's files: crossing files needs an order by timestamp between a parent and its subagents. In the export below, 5 reads matched only a search in another file of the session.
- An oversized search result stays unknown vs reading the file it was saved to: 17 calls had one, and 6 of those files still exist.
- A read path that no target pooled is reported as `not pooled` vs judging it: judging would add calls.

### Open questions
- `clyde` reads its catalog from `XDG_DATA_HOME`. A mining run with that variable redirected, as the arms do, builds a fresh catalog without the staged sessions and finds fewer queries (397 against 471 here). Phase 5 should mine without the redirect.

### Evidence

**Mining run**, old and new code over the same saved `clyde session export`, output to scratch. Counts only.

| | old code | new code |
|---|---|---|
| personal sessions / work dropped | 9,320 / 3,916 | 9,320 / 3,916 |
| calls | 710 | 492 |
| distinct queries | 471 | 471 |
| read-after pairs | - | 110, on 65 queries |
| zero-hit queries | - | 65 |
| calls with no readable result | - | 40 |

- Ids, texts and order are equal between the two files, all 471.
- A separate Python parse of the same transcripts gave the same 471, 492, 110, 65 and 40.
- No LLM call was made. The live oracle log and the vault were not written.

### Tests proven to fail

```bite
[
  {"break": "ranked paths lose their rank order", "file": "oracle/src/eval/mine.rs", "old": "searches[i].ranked = result.as_ref().and_then(ranked_paths),", "new": "searches[i].ranked = result.as_ref().and_then(ranked_paths).map(|r| r.into_iter().rev().collect()),", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::mine::tests::a_search_yields_its_ranked_paths_and_its_follow_up_read"]},
  {"break": "a read counts for a search that did not return it", "file": "oracle/src/eval/mine.rs", "old": "is_some_and(|r| r.contains(&path))", "new": "is_some_and(|r| !r.is_empty())", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::mine::tests::a_read_counts_for_every_earlier_search_that_returned_it_and_no_other"]},
  {"break": "a read counts before the search's result arrived", "file": "oracle/src/eval/mine.rs", "old": "is_some_and(|r| r.contains(&path))", "new": "is_none_or(|r| r.contains(&path))", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::mine::tests::a_read_issued_before_the_result_arrived_is_no_follow_up"]},
  {"break": "a failed or empty read is a pair", "file": "oracle/src/eval/mine.rs", "old": "    !errored && !not_found", "new": "    !errored || !not_found", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::mine::tests::a_read_that_failed_or_found_no_note_is_no_pair_and_an_oversized_one_is"]},
  {"break": "an oversized read is no pair", "file": "oracle/src/eval/mine.rs", "old": "    !errored && !not_found", "new": "    result.is_some() && !errored && !not_found", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::mine::tests::a_read_that_failed_or_found_no_note_is_no_pair_and_an_oversized_one_is"]},
  {"break": "a replayed call counts again", "file": "oracle/src/eval/mine.rs", "old": "!seen.insert(id.to_string())", "new": "!seen.insert(id.to_string()) && id.is_empty()", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::mine::tests::a_replayed_call_counts_once"]},
  {"break": "one empty call makes the query zero-hit", "file": "oracle/src/eval/mine.rs", "old": "merged.zero_hit &= zero_hit;", "new": "merged.zero_hit |= zero_hit;", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::mine::tests::zero_hit_needs_every_call_of_the_query_to_return_nothing"]},
  {"break": "a call with no result reads as empty", "file": "oracle/src/eval/mine.rs", "old": "call.ranked.is_some_and(|r| r.is_empty())", "new": "call.ranked.is_none_or(|r| r.is_empty())", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::mine::tests::zero_hit_needs_every_call_of_the_query_to_return_nothing"]},
  {"break": "hits without a path are dropped", "file": "oracle/src/eval/mine.rs", "old": ".map(|hit| str_field(hit, \"path\").map(str::to_string))", "new": ".filter_map(|hit| str_field(hit, \"path\").map(|p| Some(p.to_string())))", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::mine::tests::an_unknown_result_shape_is_not_a_zero_hit"]},
  {"break": "a later call replaces the reads", "file": "oracle/src/eval/mine.rs", "old": "merged.reads.extend(call.reads);", "new": "merged.reads = call.reads;", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::mine::tests::reads_of_one_query_merge_across_sessions"]},
  {"break": "the scope check admits work sessions", "file": "oracle/src/eval/mine.rs", "old": "Some(\"work\") => ScopeVerdict::Work,", "new": "Some(\"work\") => ScopeVerdict::Personal,", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::mine::tests::a_work_session_contributes_no_query_and_no_label", "eval::mine::tests::a_work_session_and_a_session_with_no_scope_contribute_no_queries"]},
  {"break": "the scope check admits sessions with no scope", "file": "oracle/src/eval/mine.rs", "old": "_ => ScopeVerdict::Unknown,", "new": "_ => ScopeVerdict::Personal,", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::mine::tests::a_work_session_and_a_session_with_no_scope_contribute_no_queries", "eval::mine::tests::the_scope_key_absent_from_the_export_json_drops_the_session"]},
  {"break": "the id covers a label", "file": "oracle/src/eval/mine.rs", "old": "stable_hash(&dedup_key(&q.query))", "new": "stable_hash(&format!(\"{}{}\", dedup_key(&q.query), q.zero_hit))", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::mine::tests::labels_do_not_change_the_ids_and_load_back", "eval::mine::tests::the_rendered_set_loads_as_an_eval_query_set_with_stable_ids"]},
  {"break": "a false label is written", "file": "oracle/src/eval/mine.rs", "old": "    #[serde(skip_serializing_if = \"std::ops::Not::not\")]\n", "new": "", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::mine::tests::an_absent_label_is_not_written"]},
  {"break": "the loader reads zero_hit, not zero-hit", "file": "oracle/src/eval/queries.rs", "old": "#[serde(rename_all = \"kebab-case\")]\npub struct EvalQuery", "new": "#[serde(rename_all = \"snake_case\")]\npub struct EvalQuery", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::queries::tests::loads_the_miner_labels_and_defaults_them_when_absent"]},
  {"break": "grade 2 is not relevant", "file": "oracle/src/eval/report.rs", "old": "*grade >= HIT_THRESHOLD", "new": "*grade > HIT_THRESHOLD", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::tests::read_after_counts_pooled_reads_without_judging_or_moving_a_row"]},
  {"break": "the share is over all pairs", "file": "oracle/src/eval/report.rs", "old": "self.relevant as f64 / n as f64", "new": "self.relevant as f64 / self.pairs as f64", "run": "cargo test -p oracle --lib eval::", "tests": ["eval::report::tests::read_after_line_gives_the_share_the_judge_grades_relevant"]}
]
```

## Phase 3: Tombstones out of retrieval, and the serve log

### Design decisions
- One tombstone set, one SQL fragment: `vault/src/search/filter.rs:TOMBSTONE_PATHS`. `search_filter`, `vector_filter` and `graph.rs:neighbor_query` all exclude it. `find_similar` runs through `search`.
- A tombstone is not walked through either. `neighbor_query` drops the edge, so neither BFS nor PPR reaches notes behind it.
- A new partial index, `idx_notes_tombstone`, serves the set. `ensure_superseded_by_column` creates it on open. Timings are below.
- The serve log attaches only in `oracle::serve` and `oracle::call`: `oracle/src/lib.rs:live_serve_log`. `OracleMcpServer::new` has no log. So `sb oracle eval` and every test that builds a server cannot reach the live path.
- `client` and `meta` come from one extractor: `oracle/src/server/caller.rs:Caller`. The MCP router fills it from `peer_info()` and `_meta`. `dispatch` always passes `Caller::cli()`. A peer with no `clientInfo` is `unknown`.
- `ServeLog` opens the file on the first append. A failed open is tried again on the next append, with one WARN per lost row: `oracle/src/serve_log.rs:with_conn`.
- `serve_log.rs:open` creates the file itself, mode 0600, before SQLite opens it. SQLite copies that mode to `-wal` and `-shm`. A file found with a wider mode is narrowed.
- Opens are serialized inside a process. Closing any descriptor of a file drops all POSIX locks the process holds on it. The threaded test failed with `database is locked` until this was in.
- `ts` is fixed-width UTC with milliseconds, so string order is time order. A row is stamped at append time.
- `--gaps` takes the decile over the MCP searches in the window. A `cli` probe neither counts in it nor is listed: `serve_log/report.rs:report`.
- The decile is nearest-rank: rank `ceil(n / 10)`, ties included. A window with one reranked search has that search in its lowest decile.
- `--gaps` reads as: zero results, or (lowest decile and no later read). Each row names its reason, `zero-results` or `low-score-unread`.
- A missing log is an error that names the path, exit 1. It is never an empty report.
- `sb oracle log` parses `--since` with `borg::receipts::parse_since`, the parser of `sb borg log`.
- Retention sweeps when a process opens the log, in the same transaction as the schema.
- `note_read` records only a read that found its note, the same condition as `bump_access`.

### Deviations
- `latency_ms` is retrieval wall-clock only. The query transform (off by default) and any wait for the index mutex are not in it. `PipelineRun` carries the latency, as the doc says, and the transform runs before the pipeline.
- `trace_block` moved from `server.rs` to `server/trace.rs`, unchanged. `server.rs` was 15 lines over the 1,500-line gate.
- `oracle/AGENTS.md` got one module-map line for `serve_log.rs`, because `bin/agents-map` fails without it. The rest is Phase 4.
- `remove_out_of_scope_embeddings` runs in the daemon's embed tick only, as the doc says. `sb cortex embed` does not call it.

### Tradeoffs
- `synchronous=NORMAL` vs SQLite's default `FULL`: no fsync per append. A power cut can lose the last rows, never the file.
- The set as an uncorrelated subquery vs a join on `notes.superseded_by`: SQLite evaluates the subquery once per statement and reads no note row for it.
- `list_notes`, `tag_search`, `recent_activity` and the other browse tools still list a tombstone. The doc names the retrieval primitives only.

### Open questions
- `sb/AGENTS.md` and `cortex/AGENTS.md` also need lines for `sb oracle log` and the tick's delete. Phase 4's list has neither file.
- `--gaps` matches reads by pid. A pid reused by a later process could close an old gap. The doc defines it by pid, so it stays.

### Evidence

Timings on a `sqlite3 .backup` copy of the live index in scratch, ripr, 416 MB, 36,778 embedding rows, 1 tombstone. SQL only, Python `sqlite3`.

| statement | before | with the filter, no index | with the filter and the index |
|---|---|---|---|
| vector candidate scan, median of 7 | 35.4 ms | 41.9 ms | 39.2 ms |
| edge lookup, 200 busiest nodes | 73.2 ms | 918.4 ms | 82.9 ms |

- Creating the index on that copy took 25 ms.
- The delete removed 1 row on the first run and 0 on the second.
- These ran with the index on `(path)`. It now covers `(path, superseded_by)`, which holds the same one row.
- The 12-process test passed 12 of 12 runs. The threaded log tests passed 20 of 20, and the caller tests 15 of 15.
- After the full test run, `~/.local/share/sb/oracle/serve-log.db` does not exist. No live file, vault note or config was written, and no LLM call was made.

### Tests proven to fail

```bite
[
  {"break": "full-text search returns tombstones", "file": "vault/src/search/query.rs", "old": ".and_not_tombstone(\"n.path\")", "new": "", "run": "cargo test -p vault --features vec --lib tombstone", "tests": ["search::tests::tombstone::search_leaves_out_a_tombstone", "search::tests::tombstone::find_similar_leaves_out_a_tombstone"]},
  {"break": "vector search returns tombstones", "file": "vault/src/search/vector.rs", "old": ".and_not_tombstone(\"e.note_path\")", "new": "", "run": "cargo test -p vault --features vec --lib tombstone", "tests": ["search::tests::tombstone::vectors::search_vector_leaves_out_a_tombstone_that_still_has_rows"]},
  {"break": "graph edges reach tombstones", "file": "vault/src/search/graph.rs", "old": "CASE WHEN src = ?1 THEN dst ELSE src END NOT IN", "new": "'' NOT IN", "run": "cargo test -p vault --features vec --lib tombstone", "tests": ["search::tests::tombstone::expand_graph_neither_reaches_nor_crosses_a_tombstone", "search::tests::tombstone::personalized_pagerank_neither_scores_nor_crosses_a_tombstone"]},
  {"break": "a NULL superseded_by reads as a tombstone", "file": "vault/src/search/filter.rs", "old": "SELECT path FROM notes WHERE superseded_by != ''\"", "new": "SELECT path FROM notes WHERE superseded_by IS NOT ''\"", "run": "cargo test -p vault --features vec --lib tombstone", "tests": ["search::tests::tombstone::a_null_superseded_by_is_not_a_tombstone"]},
  {"break": "the index does not cover the set", "file": "vault/src/search/schema.rs", "old": "idx_notes_tombstone ON notes(path, superseded_by)", "new": "idx_notes_tombstone ON notes(path)", "run": "cargo test -p vault --features vec --lib tombstone", "tests": ["search::tests::tombstone::the_tombstone_set_is_read_from_its_partial_index"]},
  {"break": "a direct read hides tombstones", "file": "vault/src/search/query.rs", "old": "FROM notes WHERE path = ?1\",\n            params![path],\n            NoteRow::from_row", "new": "FROM notes WHERE path = ?1 AND superseded_by = ''\",\n            params![path],\n            NoteRow::from_row", "run": "cargo test -p vault --features vec --lib tombstone", "tests": ["search::tests::tombstone::get_note_still_reads_a_tombstone"]},
  {"break": "the delete covers one kind only", "file": "vault/src/search/vector.rs", "old": "DELETE FROM note_embeddings WHERE note_path IN ({TOMBSTONE_PATHS})", "new": "DELETE FROM note_embeddings WHERE note_path IN ({TOMBSTONE_PATHS}) AND kind = 'claim'", "run": "cargo test -p vault --features vec --lib tombstone", "tests": ["search::tests::tombstone::vectors::remove_out_of_scope_embeddings_drops_every_row_of_a_tombstone_only", "search::tests::tombstone::vectors::a_note_that_stops_being_a_tombstone_is_a_stale_target_again"]},
  {"break": "rerank scores are not returned", "file": "vault/src/search/rerank.rs", "old": "    Ok(scored)\n", "new": "    Ok(scored.into_iter().map(|(p, _)| (p, 0.0)).collect())\n", "run": "cargo test -p vault --features vec --lib search::rerank::tests::rerank_paths", "tests": ["search::rerank::tests::rerank_paths_reorders_by_relevance"]},
  {"break": "the embed tick skips the delete", "file": "cortex/src/embed.rs", "old": "if !stop.is_stopped() {\n        let removed", "new": "if stop.is_stopped() {\n        let removed", "run": "cargo test -p cortex --lib embed::tests::scope", "tests": ["embed::tests::scope::the_tick_drops_a_tombstones_rows_and_re_embeds_it_once_revived"]},
  {"break": "full-text search returns tombstones to the tools", "file": "vault/src/search/query.rs", "old": ".and_not_tombstone(\"n.path\")", "new": "", "run": "cargo test -p oracle --lib tombstone", "tests": ["server::pipeline::tests::tombstone::no_explicit_mode_serves_a_tombstone", "server::pipeline::tests::tombstone::the_configured_pipeline_serves_no_tombstone_from_any_retriever", "server::pipeline::tests::tombstone::find_similar_serves_no_tombstone_and_note_read_still_does"]},
  {"break": "vector search returns tombstones to the tools", "file": "vault/src/search/vector.rs", "old": ".and_not_tombstone(\"e.note_path\")", "new": "", "run": "cargo test -p oracle --lib tombstone", "tests": ["server::pipeline::tests::tombstone::no_explicit_mode_serves_a_tombstone", "server::pipeline::tests::tombstone::the_configured_pipeline_serves_no_tombstone_from_any_retriever"]},
  {"break": "graph expansion returns tombstones to the tools", "file": "vault/src/search/graph.rs", "old": "CASE WHEN src = ?1 THEN dst ELSE src END NOT IN", "new": "'' NOT IN", "run": "cargo test -p oracle --lib tombstone", "tests": ["server::pipeline::tests::tombstone::no_explicit_mode_serves_a_tombstone", "server::pipeline::tests::tombstone::the_configured_pipeline_serves_no_tombstone_from_any_retriever"]},
  {"break": "the top score is the worst candidate's", "file": "oracle/src/server/pipeline.rs", "old": "= scored.first() else", "new": "= scored.last() else", "run": "cargo test -p oracle --lib rerank_reorders_head", "tests": ["server::pipeline::tests::rerank_reorders_head_preserves_tail"]},
  {"break": "results come back worst first", "file": "oracle/src/serve_log/report.rs", "old": "ORDER BY r.search_id, r.rank", "new": "ORDER BY r.search_id, r.rank DESC", "run": "cargo test -p oracle --lib serve_log::tests", "tests": ["serve_log::tests::a_search_and_a_read_round_trip_through_the_report"]},
  {"break": "the file is world-readable", "file": "oracle/src/serve_log.rs", "old": "PRIVATE_MODE: u32 = 0o600", "new": "PRIVATE_MODE: u32 = 0o644", "run": "cargo test -p oracle --lib serve_log::tests", "tests": ["serve_log::tests::the_database_and_its_side_files_are_private", "serve_log::tests::an_existing_readable_file_is_made_private_on_open"]},
  {"break": "no busy timeout", "file": "oracle/src/serve_log.rs", "old": "conn.busy_timeout(BUSY_TIMEOUT)?;", "new": "conn.busy_timeout(Duration::ZERO)?;", "run": "cargo test -p oracle --lib serve_log::tests", "tests": ["serve_log::tests::concurrent_writers_lose_no_rows"]},
  {"break": "enabled: false is ignored", "file": "oracle/src/serve_log.rs", "old": "if !config.enabled {", "new": "if false {", "run": "cargo test -p oracle --lib serve_log::tests", "tests": ["serve_log::tests::a_disabled_log_is_none"]},
  {"break": "the directory is never created", "file": "oracle/src/serve_log.rs", "old": "std::fs::create_dir_all(parent)", "new": "std::fs::metadata(parent).map(|_| ())", "run": "cargo test -p oracle --lib serve_log::tests", "tests": ["serve_log::tests::a_failed_open_is_an_error_and_the_next_append_tries_again"]},
  {"break": "retention 0 sweeps and any other value does not", "file": "oracle/src/serve_log.rs", "old": "if retention_days == 0 {", "new": "if retention_days != 0 {", "run": "cargo test -p oracle --lib serve_log::tests", "tests": ["serve_log::tests::retention_sweeps_old_rows_and_their_results", "serve_log::tests::retention_zero_keeps_every_row"]},
  {"break": "retention is capped at 30 days", "file": "oracle/src/serve_log.rs", "old": "chrono::Days::new(u64::from(retention_days))", "new": "chrono::Days::new(u64::from(retention_days.min(30)))", "run": "cargo test -p oracle --lib serve_log::tests", "tests": ["serve_log::tests::a_retention_longer_than_the_calendar_keeps_every_row"]},
  {"break": "a missing log is not named", "file": "oracle/src/serve_log/report.rs", "old": "if !path.exists() {", "new": "if false {", "run": "cargo test -p oracle --lib serve_log::tests", "tests": ["serve_log::tests::a_missing_log_is_an_error_and_is_not_created"]},
  {"break": "since is ignored", "file": "oracle/src/serve_log/report.rs", "old": "let from = since.as_deref().unwrap_or(\"\");", "new": "let from = \"\";", "run": "cargo test -p oracle --lib serve_log::tests", "tests": ["serve_log::tests::since_is_inclusive_and_rows_come_newest_first", "serve_log::tests::only_the_lowest_decile_of_top_scores_is_a_gap"]},
  {"break": "gaps include the cli", "file": "oracle/src/serve_log/report.rs", "old": "searches.retain(|s| s.client != CLI_CLIENT);", "new": "searches.retain(|s| s.client != \"x\");", "run": "cargo test -p oracle --lib serve_log::tests", "tests": ["serve_log::tests::a_zero_result_search_is_a_gap_unless_the_cli_made_it", "serve_log::tests::a_cli_search_neither_is_a_gap_nor_moves_the_decile"]},
  {"break": "the lowest fifth, not the lowest tenth", "file": "oracle/src/serve_log/report.rs", "old": "div_ceil(10)", "new": "div_ceil(5)", "run": "cargo test -p oracle --lib serve_log::tests", "tests": ["serve_log::tests::only_the_lowest_decile_of_top_scores_is_a_gap"]},
  {"break": "a read never closes a gap", "file": "oracle/src/serve_log/report.rs", "old": "score <= cutoff && !read_after", "new": "score <= cutoff && (!read_after || read_after)", "run": "cargo test -p oracle --lib serve_log::tests", "tests": ["serve_log::tests::a_later_read_of_a_returned_path_by_the_same_process_closes_a_gap"]},
  {"break": "another process's read closes a gap", "file": "oracle/src/serve_log/report.rs", "old": "r.pid == search.pid && r.ts >= search.ts && search.results.contains(&r.path)", "new": "r.ts >= search.ts && search.results.contains(&r.path)", "run": "cargo test -p oracle --lib serve_log::tests", "tests": ["serve_log::tests::an_unrelated_read_leaves_the_gap_open"]},
  {"break": "an earlier read closes a gap", "file": "oracle/src/serve_log/report.rs", "old": "r.pid == search.pid && r.ts >= search.ts && search.results.contains(&r.path)", "new": "r.pid == search.pid && search.results.contains(&r.path)", "run": "cargo test -p oracle --lib serve_log::tests", "tests": ["serve_log::tests::an_unrelated_read_leaves_the_gap_open"]},
  {"break": "a read of any path closes a gap", "file": "oracle/src/serve_log/report.rs", "old": "r.pid == search.pid && r.ts >= search.ts && search.results.contains(&r.path)", "new": "r.pid == search.pid && r.ts >= search.ts", "run": "cargo test -p oracle --lib serve_log::tests", "tests": ["serve_log::tests::an_unrelated_read_leaves_the_gap_open"]},
  {"break": "the log is off by default", "file": "oracle/src/config.rs", "old": "            enabled: true,\n            retention_days: 0,", "new": "            enabled: false,\n            retention_days: 0,", "run": "cargo test -p oracle --lib config::tests::serve_log", "tests": ["config::tests::serve_log_defaults_on_and_keeps_every_row"]},
  {"break": "an unknown serve-log key is accepted", "file": "oracle/src/config.rs", "old": "default, deny_unknown_fields)]\npub struct ServeLogConfig", "new": "default)]\npub struct ServeLogConfig", "run": "cargo test -p oracle --lib config::tests::serve_log", "tests": ["config::tests::serve_log_block_parses_and_refuses_unknown_keys"]},
  {"break": "searches are not recorded", "file": "oracle/src/server.rs", "old": "        self.log_search(&caller, &req, mode_label, limit, &run);\n", "new": "        let _ = &caller;\n", "run": "cargo test -p oracle --lib server::caller", "tests": ["server::caller::tests::a_dispatched_search_and_read_are_logged_as_the_cli", "server::caller::tests::a_call_over_mcp_is_logged_with_its_client_and_meta", "server::caller::tests::a_log_that_cannot_open_warns_and_the_calls_still_answer"]},
  {"break": "a failed append is silent", "file": "oracle/src/server/caller.rs", "old": "warn!(\"serve log: read not recorded", "new": "tracing::debug!(\"serve log: read not recorded", "run": "cargo test -p oracle --lib server::caller", "tests": ["server::caller::tests::a_log_that_cannot_open_warns_and_the_calls_still_answer"]},
  {"break": "an MCP call is logged as the cli", "file": "oracle/src/server/caller.rs", "old": "Some(info) => info.client_info.name.clone()", "new": "Some(_) => CLI_CLIENT.to_string()", "run": "cargo test -p oracle --lib server::caller", "tests": ["server::caller::tests::a_call_over_mcp_is_logged_with_its_client_and_meta"]},
  {"break": "_meta is dropped", "file": "oracle/src/server/caller.rs", "old": "(!context.meta.0.is_empty())", "new": "(context.meta.0.is_empty())", "run": "cargo test -p oracle --lib server::caller", "tests": ["server::caller::tests::a_call_over_mcp_is_logged_with_its_client_and_meta"]},
  {"break": "a read of an absent note is recorded", "file": "oracle/src/server.rs", "old": "        match found {\n            Some(note) => {\n                self.log_read(&caller, &req.path);\n", "new": "        self.log_read(&caller, &req.path);\n        match found {\n            Some(note) => {\n", "run": "cargo test -p oracle --lib server::caller", "tests": ["server::caller::tests::a_read_that_finds_no_note_is_not_logged"]},
  {"break": "the top score is not recorded", "file": "oracle/src/server/caller.rs", "old": "rerank_top_score: run.rerank_top_score,", "new": "rerank_top_score: None,", "run": "cargo test -p oracle --lib server::caller", "tests": ["server::caller::tests::a_reranked_run_logs_its_top_score_and_latency"]},
  {"break": "the append holds the index", "file": "oracle/src/server/caller.rs", "old": "        let paths: Vec<String> = run", "new": "        let _held = self.db.lock();\n        let paths: Vec<String> = run", "run": "cargo test -p oracle --lib server::caller", "tests": ["server::caller::tests::a_waiting_append_does_not_hold_the_index"]},
  {"break": "a new server has a log", "file": "oracle/src/server.rs", "old": "            serve_log: None,\n", "new": "            serve_log: ServeLog::from_config(&Default::default(), \"/nonexistent/serve-log.db\".into()).map(std::sync::Arc::new),\n", "run": "cargo test -p oracle --lib server::caller", "tests": ["server::caller::tests::an_eval_style_call_records_nothing"]},
  {"break": "--since ignores the clock", "file": "sb/src/cli/oracle.rs", "old": "borg::receipts::parse_since(raw, now)?", "new": "borg::receipts::parse_since(raw, now + chrono::Duration::days(1))?", "run": "cargo test -p sb --lib cli::oracle", "tests": ["cli::oracle::tests::since_resolves_to_an_instant_or_the_whole_log"]},
  {"break": "sb oracle call attaches no log", "file": "oracle/src/lib.rs", "old": ".with_serve_log(serve_log)", "new": ".with_serve_log(serve_log.filter(|_| false))", "run": "cargo test -p sb --test serve_log", "tests": ["a_cli_call_is_logged_as_cli_and_shown_by_log", "since_bounds_the_window_and_refuses_garbage", "gaps_never_lists_a_cli_search", "concurrent_processes_lose_no_rows"]},
  {"break": "only the process that creates the file can log", "file": "oracle/src/serve_log.rs", "old": "if e.kind() != std::io::ErrorKind::AlreadyExists", "new": "if e.kind() != std::io::ErrorKind::NotFound", "run": "cargo test -p sb --test serve_log", "tests": ["concurrent_processes_lose_no_rows"]},
  {"break": "the kill switch is ignored", "file": "oracle/src/serve_log.rs", "old": "if !config.enabled {", "new": "if false {", "run": "cargo test -p sb --test serve_log", "tests": ["the_kill_switch_writes_no_file_and_log_says_so"]}
]
```

## Phase 4: Release 1

### Design decisions
- The template's `serve-log:` block sets the two keys to their `ServeLogConfig` defaults: `config/templates/oracle.yml.example`. No key for a later phase is added.
- The durable docs say what "retrieval primitive" covers: `search`, `search_vector` and the graph's `neighbor_query`. `note_read` and the browse tools still return a tombstone: `oracle/AGENTS.md`, `vault/src/search/AGENTS.md`.
- Only the docs bullet of the phase was done here. `bump release` and `otto deploy` belong to the parent session.

### Deviations
- `sb/AGENTS.md` (`sb oracle log`) and `cortex/AGENTS.md` (the embed tick's delete) were updated too. The doc's Phase 4 list names neither.
- Release success criteria, all UNVERIFIED here, for the parent to check after the deploy:
  - `sb --version` on ripr prints the released version.
  - A live `knowledge_search` adds one row to `serve-log.db`.
  - The live count of embedding rows on tombstoned notes is 0.

### Tradeoffs
- The stratum tags, gain shares and miner labels get a short paragraph in root `CLAUDE.md` and no new text in `oracle/AGENTS.md`: Phases 1 and 2 already wrote them there.

### Open questions
- None.

### Tests proven to fail

```bite
[
  {"break": "the template carries a key serve-log refuses", "file": "config/templates/oracle.yml.example", "old": "  retention-days: 0     # 0 keeps", "new": "  retention: 0     # 0 keeps", "run": "cargo test -p sb --lib oracle_template", "tests": ["cli::bootstrap::tests::oracle_template_parses_as_typed_config"]}
]
```

## Phase 5: Grow the operator set and freeze the strata

Run by the main session on ripr, 2026-12-27, binary `sb v0.22.15`. `$P5` = `/media/saidler/4tb/claude-tmp/claude-1000/s/016336041387/scratchpad/phase5`.

### Design decisions
- The set grew from 247 to 342 queries. 471 were mined; 247 were already in the set, 84 had been dropped in October and stay dropped, 31 new ones are one word, and 14 new ones are personal or session-specific. The other 95 were appended with their `reads:` and `zero-hit:` labels.
- Stratum tags were written for `session`, `youtube` and `article`: the only types with 30 or more confirm queries. A tag on a smaller type could only ever print `insufficient`.
- Membership comes from the baseline run's own pool, not from the cache, which also holds October grades. The pool was read by re-running with `--emit-calibration` and every query marked for calibration, against the filled cache, with a `fabric` stub that always fails.
- The snapshot was taken after the live embed tick had removed the tombstone's vector.

### Deviations
- The baseline scores the 6 legacy targets and `configured`, because the harness always runs all 7. The pool is the union of the 7, and all 7 ran on today's retrieval, so no arm of Phases 6 to 9 shaped it.
- Labels were added to new queries only. An existing query gained a stratum tag and nothing else.

### Tradeoffs
- Paraphrases of one question were kept, as in October: each has its own id.

### Open questions
- None.

### Evidence

**Release 1, checked after the deploy**
- `sb --version` prints `sb v0.22.15`. Tag `v0.22.15`, CI green on `518a580`.
- A live search added one row: `cli`, 3 results, rerank ran, top score 4.99.
- Embedding rows on tombstoned notes: 1 before the first embed tick of the new binary, 0 after it.

**Snapshot**: 2026-12-27T13:10:49-08:00, sha256 `262f0531e8aed6e68e0d9011072dcba8d112e9cfd90f941e166749177e171d0d`, at `$P5/arm/sb/oracle/oracle.db`.

**Baseline**, 342 queries, exit 0, judge pin `Model: claude-sonnet-5`. `judgments: 7646 total, 0 from truncated bodies`. 2,049 new judge calls (cache 14,498 to 16,547).

```
mode                     nDCG@K   Recall@K      MRR   n(ndcg/rec/mrr)    p50 ms    p95 ms   rerank
----------------------------------------------------------------------------------------------------
bm25                     0.2136     0.1970   0.3354    296/247/247         0.8       2.3   -
vector                   0.6003     0.6657   0.7116    296/247/247        49.5      55.7   -
hybrid                   0.6194     0.6927   0.7165    296/247/247        49.2      56.8   -
graph                    0.3481     0.4915   0.3572    296/247/247       420.7     506.7   -
graph-hybrid             0.4406     0.5272   0.5292    296/247/247       421.6     505.4   -
graph-hybrid (no fact)   0.4406     0.5272   0.5292    296/247/247       474.6     583.0   -
configured               0.7507     0.8084   0.8350    296/247/247       414.4     796.5   ran 342/342
```

```
gain share by note type (each row sums to that mode's nDCG@K)
mode                      all  article    book    code   daily  digest  entity  github   image    link  meeting     moc    note     pdf  research  review  session  social  system  untyped   video   vocab  youtube
bm25                   0.2136   0.0446       -       -       -  0.0037  0.0068  0.0084       -       -   0.0022       -  0.0046       -    0.0085  0.0000   0.0348  0.0052       -        -       -       -   0.0948
vector                 0.6003   0.1349  0.0000  0.0002  0.0000  0.0029  0.0054  0.0136  0.0000  0.0000   0.0089  0.0000  0.0158  0.0000    0.0148       -   0.0954  0.0069  0.0000        -       -  0.0000   0.3015
hybrid                 0.6194   0.1395  0.0000  0.0002  0.0000  0.0043  0.0069  0.0143  0.0000       -   0.0087  0.0000  0.0165  0.0000    0.0157  0.0000   0.1012  0.0064       -        -       -  0.0000   0.3055
graph                  0.3481   0.0737  0.0000  0.0002       -  0.0019  0.0125  0.0075       -       -   0.0056       -  0.0096  0.0000    0.0090  0.0000   0.0539  0.0038       -   0.0001       -       -   0.1704
graph-hybrid           0.4406   0.0994  0.0000  0.0002       -  0.0023  0.0120  0.0113       -       -   0.0064       -  0.0109  0.0000    0.0124  0.0000   0.0649  0.0055       -   0.0001       -       -   0.2150
graph-hybrid (no fact) 0.4406   0.0994  0.0000  0.0002       -  0.0023  0.0120  0.0113       -       -   0.0064       -  0.0109  0.0000    0.0124  0.0000   0.0649  0.0055       -   0.0001       -       -   0.2150
configured             0.7507   0.1366       -  0.0002  0.0000  0.0070  0.0159  0.0191       -       -   0.0097  0.0000  0.0129  0.0000    0.0120       -   0.1648  0.0107  0.0000        -  0.0002  0.0000   0.3616
```

- `read-after pairs: 12, judge grades 4/9 (44.4%) at 2 or higher, 3 not pooled`.

**Frozen strata**, queries whose baseline pool holds a note of the type graded 2 or higher:

| type | queries | tune | confirm | tagged |
|---|---|---|---|---|
| youtube | 181 | 94 | 87 | yes |
| article | 104 | 49 | 55 | yes |
| session | 81 | 40 | 41 | yes |
| github | 35 | 19 | 16 | no |
| entity | 30 | 16 | 14 | no |

- The session stratum clears the floor of 30 on confirm.

**Vault set**: ids, 247 unchanged and in order, 95 added, 0 removed. `sb oracle eval --queries <vault set>` exits 0 with 0 pooled notes unjudged, 0 new judge calls, and every score equal to the baseline's. `configured` nDCG@10 by stratum: article 0.7879, session 0.7983, youtube 0.7949.

### Tests proven to fail

Documentation only. No test was added.

## Phase 6: Rerank extra candidates, graph source

### Selection rule, written before the sweep
- Eight arms, each against today's defaults on the tune queries only: `substitute | additive`, `n` 5 and 10, `wikilink | wikilink + semantic`.
- The pick is the arm with the highest tune delta of nDCG@10 on `configured`. CIs, strata, other targets and tune latency do not enter the pick.
- Arms equal to four decimals: `substitute` before `additive`, then the smaller `n`, then `wikilink` alone.
- The pick goes to confirm even if its tune delta is zero or negative, so the phase has a verdict. No other arm is read on confirm.

### Design decisions
- The seam is `oracle/src/server/pipeline/extra.rs`. `extra_candidates` asks each enabled source for a ranked proposal and a mode. `RerankInput::plan` is pure: it takes the fused list and the proposals, and returns what rerank scores and what follows it. The second source needs one more block in `extra_candidates` and its own config struct.
- Substitutes take unused slots of `input-k` first, then displace the last fused ranks. With a full head this is exactly the doc's rule. With a short head (a filtered query) nothing is displaced while there is room.
- Substitutes are capped at `input-k` in total, so the pair count cannot grow however large `n` is.
- A proposed note that sits in the fused tail (possible when `limit` is above `input-k`) moves into the rerank input. It is not repeated in the tail.
- The graph source uses the `ppr-*` and `min-edge-weight` keys of `retrieval.methods.graph`, whether or not that method is on: `oracle/src/config.rs:GraphExtra`.
- `ppr_graph_paths` takes a maximum and stops there. Without it, every note PPR scored is read from SQLite to keep 5 or 10.
- Sources run after the latch check and the model load, so a latched-off process pays nothing for them.
- `extra` is a closed config block. `extra.bm25` fails the load until its source exists.

### Deviations
- The doc puts the seam in `rerank_within_budget`. That function has no filters and no server, so the sources are asked one level up, in `maybe_rerank`, and passed in as `extras`. Same effect.
- An over-budget query has already paid for its PPR when the probe rejects it. The pair count the probe projects includes the extras.
- `OracleMcpServer` has a second test seam, `with_reranker`, like `with_query_embedder`. Without it no test can run extras through the whole pipeline.

### Tradeoffs
- The sweep judged through a scratch `fabric` wrapper that answers an identical prompt once and forwards everything else to the real `fabric`, vs grading a union first. Eight arms ran four at a time and no grade was bought twice.
- The confirm run used the whole 342-query set vs the confirm half only: it also repeats the tune row, which matches the sweep to four decimals.

### Open questions
- None.

### Evidence

Arms ran on copies of the Phase 5 snapshot (sha256 `262f0531...171d0d`) and its cache, `latency-budget-ms: 60000` in both arms, a release build of this phase's code. Judge pin read right before every run: `Model: claude-sonnet-5`. `$P6` = `/media/saidler/4tb/claude-tmp/claude-1000/s/016336041387/scratchpad/phase6`.

**Tune sweep**, `configured`, 191 tune queries, a scratch file with no confirm query. Every arm exited 0 with 0 unjudged, 0 WARN or ERROR lines, and rerank ran 191/191 on both sides. The last three columns are the tune delta per stratum.

| mode | n | edge kinds | nDCG A | nDCG B | delta | 95% CI | paired n | MDD | article | session | youtube |
|---|---|---|---|---|---|---|---|---|---|---|---|
| substitute | 5 | wikilink | 0.8238 | 0.8260 | +0.0022 | [-0.0077, +0.0118] | 161 | 0.0139 | -0.0002 | -0.0021 | +0.0001 |
| substitute | 5 | wikilink + semantic | 0.8182 | 0.8235 | +0.0053 | [-0.0066, +0.0184] | 161 | 0.0178 | +0.0095 | +0.0036 | +0.0000 |
| substitute | 10 | wikilink | 0.8170 | 0.8202 | +0.0031 | [-0.0094, +0.0151] | 161 | 0.0177 | -0.0034 | -0.0058 | +0.0027 |
| substitute | 10 | wikilink + semantic | 0.8083 | 0.8201 | +0.0118 | [-0.0028, +0.0273] | 161 | 0.0215 | +0.0106 | +0.0083 | +0.0065 |
| additive | 5 | wikilink | 0.8393 | 0.8409 | +0.0016 | [-0.0035, +0.0072] | 159 | 0.0077 | +0.0009 | -0.0000 | +0.0060 |
| additive | 5 | wikilink + semantic | 0.8276 | 0.8312 | +0.0036 | [-0.0057, +0.0145] | 160 | 0.0149 | +0.0104 | -0.0006 | +0.0057 |
| additive | 10 | wikilink | 0.8364 | 0.8347 | -0.0016 | [-0.0086, +0.0054] | 159 | 0.0101 | -0.0031 | -0.0037 | +0.0052 |
| additive | 10 | wikilink + semantic | 0.8210 | 0.8305 | +0.0095 | [-0.0014, +0.0220] | 160 | 0.0169 | +0.0156 | +0.0144 | +0.0116 |

- nDCG A differs between rows because each pair is scored on its own pool.
- Latency is not listed: four arms shared the host, so it means nothing.
- Pick by the rule above: `substitute`, `n: 10`, `wikilink + semantic`, +0.0118. The next best is `additive`, `n: 10`, same edges, at +0.0095. Adding `semantic` beat `wikilink` alone in all four pairs.

**Confirm run** of the pick, 342 queries, `--latency-budget-ms 1500`, alone on the host, 14:49:06 to 15:12:36 PST, exit 0. `judgments: 8051 total, 0 from truncated bodies`, 0 unjudged. `configured rerank: arm A ran 342/342, arm B ran 342/342`.

```
target                 split     nDCG A  nDCG B    delta              95% CI    n          MDD     p95 A     p95 B   verdict
configured             tune      0.8083  0.8201  +0.0118  [-0.0028, +0.0273]  161       0.0215     793.5     898.5   hold
configured             confirm   0.8093  0.8194  +0.0102  [-0.0050, +0.0249]  133       0.0212     785.2     879.0   hold
configured             tune      0.8582  0.8688  +0.0106  [-0.0050, +0.0267]   49       0.0225     799.5     921.8   hold   stratum article
configured             confirm   0.8441  0.8498  +0.0057  [-0.0143, +0.0245]   55       0.0281     779.3     900.8   hold   stratum article
configured             tune      0.8641  0.8725  +0.0083  [-0.0270, +0.0409]   40       0.0485     843.7     893.7   hold   stratum session
configured             confirm   0.8313  0.8373  +0.0060  [-0.0215, +0.0304]   41       0.0377     789.0     861.2   hold   stratum session
configured             tune      0.8647  0.8711  +0.0065  [-0.0083, +0.0214]   94       0.0214     801.1     921.8   hold   stratum youtube
configured             confirm   0.8373  0.8438  +0.0066  [-0.0090, +0.0219]   87       0.0223     779.3     886.4   hold   stratum youtube
```

- **Verdict: `hold`.** Confirm delta +0.0102, 95% CI [-0.0050, +0.0249], n 133, p95 879.0 ms against 1500 ms. The CI lower bound is not above 0. The default stays off.
- The other six targets have a delta of exactly 0 on both splits. They do not read this config.
- The pick is `substitute` and does not ship, so the live-budget run for `additive` was not needed.
- p95 rose 94 ms on confirm (785.2 to 879.0) at the same pair count, which is the cost of PPR plus noise. Another job on the host pushed the load average from about 6 to a peak of 43 (64 cores) for some minutes while arm B ran, so arm B's p95 is if anything too high.
- The confirm split decides five verdicts in this doc, so the chance of one false `ship` is higher than for one test.

**Judge calls**: 398 new, 265 in the sweep and 133 in the confirm run. Default-judge rows went from 16,547 to 16,945. The grown cache, where Phase 7 starts, is `$P6/eval-cache-final.db` (43,309 rows over all judges).

**Live state**: no live index, config, vault file or daemon was changed. The query set's sha256 is the same before and after.

### Tests proven to fail

```bite
[
  {"break": "an off source still proposes", "file": "oracle/src/server/pipeline/extra.rs", "old": "if graph.enabled && !head.is_empty() {", "new": "if !head.is_empty() {", "run": "cargo test -p oracle --lib pipeline::tests::extra", "tests": ["server::pipeline::tests::extra::rankings_are_bit_identical_with_every_source_off", "server::pipeline::tests::extra::a_graph_only_note_reaches_the_top_10_at_fused_graph_weight_zero"]},
  {"break": "the graph source never proposes", "file": "oracle/src/server/pipeline/extra.rs", "old": "if graph.enabled && !head.is_empty() {", "new": "if graph.enabled && head.is_empty() {", "run": "cargo test -p oracle --lib pipeline::tests::extra", "tests": ["server::pipeline::tests::extra::a_graph_only_note_reaches_the_top_10_at_fused_graph_weight_zero", "server::pipeline::tests::extra::substitute_keeps_the_pair_count_and_additive_grows_it", "server::pipeline::tests::extra::the_callers_filters_and_the_tombstone_rule_apply_to_extras", "server::pipeline::tests::extra::the_graph_source_proposes_its_best_n_over_its_own_edge_kinds"]},
  {"break": "substitutes displace nothing", "file": "oracle/src/server/pipeline/extra.rs", "old": "head.len().min(input_k - substituted)", "new": "head.len()", "run": "cargo test -p oracle --lib pipeline::tests::extra", "tests": ["server::pipeline::tests::extra::substitute_keeps_the_pair_count_and_additive_grows_it", "server::pipeline::tests::extra::displaced_notes_follow_the_reranked_list_in_fused_order", "server::pipeline::tests::extra::a_later_source_follows_the_earlier_and_adds_no_duplicate", "server::pipeline::tests::extra::substitutes_fill_free_slots_first_and_never_exceed_input_k"]},
  {"break": "the displaced notes and the tail are lost", "file": "oracle/src/server/pipeline.rs", "old": ".chain(input.rest)", "new": ".chain(Vec::<String>::new())", "run": "cargo test -p oracle --lib pipeline::tests", "tests": ["server::pipeline::tests::extra::displaced_notes_follow_the_reranked_list_in_fused_order", "server::pipeline::tests::extra::rankings_are_bit_identical_with_every_source_off", "server::pipeline::tests::rerank_reorders_head_preserves_tail"]},
  {"break": "an over-budget query returns the extras", "file": "oracle/src/server/pipeline.rs", "old": "RerankOutcome::OverBudget(fused_paths)", "new": "RerankOutcome::OverBudget(input.scored)", "run": "cargo test -p oracle --lib pipeline::tests::extra", "tests": ["server::pipeline::tests::extra::a_list_that_is_not_reranked_holds_no_extras"]},
  {"break": "a failed probe returns the extras", "file": "oracle/src/server/pipeline.rs", "old": "RerankOutcome::Disable(fused_paths)", "new": "RerankOutcome::Disable(input.scored)", "run": "cargo test -p oracle --lib pipeline::tests::extra", "tests": ["server::pipeline::tests::extra::a_list_that_is_not_reranked_holds_no_extras"]},
  {"break": "extras ignore the caller's filters", "file": "oracle/src/server/pipeline.rs", "old": "self.extra_candidates(db, cfg, &fused_paths, tags, tags_all, note_type, status)", "new": "self.extra_candidates(db, cfg, &fused_paths, tags.filter(|_| false), tags_all, note_type.filter(|_| false), status.filter(|_| false))", "run": "cargo test -p oracle --lib pipeline::tests::extra", "tests": ["server::pipeline::tests::extra::the_callers_filters_and_the_tombstone_rule_apply_to_extras"]},
  {"break": "graph edges reach tombstones", "file": "vault/src/search/graph.rs", "old": "CASE WHEN src = ?1 THEN dst ELSE src END NOT IN", "new": "'' NOT IN", "run": "cargo test -p oracle --lib pipeline::tests::extra", "tests": ["server::pipeline::tests::extra::the_callers_filters_and_the_tombstone_rule_apply_to_extras"]},
  {"break": "the source ignores its edge kinds", "file": "oracle/src/server/pipeline/extra.rs", "old": "Some(&graph.edge_kinds)", "new": "None", "run": "cargo test -p oracle --lib pipeline::tests::extra", "tests": ["server::pipeline::tests::extra::the_graph_source_proposes_its_best_n_over_its_own_edge_kinds"]},
  {"break": "the source proposes one too many", "file": "oracle/src/server/pipeline.rs", "old": "if graph_paths.len() == max {", "new": "if graph_paths.len() > max {", "run": "cargo test -p oracle --lib pipeline::tests::extra", "tests": ["server::pipeline::tests::extra::the_graph_source_proposes_its_best_n_over_its_own_edge_kinds"]},
  {"break": "a promoted tail note appears twice", "file": "oracle/src/server/pipeline/extra.rs", "old": "!claimed.contains(p.as_str())", "new": "!p.is_empty()", "run": "cargo test -p oracle --lib pipeline::tests::extra", "tests": ["server::pipeline::tests::extra::a_later_source_follows_the_earlier_and_adds_no_duplicate"]},
  {"break": "the graph source is on by default", "file": "oracle/src/config.rs", "old": "            enabled: false,\n            n: 10,", "new": "            enabled: true,\n            n: 10,", "run": "cargo test -p oracle --lib config::tests::rerank_extra", "tests": ["config::tests::rerank_extra_graph_defaults_off_and_parses"]},
  {"break": "an unknown key of the source is accepted", "file": "oracle/src/config.rs", "old": "default, deny_unknown_fields)]\npub struct GraphExtra", "new": "default)]\npub struct GraphExtra", "run": "cargo test -p oracle --lib config::tests::rerank_extra", "tests": ["config::tests::rerank_extra_graph_defaults_off_and_parses"]}
]
```

## Phase 7: Session lane

### Arms and rules, written before any run
- **7a**: Phase 5's index against the same index plus session claim rows. One arm, no tuning.
- **7b**: today's defaults against `extra.bm25: {enabled: true, n: 10, mode: substitute, note-types: [session]}`, the doc's default setting. One arm. The doc gives no 7b grid, so there is no sweep, and the tune rows are reported but pick nothing.
- Both decide on the session-stratum confirm row of `configured`: at least 30 paired queries, CI lower bound above 0, p95 within 1500 ms. The guard is the all-query confirm CI lower bound above -0.02.
- 7b's arm A holds the session claim rows only if 7a ships.

### Design decisions
- A caller's `type` filter narrows `note-types`, and a type outside the list gets no proposals: `oracle/src/server/pipeline/extra.rs:proposable_types`. An empty `note-types` is every type, as an empty `edge-kinds` is every kind.
- **Two sources, two modes**: this is allowed, not an error. Each source keeps its own `mode`, graph notes take the earlier slots, and only the additive notes raise the pair count. All four combinations are tested through the whole pipeline.
- The source searches past the head: it asks for `n` plus the head's length, then drops the head. A head full of keyword matches cannot use up the slots.
- `note-types` parses into `NoteType`, so a misspelled type fails the load.
- Several types share one BM25 ranking: `vault/src/search/query.rs:search_types`. `search` is the one-type case of it, with the same SQL as before.
- The source uses the caller's own words, not the query-transform variants, as rerank does.
- A blank query proposes nothing. FTS5 rejects an empty expression, and an optional source must not fail a search that works without it.

### Deviations
- `embed.claim-types`, the stale-target predicate and the claim extension of `remove_out_of_scope_embeddings` were not built. 7a did not ship, and the doc says to build nothing then.
- `extra_candidates` takes the query text as well. Phase 6's source needed only the head.

### Tradeoffs
- One `bm25` arm at the doc's default vs a sweep: the doc gives no grid, and a sweep added now would not be pre-registered.

### Open questions
- `bm25_paths` joins the words of a query with AND, so the source had a session note to propose on at most 14 of the 41 confirm session queries. The 7b delta is positive and its CI lower bound is just under 0. A source that joins them with OR would reach more queries. That is a different arm, and it was not measured.

### Verdicts

| arm | row | nDCG A | nDCG B | delta | 95% CI | n | MDD | p95 A | p95 B | verdict |
|---|---|---|---|---|---|---|---|---|---|---|
| 7a | **session confirm** (decides) | 0.8303 | 0.8320 | +0.0017 | [-0.0257, +0.0267] | 41 | 0.0380 | 803.6 | 760.8 | **hold** |
| 7a | all confirm (guard) | 0.8318 | 0.8281 | -0.0038 | [-0.0145, +0.0064] | 133 | 0.0150 | 800.9 | 776.4 | guard passes |
| 7a | session tune | 0.8545 | 0.8637 | +0.0091 | [-0.0083, +0.0287] | 40 | 0.0266 | 805.0 | 784.4 | |
| 7a | all tune | 0.8186 | 0.8252 | +0.0066 | [-0.0061, +0.0192] | 161 | 0.0180 | 797.9 | 784.6 | |
| 7b | **session confirm** (decides) | 0.8280 | 0.8385 | +0.0105 | [-0.0017, +0.0278] | 41 | 0.0220 | 793.6 | 768.1 | **hold** |
| 7b | all confirm (guard) | 0.8274 | 0.8382 | +0.0108 | [-0.0000, +0.0287] | 134 | 0.0219 | 784.0 | 775.3 | guard passes |
| 7b | session tune | 0.8993 | 0.9052 | +0.0059 | [+0.0000, +0.0139] | 40 | 0.0099 | 800.0 | 812.9 | |
| 7b | all tune | 0.8475 | 0.8489 | +0.0015 | [-0.0000, +0.0035] | 159 | 0.0025 | 795.0 | 807.1 | |

- Both are `hold`: neither session confirm CI lower bound is above 0. Both clear the floor of 30, the -0.02 guard and the 1500 ms budget. No default changes, and Phase 8's arm A is still today's defaults.
- nDCG A differs between the arms because each pair is scored on its own pool.
- The confirm split decides five verdicts in this doc, so the chance of one false `ship` is higher than for one test.

### Evidence

Both arms ran on copies of the Phase 5 snapshot (sha256 `262f0531...171d0d`), 342 queries, `latency-budget-ms: 60000` in both arms, `--latency-budget-ms 1500`, one at a time. Judge pin read right before each run: `Model: claude-sonnet-5`. Each exited 0 with 0 pooled notes unjudged, 0 WARN or ERROR lines, and rerank ran 342/342 on both sides. `$P7` = `/media/saidler/4tb/claude-tmp/claude-1000/s/016336041387/scratchpad/phase7`.

**7a, session claims**
- 15:17:59 PST, Phase 6's binary. Claims embedded on arm B by Phase 0's procedure: `scanned=3224 embedded=3749 skipped_empty=0 failed=0`. The 2,506 non-session claim rows were deleted. Census after: `claim|2|1243|732`, `summary|1|5414|5414`, `transcript-chunk|2|31363|2298`.
- `judgments: 8252 total, 0 from truncated bodies`. 199 new judge calls.
- Claims moved the raw `vector` target more on the session stratum (tune +0.0480, confirm +0.0216, both `hold`) than they moved `configured`, which reranks.
- The article stratum fell on confirm: -0.0138, 95% CI [-0.0295, -0.0016], n 55. It decides nothing here, but it is a cost of the arm.
- Compiles for 7b started only after retrieval had finished and judging had begun, so no latency above overlaps one.

**7b, bm25 source**
- 15:42:03 to 16:03:34 PST, a release build of this phase's code, arm A on today's defaults.
- `judgments: 7657 total, 0 from truncated bodies`. 9 new judge calls.
- Queries whose words all match at least one session note: 26 of 151 on confirm (14 of 41 in the session stratum), 19 of 191 on tune (9 of 40). The arm cannot change any other query.
- The other six targets have a delta of exactly 0 on both splits. They do not read this config.

**Judge calls**: 208 new, 199 in 7a and 9 in 7b. The grown cache, where Phase 8 starts, is `$P7/eval-cache-final.db`.

**Live state**: no live index, config, vault file or daemon was changed. The query set's sha256 is the same before and after.

### Tests proven to fail

```bite
[
  {"break": "an off bm25 source still proposes", "file": "oracle/src/server/pipeline/extra.rs", "old": "if bm25.enabled\n", "new": "if true\n", "run": "cargo test -p oracle --lib pipeline::tests::extra", "tests": ["server::pipeline::tests::extra::rankings_are_bit_identical_with_every_source_off"]},
  {"break": "the bm25 source never proposes", "file": "oracle/src/server/pipeline/extra.rs", "old": "if bm25.enabled\n", "new": "if false\n", "run": "cargo test -p oracle --lib pipeline::tests::extra", "tests": ["server::pipeline::tests::extra::a_session_note_outside_the_vector_head_reaches_the_rerank_input", "server::pipeline::tests::extra::two_sources_with_different_modes_each_keep_their_own", "server::pipeline::tests::extra::the_bm25_source_proposes_its_best_n_the_head_lacks", "server::pipeline::tests::extra::the_callers_filters_and_the_tombstone_rule_apply_to_bm25_extras"]},
  {"break": "the bm25 source ignores its note types", "file": "oracle/src/server/pipeline/extra.rs", "old": "proposable_types(&bm25.note_types, note_type)", "new": "proposable_types(&[], note_type)", "run": "cargo test -p oracle --lib pipeline::tests::extra", "tests": ["server::pipeline::tests::extra::a_session_note_outside_the_vector_head_reaches_the_rerank_input", "server::pipeline::tests::extra::the_bm25_source_proposes_its_best_n_the_head_lacks"]},
  {"break": "head notes use up the bm25 slots", "file": "oracle/src/server/pipeline/extra.rs", "old": "bm25.n.saturating_add(head.len() as u32)", "new": "bm25.n", "run": "cargo test -p oracle --lib pipeline::tests::extra", "tests": ["server::pipeline::tests::extra::the_bm25_source_proposes_its_best_n_the_head_lacks"]},
  {"break": "the bm25 source proposes head notes", "file": "oracle/src/server/pipeline/extra.rs", "old": "paths.retain(|p| !head.contains(p));", "new": "", "run": "cargo test -p oracle --lib pipeline::tests::extra", "tests": ["server::pipeline::tests::extra::the_bm25_source_proposes_its_best_n_the_head_lacks"]},
  {"break": "the bm25 source takes the graph source's mode", "file": "oracle/src/server/pipeline/extra.rs", "old": "mode: bm25.mode }", "new": "mode: graph.mode }", "run": "cargo test -p oracle --lib pipeline::tests::extra", "tests": ["server::pipeline::tests::extra::two_sources_with_different_modes_each_keep_their_own"]},
  {"break": "bm25 extras ignore the caller's filters", "file": "oracle/src/server/pipeline/extra.rs", "old": "self.bm25_paths(db, query, tags, tags_all, &note_types, status, depth)", "new": "self.bm25_paths(db, query, tags.filter(|_| false), tags_all, &note_types, status.filter(|_| false), depth)", "run": "cargo test -p oracle --lib pipeline::tests::extra", "tests": ["server::pipeline::tests::extra::the_callers_filters_and_the_tombstone_rule_apply_to_bm25_extras"]},
  {"break": "bm25 reaches tombstones", "file": "vault/src/search/query.rs", "old": ".and_not_tombstone(\"n.path\")", "new": "", "run": "cargo test -p oracle --lib pipeline::tests::extra", "tests": ["server::pipeline::tests::extra::the_callers_filters_and_the_tombstone_rule_apply_to_bm25_extras"]},
  {"break": "a blank query reaches fts5", "file": "oracle/src/server/pipeline/extra.rs", "old": "&& !query.trim().is_empty()", "new": "&& query.len() < usize::MAX", "run": "cargo test -p oracle --lib pipeline::tests::extra", "tests": ["server::pipeline::tests::extra::the_bm25_source_proposes_its_best_n_the_head_lacks"]},
  {"break": "the bm25 source is on by default", "file": "oracle/src/config.rs", "old": "enabled: false,\n            n: 10,\n            mode: ExtraMode::Substitute,\n            note_types", "new": "enabled: true,\n            n: 10,\n            mode: ExtraMode::Substitute,\n            note_types", "run": "cargo test -p oracle --lib config::tests::rerank_extra", "tests": ["config::tests::rerank_extra_bm25_defaults_off_and_parses"]},
  {"break": "an unknown key of the bm25 source is accepted", "file": "oracle/src/config.rs", "old": "default, deny_unknown_fields)]\npub struct Bm25Extra", "new": "default)]\npub struct Bm25Extra", "run": "cargo test -p oracle --lib config::tests::rerank_extra", "tests": ["config::tests::rerank_extra_bm25_defaults_off_and_parses"]},
  {"break": "a type list leaves its own types out", "file": "vault/src/search/filter.rs", "old": " AND {column} IN ({list})", "new": " AND {column} NOT IN ({list})", "run": "cargo test -p vault --features search --lib search::", "tests": ["search::filter::tests::and_in_matches_any_value_and_an_empty_list_is_no_filter", "search::tests::filters::search_types_takes_any_of_the_types_and_an_empty_list_is_every_type"]}
]
```

## Phase 8: Chunk-aware metric and matched-chunk rerank

### Arm and rule, written before any run
- One arm: today's defaults (`rerank.text: summary`) against `rerank.text: matched`. No sweep. The tune rows are reported but pick nothing.
- **Primary**: chunk-aware nDCG@10, all-query confirm row of `configured`. `ship` iff the 95% CI lower bound is above 0 and arm B's p95 is within 1500 ms.
- **Guard**: summary-and-claims nDCG@10, all-query confirm row of `configured`. Its 95% CI lower bound must be above -0.02.
- Both rows come from one `--metric chunk-aware` run, so from one retrieval. A failed primary or a failed guard is `hold`.
- Stratum rows are reported and decide nothing.
- Spend gate: the new judge calls are counted before any chunk is judged. Above 25,000 the run does not start.
- **Windows with no grade**, added after three failed runs and before any delta, CI or p95 was seen: a window gets at most 3 tries, and the first reply `parse_score` accepts is its grade. If windows still have none, the arm is scored twice on scratch cache copies, once with those windows at 0 and once at 3. The verdict is `ship` only if both runs say `ship`, otherwise `hold`, and both are reported. The harness itself still fails on a missing grade.

### Design decisions
- The chunk-aware table covers `configured` only and follows the ndcg tables, which do not change: `oracle/src/eval.rs:chunk_aware`. No decision reads the legacy targets on it, and grading their pools costs judge calls.
- A pair at grade 3 buys no more windows, because none can raise its maximum: `oracle/src/eval/chunk.rs:raise`.
- Windows are cached under a `chunks:` prefix, so they cannot share a key with a note text.
- Windows are judged on 16 threads. Each grade is cached as it arrives, so a rerun asks only for what is missing.
- `search_vector` breaks an exact distance tie by kind, then by the lower chunk index, so the winning row is deterministic.
- With several query variants, the closest row over all of them is the note's winner: `oracle/src/server/pipeline.rs:chunk_winners`.
- A chunk row replaced between the vector scan and the text read is a WARN, and that note is scored on its summary.

### Deviations
- **`parse_score` is strict now** (`oracle/src/eval/judge.rs`). It took the first integer anywhere in a reply and clamped it to 3, so prose with a year in it became grade 3. It now takes only a line that is one integer from 0 to 3, and two such lines that disagree are an error. Two tests that pinned the old behavior are inverted: `parse_score_reads_first_integer_amid_prose` and `parse_score_clamps_out_of_range`.
- **The scratch retry wrapper was wrong for two runs.** It took only a bare digit, while `parse_score` also takes a digit on its own line after a comment. Of 167 windows it retried in the last of them, at least 141 had already returned a usable grade. Every window of the affected notes was then deleted and judged again through a wrapper that lets `parse_score` decide.
- `--metric chunk-aware` is refused without an arm B, as `--latency-budget-ms` is.

### Tradeoffs
- Chunks packed into 8,000-character windows vs one call per chunk: far fewer calls, but a window is judged as a whole.
- Re-judging whole notes vs only the bad windows: more calls, but no window is picked by its grade.

### Open questions
- The two metrics disagree on this arm. Matched-chunk text ranks notes whose transcript answers the query higher, and notes whose summary answers it lower. The primary misses by 0.0002 on confirm and the guard fails clearly. A variant that scores both texts was not measured.

### Verdict

**`hold`**, in both bound runs. The default stays `summary`, and Phase 9's arm A is still today's defaults.

| row | fill | nDCG A | nDCG B | delta | 95% CI | n | p95 A | p95 B | result |
|---|---|---|---|---|---|---|---|---|---|
| **chunk-aware confirm** (primary) | 0 | 0.7802 | 0.8056 | +0.0254 | [-0.0002, +0.0504] | 136 | 818.1 | 838.8 | **hold** |
| **chunk-aware confirm** (primary) | 3 | 0.7802 | 0.8056 | +0.0254 | [-0.0002, +0.0504] | 136 | 781.6 | 833.4 | **hold** |
| ndcg confirm (guard) | either | 0.8003 | 0.7820 | -0.0183 | [-0.0453, +0.0085] | 133 | as above | as above | **guard fails** |
| chunk-aware tune | 0 | 0.7621 | 0.7777 | +0.0156 | [-0.0089, +0.0405] | 174 | 820.7 | 849.4 | |
| chunk-aware tune | 3 | 0.7551 | 0.7761 | +0.0210 | [-0.0062, +0.0488] | 175 | 810.5 | 848.4 | |
| ndcg tune | either | 0.8099 | 0.7662 | -0.0437 | [-0.0688, -0.0185] | 159 | as above | as above | |

- The primary CI lower bound is not above 0. The guard's is -0.0453, under the -0.02 margin. The guard reads no chunk window, so the missing grades cannot change it.
- On tune the arm is worse on note-text nDCG, with the whole CI under 0.
- p95 is within 1500 ms and did not decide the verdict.
- Three strata read `ship` on the chunk-aware confirm rows below. They decide nothing in this phase, and none of them is positive with a CI above 0 on tune.
- The confirm split decides five verdicts in this doc, so the chance of one false `ship` is higher than for one test.

### Evidence

Both bound runs used copies of the Phase 5 snapshot (sha256 `262f0531...171d0d`), 342 queries, `latency-budget-ms: 60000` in both arms, `--latency-budget-ms 1500`, one at a time. Judge pin read right before every run: `Model: claude-sonnet-5`. Each exited 0 with 0 unjudged and 0 WARN or ERROR lines. `configured rerank: arm A ran 342/342, arm B ran 342/342`. `judgments: 8315 total, 0 from truncated bodies`. `4456 pooled pairs, 2863 graded on their chunks, 717 raised by them` (720 at fill 3).

Fill 0, ndcg rows, then chunk-aware rows:

```
target                 split     nDCG A  nDCG B    delta              95% CI    n          MDD     p95 A     p95 B   verdict
configured             tune      0.8099  0.7662  -0.0437  [-0.0688, -0.0185]  159       0.0359     820.7     849.4   hold
configured             confirm   0.8003  0.7820  -0.0183  [-0.0453, +0.0085]  133       0.0385     818.1     838.8   hold
configured             tune      0.8492  0.7915  -0.0577  [-0.0952, -0.0222]   49       0.0519     787.6     832.3   hold   stratum article
configured             confirm   0.8274  0.8150  -0.0123  [-0.0471, +0.0197]   55       0.0485     783.1     843.8   hold   stratum article
configured             tune      0.8781  0.8351  -0.0430  [-0.0839, -0.0083]   40       0.0555     793.6     824.9   hold   stratum session
configured             confirm   0.8223  0.8076  -0.0147  [-0.0462, +0.0163]   41       0.0447     838.3     832.3   hold   stratum session
configured             tune      0.8538  0.8143  -0.0395  [-0.0665, -0.0134]   94       0.0384     797.3     850.8   hold   stratum youtube
configured             confirm   0.8119  0.8108  -0.0012  [-0.0351, +0.0346]   87       0.0495     783.1     838.8   hold   stratum youtube

configured             tune      0.7621  0.7777  +0.0156  [-0.0089, +0.0405]  174       0.0359     820.7     849.4   hold
configured             confirm   0.7802  0.8056  +0.0254  [-0.0002, +0.0504]  136       0.0361     818.1     838.8   hold
configured             tune      0.8406  0.8374  -0.0032  [-0.0411, +0.0344]   49       0.0539     787.6     832.3   hold   stratum article
configured             confirm   0.8220  0.8574  +0.0355  [+0.0013, +0.0684]   55       0.0484     783.1     843.8   ship   stratum article
configured             tune      0.8426  0.8397  -0.0029  [-0.0379, +0.0299]   40       0.0495     793.6     824.9   hold   stratum session
configured             confirm   0.7897  0.8464  +0.0568  [+0.0163, +0.0989]   41       0.0598     838.3     832.3   ship   stratum session
configured             tune      0.8467  0.8565  +0.0098  [-0.0160, +0.0359]   94       0.0376     797.3     850.8   hold   stratum youtube
configured             confirm   0.8013  0.8430  +0.0417  [+0.0147, +0.0713]   87       0.0405     783.1     838.8   ship   stratum youtube
```

Fill 3, chunk-aware rows. Its ndcg rows are the same as above but for latency:

```
target                 split     nDCG A  nDCG B    delta              95% CI    n          MDD     p95 A     p95 B   verdict
configured             tune      0.7551  0.7761  +0.0210  [-0.0062, +0.0488]  175       0.0394     810.5     848.4   hold
configured             confirm   0.7802  0.8056  +0.0254  [-0.0002, +0.0504]  136       0.0361     781.6     833.4   hold
configured             tune      0.8406  0.8374  -0.0032  [-0.0411, +0.0344]   49       0.0539     761.9     826.9   hold   stratum article
configured             confirm   0.8220  0.8574  +0.0355  [+0.0013, +0.0684]   55       0.0484     781.6     820.6   ship   stratum article
configured             tune      0.8426  0.8397  -0.0029  [-0.0379, +0.0299]   40       0.0495     794.2     825.1   hold   stratum session
configured             confirm   0.7897  0.8464  +0.0568  [+0.0163, +0.0989]   41       0.0598     754.4     827.8   ship   stratum session
configured             tune      0.8467  0.8565  +0.0098  [-0.0160, +0.0359]   94       0.0376     837.0     865.0   hold   stratum youtube
configured             confirm   0.8013  0.8430  +0.0417  [+0.0147, +0.0713]   87       0.0405     770.0     832.1   ship   stratum youtube
```

**Load.** Another job on the host compiled during both runs. One-minute load average (64 cores), min / median / max: 6.4 / 12.2 / 19.2 at fill 0, and 6.1 / 9.9 / 38.0 at fill 3. The fill 3 run hit the 10-minute limit on waiting for a quiet host. Both arms of a run share its load.

### Judge calls
- **Counted before spending**: 503 note texts plus at most 20,588 windows, 21,091 in all.
- **Spent**: 24,252 fabric calls, retries included, against the stop at 25,000. That is 24,052 for the arm (18,609, 631, 2,897 and 1,915 over four runs) and 200 for the sample below. The bound runs made none.
- The first run failed closed on windows with no grade. Two groups were then deleted and judged again, chosen before any result was seen: the 154 windows at grade 3, and all windows of the nine notes that had returned a malformed reply.
- **Last judging run**: 1,872 windows, at most 3 tries each. 1,841 were graded on the first try, 19 on the second, 4 on the third, and **8 got no grade**. Those 8 are the ones filled with 0 and then 3, in scratch cache copies only.
- **Left as is**: windows at grades 0 to 2 from the first run, outside those nine notes, were read by the old parser. Windows judged in the second run outside them went through the faulty wrapper.
- Default-judge rows went from 17,153 to 36,120: 503 note texts and 18,464 windows. The cache for Phase 9 is `phase8/eval-cache-final.db` in the session scratchpad. It holds true grades only.

### Caveat on the verdicts of Phases 0 to 7
- Their grades were read by the old parser. To size the risk, 200 note-text pairs cached at grade 3 were asked again, picked with a fixed seed. **The old parser would have misread 0 of the 200 raw replies**: every one was a bare digit. For a rate, that puts the upper 95% bound near 1.5%.
- The sample covers pairs whose query is still in the set and whose note text is unchanged. 184 pairs whose text had changed were skipped.
- Chunk windows are different: of 1,915 replies in the last judging run, the old parser would have misread 33. Those windows come from the nine notes that provoke prose, so the rate is not typical.
- Those phases were not run again.

**Live state**: no live index, config, vault file or daemon was changed. The query set's sha256 is the same before and after.

### Tests proven to fail

```bite
[
  {"break": "the last scanned row names the winner", "file": "vault/src/search/vector.rs", "old": "if row < *b {", "new": "if row.0 <= b.0 {", "run": "cargo test -p vault --features vec --lib search::vector::tests", "tests": ["search::vector::tests::search_vector_names_the_row_that_won"]},
  {"break": "a row read ignores the chunk index", "file": "vault/src/search/vector.rs", "old": "AND chunk_index = ?3 AND model_version = ?4", "new": "AND chunk_index >= ?3 * 0 AND model_version = ?4", "run": "cargo test -p vault --features vec --lib search::vector::tests", "tests": ["search::vector::tests::row_text_is_the_named_row_of_the_active_model"]},
  {"break": "chunk texts mix models", "file": "vault/src/search/vector.rs", "old": "AND kind = ?2 AND model_version = ?3 ORDER BY chunk_index", "new": "AND kind = ?2 AND model_version != ?3 ORDER BY chunk_index", "run": "cargo test -p vault --features vec --lib search::vector::tests", "tests": ["search::vector::tests::row_text_is_the_named_row_of_the_active_model"]},
  {"break": "summary mode scores the matched chunk", "file": "oracle/src/server/pipeline.rs", "old": "if cfg.rerank.text == RerankText::Matched {", "new": "if cfg.rerank.text != RerankText::Matched {", "run": "cargo test -p oracle --lib pipeline::tests::matched", "tests": ["server::pipeline::tests::matched::summary_text_is_what_rerank_scored_before_the_option_existed", "server::pipeline::tests::matched::matched_scores_a_chunk_won_note_on_the_chunk_that_won_it"]},
  {"break": "summary-won notes count as chunk-won", "file": "oracle/src/server/pipeline.rs", "old": ".filter(|hit| hit.kind == EmbeddingKind::TranscriptChunk)", "new": ".filter(|hit| hit.distance.is_finite())", "run": "cargo test -p oracle --lib pipeline::tests::matched", "tests": ["server::pipeline::tests::matched::the_closest_row_of_any_query_variant_wins_the_note"]},
  {"break": "the first query variant decides", "file": "oracle/src/server/pipeline.rs", "old": "if hit.distance < b.distance {", "new": "if hit.distance < b.distance - 9.0 {", "run": "cargo test -p oracle --lib pipeline::tests::matched", "tests": ["server::pipeline::tests::matched::the_closest_row_of_any_query_variant_wins_the_note"]},
  {"break": "a vanished chunk is scored as empty text", "file": "oracle/src/server/pipeline.rs", "old": "        Ok(text)\n    }\n\n    /// True when the note at", "new": "        Ok(text.or(Some(String::new())))\n    }\n\n    /// True when the note at", "run": "cargo test -p oracle --lib pipeline::tests::matched", "tests": ["server::pipeline::tests::matched::a_chunk_that_is_gone_falls_back_to_the_summary"]},
  {"break": "matched is the default", "file": "oracle/src/config.rs", "old": "    #[default]\n    Summary,\n", "new": "    Summary,\n    #[default]\n", "run": "cargo test -p oracle --lib rerank_text", "tests": ["config::tests::rerank_text_defaults_to_summary_and_parses"]},
  {"break": "a window may exceed the cap", "file": "oracle/src/eval/chunk.rs", "old": "Some(window) if joined <= max_chars", "new": "Some(window) if joined <= max_chars + 8", "run": "cargo test -p oracle --lib eval::chunk", "tests": ["eval::chunk::tests::windows_hold_every_chunk_and_never_exceed_the_cap"]},
  {"break": "a window is keyed like a note text", "file": "oracle/src/eval/chunk.rs", "old": "const WINDOW_KEY: &str = \"chunks:\";", "new": "const WINDOW_KEY: &str = \"\";", "run": "cargo test -p oracle --lib eval::chunk", "tests": ["eval::chunk::tests::a_window_never_shares_a_cache_key_with_a_note_text"]},
  {"break": "only arm A notes are graded on chunks", "file": "oracle/src/eval/chunk.rs", "old": "metrics::pool(&[top(a), top(b)])", "new": "{ let _ = top(b); metrics::pool(&[top(a)]) }", "run": "cargo test -p oracle --lib eval::chunk", "tests": ["eval::chunk::tests::the_grade_is_the_same_whichever_arm_surfaced_the_note_and_on_a_rerun"]},
  {"break": "the last window decides, not the best", "file": "oracle/src/eval/chunk.rs", "old": "*best = (*best).max(score);", "new": "*best = score;", "run": "cargo test -p oracle --lib eval::chunk", "tests": ["eval::chunk::tests::the_grade_is_the_same_whichever_arm_surfaced_the_note_and_on_a_rerun"]},
  {"break": "window grades are not cached", "file": "oracle/src/eval/chunk.rs", "old": "cache.put(&key(query_key(p.query), &p.path, w, opts), judgment)?;", "new": "let _ = (w, judgment);", "run": "cargo test -p oracle --lib eval::chunk", "tests": ["eval::chunk::tests::the_grade_is_the_same_whichever_arm_surfaced_the_note_and_on_a_rerun", "eval::chunk::tests::a_failed_window_fails_the_run_and_is_never_a_grade"]},
  {"break": "a top-graded note is judged again", "file": "oracle/src/eval/chunk.rs", "old": "if *grade == MAX_SCORE {", "new": "if *grade > MAX_SCORE {", "run": "cargo test -p oracle --lib eval::chunk", "tests": ["eval::chunk::tests::a_pair_at_the_top_grade_buys_no_more_windows"]},
  {"break": "a pair at the top grade keeps buying", "file": "oracle/src/eval/chunk.rs", "old": "if top {", "new": "if top && w.text.is_empty() {", "run": "cargo test -p oracle --lib eval::chunk", "tests": ["eval::chunk::tests::a_pair_at_the_top_grade_buys_no_more_windows"]},
  {"break": "a failed window is dropped", "file": "oracle/src/eval/chunk.rs", "old": "fail_on_missing(\"chunk window(s)\", &missing)?;", "new": "let _ = &missing;", "run": "cargo test -p oracle --lib eval::chunk", "tests": ["eval::chunk::tests::a_failed_window_fails_the_run_and_is_never_a_grade"]},
  {"break": "the chunk-aware rows are the note-text rows", "file": "oracle/src/eval.rs", "old": "compare, &grades, &[CONFIGURED_LABEL", "new": "compare, { let _ = &grades; note_grades }, &[CONFIGURED_LABEL", "run": "cargo test -p oracle --lib eval::chunk", "tests": ["eval::chunk::tests::the_chunk_aware_table_is_added_below_an_unchanged_ndcg_report"]},
  {"break": "a single-arm run ignores the metric", "file": "oracle/src/eval.rs", "old": "if opts.metric == Metric::ChunkAware && !opts.is_paired() {", "new": "if opts.metric == Metric::ChunkAware && opts.is_paired() {", "run": "cargo test -p oracle --lib eval::chunk", "tests": ["eval::chunk::tests::chunk_aware_needs_an_arm_b"]},
  {"break": "chunk-aware is dropped at the CLI", "file": "sb/src/cli/oracle.rs", "old": "EvalMetric::ChunkAware => Self::ChunkAware", "new": "EvalMetric::ChunkAware => Self::Ndcg", "run": "cargo test -p sb --lib cli::oracle", "tests": ["cli::oracle::tests::metric_defaults_to_ndcg_and_takes_chunk_aware_in_any_case"]},
  {"break": "an integer inside prose is a grade", "file": "oracle/src/eval/judge.rs", "old": ".lines()\n        .filter_map(", "new": ".split(|c: char| !c.is_ascii_digit())\n        .filter_map(", "run": "cargo test -p oracle --lib eval::judge", "tests": ["eval::judge::tests::an_integer_inside_prose_is_not_a_grade"]},
  {"break": "a number off the scale is clamped", "file": "oracle/src/eval/judge.rs", "old": ".filter(|grade| *grade <= MAX_SCORE)", "new": ".map(|grade: u8| grade.min(MAX_SCORE))", "run": "cargo test -p oracle --lib eval::judge", "tests": ["eval::judge::tests::a_number_off_the_scale_is_not_a_grade"]},
  {"break": "the first of two grades wins", "file": "oracle/src/eval/judge.rs", "old": "if let [grade] = grades[..] {", "new": "if let [grade, ..] = grades[..] {", "run": "cargo test -p oracle --lib eval::judge", "tests": ["eval::judge::tests::a_grade_on_its_own_line_counts_unless_another_line_disagrees"]}
]
```

## Phase 9: Staleness

### Controls and rule, written before any judge call
- **Dev pairs**: 30 pairs from the 0.80 to 0.83 band, forward and reversed. They test the pattern and the reply parser. The gate never reads them, and the pattern is frozen before the first control is judged.
- **Reversed-order controls**: every candidate pair at edge weight 0.83 or higher, 150 pairs, judged in true order and with the two notes swapped. The shipped `min-weight` of 0.85 gives only 60 pairs, under the doc's floor of 100. 0.83 is the highest two-decimal weight that clears it. An error is a pair flagged in both orders. The rate is errors over pairs.
- **Unrelated controls**: 150 session pairs of one repo, dated apart, with no semantic edge of any weight between them. One per candidate, from the candidate's own repo, picked with a fixed seed; any same-repo pair fills in when a repo runs out. An error is a flag. The rate is errors over pairs.
- "Flagged" is the shipped rule: both judges say `outdated`.
- **Gate**: both rates at or below 5%, each over at least 100 pairs. The reversed rate on the 60 pairs at 0.85 must also be at or below 5%.
- **A missing verdict**: a judge gets at most 3 tries per pair and order, and the first reply the product parser accepts is its verdict. A control with any verdict still missing counts as an error.
- **Paired arm**: it runs whatever the gate says, because the doc asks for the guard's CI. Arm A is today's defaults. Arm B is the same index with the flags of a normal scan at 0.85, and `retrieval.outdated.enabled: true`.
- **Guard**: all-query confirm row of `configured`, nDCG@10, 95% CI lower bound above -0.02.
- **Verdict**: `ship` only if the gate passes, the guard passes, and arm B's p95 is within 1500 ms. Anything else is `hold`. Stratum rows are reported and decide nothing.
- **Reported, not gated**: each judge's own rates, Cohen's kappa and positive agreement between the judges, and the currency measure on both arms.

### Design decisions
- `cortex/src/outdated.rs` is the scan, and `vault/src/search/outdated.rs` the storage, as with the topic map. Every label goes in `outdated_judgments`. `note_outdated` is replaced whole per scan.
- The pattern version is a hash of the installed pattern's text, so an edited pattern re-judges without anyone bumping a number: `cortex/src/outdated.rs:pattern_version`.
- `parse_label` follows Phase 8's `parse_score`: a line that is one label and nothing else. A label inside prose is an error, and so are two lines that disagree.
- One call per pair and model per scan. A failed call stores nothing, flags nothing, and the next scan asks again. `sb cortex outdated` then exits 1.
- An empty, blank or doubled `judge-models` list is refused. "Every model says so" is true of no models at all.
- Judges see title, summary and claims. They never see a path or a date.
- The scan takes no embed lock. It writes only its own tables, and holding the lock across judge calls would stall the embed tick for minutes.
- In oracle the filter runs after `exclude`: `oracle/src/server/pipeline.rs:drop_replaced`. A replacement that `exclude` drops then never costs the result the older note too.
- The controls ran through the product scan with no control code. Scratch index copies had their session dates mirrored (swapped order), or their semantic edges replaced by the unrelated pairs.

### Deviations
- **The gate's candidates are the pairs at 0.83, not at the shipped 0.85.** 0.85 gives 60 pairs, under the doc's floor of 100. The doc counts 238 edges at 0.85; an edge is stored in both directions, and 65 of the 125 pairs behind them share a date, so they are never candidates.
- `outdated` in `cortex.yml` has three more keys: `workers`, `timeout-secs` and `interval-secs`. The daemon needs a cadence, and the stop budget covers every per-call timeout.
- "Head" is the whole candidate list, not only the rerank input. With the default `input-k` of 50 and a limit up to 50 they are the same notes.
- The config templates are not updated, as in Phases 6 to 8. Phase 11 owns them.

### Tradeoffs
- The tick has no cap on judge calls. The default threshold gives 60 pairs today, so a first scan is 120 calls, and running `sb cortex outdated` before enabling the tick takes that off the daemon.
- A replacement anywhere in the candidate list drops the flagged note, even when the replacement itself lands below the caller's limit. The doc's rule says so. The caller then sees neither note.

### Open questions
- **Is this worth turning on at all?** On today's index the scan flags 2 notes of 736 sessions, one of them also flagged in swapped order, and the flags change 1 tune query and no confirm query. The candidate rule is the limit: 60 pairs. More edges would need a lower `min-weight`, and sessions of one day can never pair.
- The unanimous rule is mostly `gemini-2.5-pro`. `claude-sonnet-5` alone flags 20 of 150 pairs, but calls 8 of them outdated in both orders.
- The live `cortex.yml` sets `fabric.binary` to a mise shim path that does not exist on ripr. Every cortex fabric call fails there, this scan included. Nothing here changed it.

### Verdict

**`insufficient`**. The default stays off.

| part | measured | needed | result |
|---|---|---|---|
| reversed-order error rate, 150 pairs | 4.7% | 5% or less | passes |
| same, the 60 pairs at 0.85 | 3.3% | 5% or less | passes |
| unrelated false-flag rate, 150 pairs | 3.3% | 5% or less | passes |
| guard: all-query confirm CI, n 133 | [+0.0000, +0.0000] | lower bound above -0.02 | **zero variance** |
| arm B p95, confirm | 795.1 ms | 1500 ms or less | passes |

- The control gate passes. The guard is empty: no confirm query's ranking score moved, so all 133 deltas are 0.
- **My rule above did not cover this case, and read to the letter it gives `ship`**, because 0 is above -0.02. The doc's standing rule does cover it: zero variance reads `insufficient`, and `insufficient` blocks shipping. The doc's rule wins. It is also the stricter one.
- On tune, where one query moved, the delta is -0.0014, 95% CI [-0.0042, +0.0000], n 159.
- The confirm split decides five verdicts in this doc, so the chance of one false `ship` is higher than for one test.

### Evidence

**Pattern check, not part of the gate**
- 30 dev pairs in both orders, 120 calls, every reply one bare label. The two judges agreed on `outdated` for none of them.
- A judge that always says `current` would pass the gate, so the pattern was also run on four invented reversals and one invented extension, 20 calls. Both judges flagged all four reversals in true order and never the extension. In swapped order both flagged two of the four.
- The pattern was frozen after that, at version `06e2767b048c`, and no control had been judged yet.

**Controls**, both judges, up to 3 tries:

| control | pairs | errors | missing | rate, missing as errors | rate over answered pairs |
|---|---|---|---|---|---|
| **reversed order, 0.83** (gate) | 150 | 1 | 6 | **4.7%** | 0.7% |
| **unrelated** (gate) | 150 | 0 | 5 | **3.3%** | 0.0% |
| reversed order, 0.85 | 60 | 1 | 1 | 3.3% | 1.7% |

- Both gate rates are at or below 5% with every missing verdict counted against the gate.
- **The gate says little about precision, because flags are rare.** In true order both judges flagged 3 of the 150 pairs, and one of the 3 is also flagged in swapped order. At 0.85 it is 1 of 2.
- Swapped order: both judges flagged 1 pair at 0.83, the same one.
- Three of the 150 unrelated pairs come from another repo than their candidate, whose own repo had no unused pair left.

| judge | flagged, true order | flagged, swapped | both orders | flagged, unrelated |
|---|---|---|---|---|
| `gemini-2.5-pro` | 3 | 3 | 1 | 0 |
| `claude-sonnet-5` | 20 | 15 | 8 | 1 |

- Agreement in true order, 144 pairs with both labels: Cohen's kappa 0.233, positive agreement 0.261. At 0.85, 59 pairs: 0.187 and 0.235. `gemini-2.5-pro` decides nearly every flag: each of its 3 is also one of the 20.
- **The missing verdicts are all `gemini-2.5-pro`.** All 93 failed calls have one cause. Fabric lists Gemini's models on every call, Google limits that listing to 200 requests a minute, and past the limit fabric sends the call to Anthropic, which answers 404. It fails loudly and is never a wrong label. The scans ran 12 calls at once. The default is 4.

**Paired arm**
- 20:45:27 to 21:06:48 PST, a release build of this phase's code, copies of the Phase 5 snapshot (sha256 `262f0531...171d0d`), 342 queries, `latency-budget-ms: 60000` in both arms, `--latency-budget-ms 1500`. Judge pin read right before: `Model: claude-sonnet-5`. Exit 0, 0 unjudged, 0 WARN or ERROR lines. `judgments: 7647 total, 0 from truncated bodies`. `configured rerank: arm A ran 342/342, arm B ran 342/342`.
- Arm B's flags: a scan at 0.85 over the labels the controls had bought. 60 pairs, 2 notes flagged, 1 pair unflagged for a missing label.
- One-minute load average (64 cores), min / median / max: 3.5 / 6.9 / 12.0. A small low-priority compile ran for some seconds of it.
- The other six targets have a delta of exactly 0 on both splits. They do not read this config.

```
target                 split     nDCG A  nDCG B    delta              95% CI    n          MDD     p95 A     p95 B   verdict
configured             tune      0.8488  0.8474  -0.0014  [-0.0042, +0.0000]  159       0.0039     789.0     781.8   hold
configured             confirm   0.8433  0.8433  +0.0000  [+0.0000, +0.0000]  133 insufficient     787.7     795.1   insufficient
configured             tune      0.8935  0.8935  +0.0000  [+0.0000, +0.0000]   49 insufficient     767.0     780.2   insufficient   stratum article
configured             confirm   0.8806  0.8806  +0.0000  [+0.0000, +0.0000]   55 insufficient     768.9     768.2   insufficient   stratum article
configured             tune      0.9046  0.8990  -0.0055  [-0.0166, +0.0000]   40       0.0155     789.0     822.4   hold   stratum session
configured             confirm   0.8587  0.8587  +0.0000  [+0.0000, +0.0000]   41 insufficient     794.8     768.2   insufficient   stratum session
configured             tune      0.8990  0.8966  -0.0024  [-0.0071, +0.0000]   94       0.0066     762.4     785.5   hold   stratum youtube
configured             confirm   0.8657  0.8657  +0.0000  [+0.0000, +0.0000]   87 insufficient     768.9     744.4   insufficient   stratum youtube
```

**Currency measure**, the top 10 of `sb oracle call knowledge_search` for all 342 queries on each arm: queries whose top 10 holds a flagged note together with its replacement.
- Arm A: 1 of 342 (0.3%). Arm B: 0 of 342.
- That one query is in the tune split. The flagged note was at rank 1 and its replacement at rank 8, which moves to 7.
- One more query, also tune, returns a flagged note whose replacement is not a candidate. The note stays at rank 6 and carries `outdated-by`.
- No confirm query returns a flagged note in its top 10 on either arm.

**Judge calls**: 1,123 in all, counted before spending at no more than 2,840 for the pattern and the controls. 140 for the pattern check, 982 for the controls (900 first tries, 82 retries, 93 failed), 1 for the paired arm. The cache is `phase9/eval-cache-final.db` in the session scratchpad.

**Live state**: no live index, config, vault file or daemon was changed. Every scan ran on scratch copies, with the live directories bound read-only. The query set's sha256 is the same before and after.

### Tests proven to fail

```bite
[
  {"break": "an edge counts in one direction only", "file": "vault/src/search/outdated.rs", "old": "SELECT dst, src FROM edges WHERE", "new": "SELECT dst, src FROM edges WHERE 0 AND", "run": "cargo test -p vault --features vec --lib search::outdated", "tests": ["search::outdated::tests::a_pair_is_one_near_edge_in_either_direction_and_the_later_date_is_newer"]},
  {"break": "equal dates pair up", "file": "vault/src/search/outdated.rs", "old": "o.date < n.date", "new": "o.date <= n.date", "run": "cargo test -p vault --features vec --lib search::outdated", "tests": ["search::outdated::tests::an_empty_or_equal_date_is_never_a_pair"]},
  {"break": "undated notes pair up", "file": "vault/src/search/outdated.rs", "old": " AND coalesce(date, '') != ''", "new": "", "run": "cargo test -p vault --features vec --lib search::outdated", "tests": ["search::outdated::tests::an_empty_or_equal_date_is_never_a_pair"]},
  {"break": "tombstones pair up", "file": "vault/src/search/outdated.rs", "old": "AND path NOT IN ({TOMBSTONE_PATHS})", "new": "AND path NOT IN ({TOMBSTONE_PATHS} AND 0)", "run": "cargo test -p vault --features vec --lib search::outdated", "tests": ["search::outdated::tests::only_live_sessions_of_one_repo_with_text_and_a_semantic_edge_pair_up"]},
  {"break": "a later label replaces the first", "file": "vault/src/search/outdated.rs", "old": "INSERT OR IGNORE INTO outdated_judgments", "new": "INSERT OR REPLACE INTO outdated_judgments", "run": "cargo test -p vault --features vec --lib search::outdated", "tests": ["search::outdated::tests::a_label_is_keyed_on_pair_model_and_pattern_and_the_first_one_stays"]},
  {"break": "a near miss parses as a label", "file": "vault/src/search/outdated.rs", "old": ".find(|label| label.as_str() == s)", "new": ".find(|label| s.to_lowercase().starts_with(label.as_str()))", "run": "cargo test -p vault --features vec --lib search::outdated", "tests": ["search::outdated::tests::an_unknown_label_is_an_error"]},
  {"break": "old flags survive a replace", "file": "vault/src/search/outdated.rs", "old": "tx.execute(\"DELETE FROM note_outdated\", [])?;", "new": "tx.execute(\"DELETE FROM note_outdated WHERE path = ''\", [])?;", "run": "cargo test -p vault --features vec --lib search::outdated", "tests": ["search::outdated::tests::replacing_swaps_every_row_and_skips_a_note_that_left_the_index"]},
  {"break": "clear drops the judgments", "file": "vault/src/search/outdated.rs", "old": "self.conn.execute(\"DELETE FROM note_outdated\", [])", "new": "self.conn.execute(\"DELETE FROM outdated_judgments\", [])", "run": "cargo test -p vault --features vec --lib search::outdated", "tests": ["search::outdated::tests::clearing_drops_the_flags_and_keeps_the_judgments"]},
  {"break": "current labels are not stored", "file": "cortex/src/outdated.rs", "old": "                index.put_outdated_label(", "new": "                if label == OutdatedLabel::Current {\n                    return Ok(());\n                }\n                index.put_outdated_label(", "run": "cargo test -p cortex --lib outdated", "tests": ["outdated::tests::a_second_scan_makes_no_judge_call_and_writes_the_same_rows"]},
  {"break": "one model is enough to flag", "file": "cortex/src/outdated.rs", "old": ".all(|model|", "new": ".any(|model|", "run": "cargo test -p cortex --lib outdated", "tests": ["outdated::tests::a_note_is_flagged_only_when_every_model_says_outdated"]},
  {"break": "a failed reply counts as outdated", "file": "cortex/src/outdated.rs", "old": "report.judge_failures += 1;", "new": "report.judge_failures += 1;\n                labels.insert((hash, model), OutdatedLabel::Outdated);", "run": "cargo test -p cortex --lib outdated", "tests": ["outdated::tests::a_failed_reply_flags_nothing_and_is_asked_again"]},
  {"break": "the earliest replacement is named", "file": "vault/src/search/outdated.rs", "old": "ORDER BY o.path, n.date, n.path", "new": "ORDER BY o.path, n.date DESC, n.path", "run": "cargo test -p cortex --lib outdated", "tests": ["outdated::tests::the_latest_replacement_is_named_and_a_chain_is_kept"]},
  {"break": "equal dates are judged", "file": "vault/src/search/outdated.rs", "old": "o.date < n.date", "new": "o.date <= n.date", "run": "cargo test -p cortex --lib outdated", "tests": ["outdated::tests::an_empty_or_equal_date_is_never_judged"]},
  {"break": "the pair hash ignores order", "file": "cortex/src/outdated.rs", "old": "sha256_hex(format!(\"{older}\\n{newer}\").as_bytes())", "new": "sha256_hex(format!(\"{}\\n{}\", (&older).min(&newer), (&older).max(&newer)).as_bytes())", "run": "cargo test -p cortex --lib outdated", "tests": ["outdated::tests::a_judgment_belongs_to_the_ordered_texts_and_the_pattern"]},
  {"break": "the judge reads the path", "file": "cortex/src/outdated.rs", "old": "note.title.trim()", "new": "note.path.trim()", "run": "cargo test -p cortex --lib outdated", "tests": ["outdated::tests::a_note_reads_as_title_summary_and_claims_with_no_path_or_date"]},
  {"break": "a label inside prose counts", "file": "cortex/src/outdated.rs", "old": "reply.lines().filter_map(", "new": "reply.split_whitespace().filter_map(", "run": "cargo test -p cortex --lib outdated", "tests": ["outdated::tests::a_label_on_its_own_line_counts_and_anything_else_is_an_error"]},
  {"break": "no models flags everything", "file": "cortex/src/outdated.rs", "old": "if models.is_empty() {", "new": "if models.len() > 99 {", "run": "cargo test -p cortex --lib outdated", "tests": ["outdated::tests::a_model_list_that_would_flag_on_nothing_is_refused"]},
  {"break": "a stopped scan rewrites the flags", "file": "cortex/src/outdated.rs", "old": "if stop.is_stopped() {", "new": "if stop.is_stopped() && report.pairs == 0 {", "run": "cargo test -p cortex --lib outdated", "tests": ["outdated::tests::a_stopped_scan_keeps_its_labels_and_the_old_flags"]},
  {"break": "clear leaves the flags", "file": "cortex/src/outdated.rs", "old": "index.clear_note_outdated()?;", "new": "usize::from(index.outdated_among(&[])?.is_empty());", "run": "cargo test -p cortex --lib outdated", "tests": ["outdated::tests::clear_drops_the_flags_of_the_configured_index"]},
  {"break": "the tick ignores the switch", "file": "cortex/src/outdated.rs", "old": "if !config.outdated.enabled {", "new": "if !config.outdated.enabled && config.outdated.workers == 0 {", "run": "cargo test -p cortex --lib outdated", "tests": ["outdated::tests::the_daemon_tick_does_nothing_while_the_scan_is_off"]},
  {"break": "the scan is on by default", "file": "cortex/src/config.rs", "old": "            enabled: false,\n            min_weight: 0.85,", "new": "            enabled: true,\n            min_weight: 0.85,", "run": "cargo test -p cortex --lib outdated", "tests": ["config::tests::the_outdated_scan_is_off_by_default_with_two_judges"]},
  {"break": "the stop budget ignores the judge timeout", "file": "cortex/src/config.rs", "old": "self.outdated.timeout_secs", "new": "self.outdated.timeout_secs.min(1)", "run": "cargo test -p cortex --lib stop_budget", "tests": ["config::tests::stop_budget_covers_each_timeout"]},
  {"break": "a flagged note always leaves", "file": "oracle/src/server/pipeline.rs", "old": "paths.retain(|path| outdated_by.get(path).is_none_or(|by| !candidates.contains(by)));", "new": "paths.retain(|path| !outdated_by.contains_key(path));", "run": "cargo test -p oracle --lib outdated", "tests": ["server::pipeline::tests::outdated::a_flagged_note_leaves_only_when_its_replacement_is_a_candidate", "server::pipeline::tests::outdated::an_excluded_replacement_does_not_cost_the_older_note"]},
  {"break": "only the top of the list counts as candidates", "file": "oracle/src/server/pipeline.rs", "old": "let candidates: HashSet<String> = paths.iter().cloned().collect();", "new": "let candidates: HashSet<String> = paths.iter().take(1).cloned().collect();", "run": "cargo test -p oracle --lib outdated", "tests": ["server::pipeline::tests::outdated::a_replacement_below_the_limit_still_counts_as_a_candidate"]},
  {"break": "a flagged replacement keeps the older note", "file": "oracle/src/server/pipeline.rs", "old": "is_none_or(|by| !candidates.contains(by))", "new": "is_none_or(|by| !candidates.contains(by) || outdated_by.contains_key(by))", "run": "cargo test -p oracle --lib outdated", "tests": ["server::pipeline::tests::outdated::in_a_chain_only_the_last_note_present_stays"]},
  {"break": "the filter ignores its switch", "file": "oracle/src/server/pipeline.rs", "old": "if cfg.outdated.enabled {", "new": "if cfg.outdated.enabled || limit > 0 {", "run": "cargo test -p oracle --lib outdated", "tests": ["server::pipeline::tests::outdated::off_by_default_and_then_flags_change_nothing"]},
  {"break": "the result does not name the replacement", "file": "oracle/src/server.rs", "old": "result[\"outdated-by\"]", "new": "result[\"outdated\"]", "run": "cargo test -p oracle --lib outdated", "tests": ["server::pipeline::tests::outdated::a_result_whose_replacement_is_absent_names_it"]},
  {"break": "an unknown key is accepted", "file": "oracle/src/config.rs", "old": "#[serde(rename_all = \"kebab-case\", default, deny_unknown_fields)]\npub struct OutdatedFilter {", "new": "#[serde(rename_all = \"kebab-case\", default)]\npub struct OutdatedFilter {", "run": "cargo test -p oracle --lib outdated", "tests": ["config::tests::the_outdated_filter_parses_and_refuses_an_unknown_key"]},
  {"break": "--clear is dropped at the CLI", "file": "sb/src/cli/cortex.rs", "old": "Self { clear: a.clear }", "new": "Self {\n            clear: a.clear && a.format.is_some(),\n        }", "run": "cargo test -p sb --lib cli::cortex", "tests": ["cli::cortex::tests::outdated_scans_by_default_and_clears_on_request"]}
]
```

## Phase 10: Second-pathway baseline

**Protocol**, written before the first LLM call on session text:
- **Window:** 2026-11-27 00:00 to 2026-12-27 00:00 PST, 30 whole days, by the message timestamp.
- **Source:** `clyde session export --include-archived`, scope version 5, exported 2026-12-27 21:16 PST. The scope is read from that metadata first. Only the exact string `personal` passes. Work, missing, null, unknown, misspelled and non-string scopes are skipped and counted, and their transcripts are never opened.
- **Second drop, stricter than the miner:** a message whose working directory is missing or under the work org is dropped even in a personal session.
- **Operator message:** a row of an interactive session (`entrypoint: cli`) whose origin is `human` and whose source is typed or queued, plus messages queued while the agent worked and the typed arguments of a slash command.
  - Excluded rows: tool results, hook and system rows, compact summaries, task notifications, messages from other agents or sessions, SDK and scheduled runs, and accepted suggestions.
  - Subagent transcripts are not opened.
  - Removed inside a message: marked pasted blocks, inline pastes named in the prompt history, fenced code, quoted lines, image markers, system reminders. A message with nothing left is dropped. A message is cut at 4,000 characters.
  - A copy in a forked session counts once.
- **Correction event:** an operator message that the judge labels `correction`: it tells the agent that something it did, said, proposed, assumed or left out was wrong, unwanted, or against an instruction or preference. New tasks, changes of mind that fault nothing, answers, choices, approvals and plain questions are `none`. The judge also sees the last 1,500 characters of the agent's text before it, as context.
- **Rule corpus:** the 34 committed files at `scottidler/claude` commit `97882911`: the two global instruction files, the repos root `CLAUDE.md`, and every `.md` in `rules/`, `routed/` and `refs/`. 171,290 characters. Uncommitted edits, per-repo `CLAUDE.md` files, hooks, skills and memory are not in it.
- **Labels:** `covered`: a rule already states or plainly implies the asked behavior, and the judge must name the file. Sharing a topic is not enough. `novel`: no rule does, split into `general` (would apply in other sessions) and `one-off` (one fact, file, design or defect of the task).
- **Recurrence:** a rule written after a correction was not there to be ignored. Each covered event whose named file changed since the window opened is judged again against the corpus at `0bbc0f84`, the last commit before the window (35 files). Covered there is a recurrence of a correction that already had its rule. If the named file is unchanged, the first label stands.
- **Replies:** one line, matched exactly. Prose, two labels or an unknown file name is invalid. At most 3 tries, the first valid reply is kept. An event with no valid reply is missing: it is left out of the share, and the share is also given with every missing event counted each way.
- **Stability:** seed 20261227. Detection asked again on 100 random messages and on 100 random corrections, coverage on 100 random answered events.
- **CI:** 95% on the covered share, bootstrap over sessions (10,000 resamples), with the Wilson interval beside it.
- **Judge:** `claude-sonnet-5` through fabric, 4 at once. The tool stops at 5,000 calls.
- **Count before spending:** 1,096 messages. At most 1,096 detections, 200 repeats, one coverage call per correction, 100 repeats and one recurrence call per covered event. If a third are corrections, about 2,100 calls.

**Gate proof**, on made-up transcripts, before the first LLM call:
- Ten invented sessions: `personal`, `work`, no scope, null, empty, `Personal`, `personal` with a trailing space, a number, a list, and `shared`. One message came out and one transcript was opened, both of the `personal` session.
- With the scope check deleted, the same test fails because the other sessions' text comes out.
- A second fixture proves the row rules: tool results, hook rows, SDK runs, peer messages, task notifications, accepted suggestions, torn lines, work or missing directories and lone pastes give no message.
- Pattern check on 8 invented messages and 4 invented corrections: 12 calls, every reply valid and as expected.

**Sessions**

| | count |
|---|---|
| scanned | 13,242 |
| personal | 9,326 |
| skipped: work scope | 3,916 |
| skipped: missing or unknown scope | 0 |
| personal, last changed before the window | 3,452 |
| personal, transcript read | 5,874 |
| personal, no transcript on this host | 0 |
| personal, with at least one operator message in the window | 197 |

- Most of the 5,874 are SDK runs with no operator in them.
- All 197 were still `personal` in a fresh export after the last call.

**Messages**: 1,352 operator rows in the window.
- 194 dropped for a work or missing directory, 55 with nothing typed left, 7 fork copies. **1,096 kept**, none over the 4,000-character cut.
- Not operator rows, by first matching reason: 13,598 from non-interactive runs, 8,893 tool results, 2,778 meta, 917 from another origin, 106 accepted suggestions.

**Result**

| measure | count | share | Wilson 95% | 95% CI, bootstrap over sessions |
|---|---|---|---|---|
| messages that are corrections | 258 of 1,096 | 23.5% | 21.1 to 26.1 | 19.7 to 27.3 |
| **corrections covered by an existing rule** | **35 of 257** | **13.6%** | 10.0 to 18.4 | **8.9 to 19.1** |
| recurrence: covered by a rule older than the window | 30 of 257 | 11.7% | 8.3 to 16.2 | 7.1 to 17.0 |
| covered, one-off corrections left out | 35 of 97 | 36.1% | 27.2 to 46.0 | 24.8 to 48.1 |

- The 258 corrections sit in 89 sessions. Detection has no missing label. Coverage has one missing: the covered share is 13.6% with it counted novel and 14.0% with it counted covered.
- The 222 novel ones: 160 one-off, 62 general. The 62 are the pool a rule miner would draw from in 30 days.
- The 35 covered ones name 10 of the 34 files: 19 in `rules/`, 11 in the global instruction files, 4 in `refs/`, 1 in `routed/`. The top file has 11.
- Recurrence: 10 of the 35 name a file unchanged since the window opened. The other 25 were judged again on the older corpus: 20 covered, 5 novel. Those 5 may be rules added inside the window or judge noise.

**Stability**, the same prompt asked again:

| label | n | agreement | Wilson 95% | Cohen's kappa | positive agreement |
|---|---|---|---|---|---|
| correction or not, random messages | 100 | 96% | 90.2 to 98.4 | 0.880 | 0.905 |
| correction or not, messages first labeled a correction | 100 | 94% | 87.5 to 97.2 | not defined | not defined |
| covered or novel | 100 | 98% | 93.0 to 99.4 | 0.905 | 0.917 |
| covered, general or one-off | 100 | 94% | 87.5 to 97.2 | 0.886 | |

- **No human checked any label.** Agreement is one model with itself. It shows the labels are stable, not that they are right. The CIs hold sampling error only, not judge error.
- The covered label is rare: only 12 of the 100 repeated events have it, so its agreement rests on few events.

**What the share does and does not say**
- It scores rules that failed. A rule that worked leaves no correction, so a low covered share is not a compliance rate.
- Work sessions are outside it (the author's limit), so rules that matter mostly at work are under-counted.
- Per-repo `CLAUDE.md` files, hooks and skills are not in the corpus. A correction covered only there reads as novel.
- `covered` has no exposure check. The judge does not know if the file was loaded in that session.
- A paste the client did not mark counts as typed text.

**Calls**: 1,697 judge calls in all, against the 5,000 cap: 12 for the pattern check, 1,096 detection, 200 detection repeats, 263 coverage, 101 coverage repeats, 25 recurrence. Seven replies were invalid (6 coverage, 1 repeat) and no call failed. An earlier try of the pattern check, on invented text only, made 36 fabric runs that never reached a vendor because the shell had no key under fabric's name.

**Live state**: the tool, its replies and the extracted text are in the session scratchpad (`phase10/`), uncommitted. `git -C ~/repos/scottidler/claude status --short` is identical before and after (6 entries, all there before this phase), and its HEAD is still `97882911`. The phase only ran `status`, `log`, `diff`, `ls-tree`, `ls-files`, `rev-list`, `rev-parse`, `remote` and `show` there.

**Requirements for the rule-mining planning doc**
1. **Unit of proposal.** How many separate corrections, in how many sessions, make one candidate rule. 160 of 257 corrections are one-off, so a single correction must not become a rule.
2. **Failed rule or missing rule.** A covered correction needs a different action from a novel one: load the rule sooner, reword it, or turn it into a hook. The doc must say which, and must not propose a second copy of the rule.
3. **Exposure.** Record which rule files were in context at the correction. Without it, "rule ignored" and "rule never loaded" look the same.
4. **Rule age.** Compare each correction with the rules as committed at its own time, not with today's.
5. **Self-referential drift.** State how a mined rule stays a hypothesis: what later sessions must show, over what window, and what retires it.
6. **Success metric.** Name the measure a new rule must move, with its sample size. At 30 recurrences in 30 days, one rule's effect is too small to see in one window, so the doc needs a longer window or a pooled measure.
7. **Label truth.** Decide what checks the judge, given no manual note review: a second model, invented controls with known answers, or a small set the author labels once.
8. **Scope.** Say if work sessions stay out, and what a rule set built from personal sessions alone may claim.
9. **Corpus.** Say if per-repo `CLAUDE.md` files, hooks, skills, `VOICE.md` and `IDENTITY.md` count as existing rules.
10. **Sink and approval.** Where a proposed edit lands, who approves it, and how it stays out of a public repo when it quotes a private session.
11. **Operator text.** Keep this phase's row rules, or say why not. 106 accepted suggestions were left out: decide if they are the operator's voice.
12. **Cadence and cost.** 30 days took 1,384 first-pass calls (1,096 detection, 263 coverage, 25 recurrence). State the run interval, the call cap, and what a rerun reuses.

### Design decisions
- The tool copies the miner's gate as `scope == "personal"` on the export metadata, tested before any transcript path is used. The session list was cut to ids, scopes, dates and paths first, so no title or first prompt reached the tool.
- Detection and coverage are separate calls, one event each. A batch would let one event's label sway the next.
- The judge must name the covering file and the name is checked against the list, so a covered label can be traced and re-judged.
- Repeats are drawn at random with a fixed seed. The second detection sample holds corrections only, because a random one has few.

### Deviations
- Novel is split into general and one-off. The spec asks for covered or novel, and that share is unchanged by the split.
- The recurrence row is extra. The spec calls the covered share a recurrence rate, but a rule can be younger than the correction it covers.
- Messages typed in a work directory are dropped even in a personal session. That is stricter than the miner: 194 messages.
- The Anthropic key reaches fabric as in the repo's own judge: the variable `oracle.yml` names, set for the tool's process only.

### Tradeoffs
- 30 days vs a longer window: enough for a CI of about 10 points, and the rule files changed little inside it. It says nothing about earlier months.
- The whole corpus in every coverage prompt vs a search for the closest rules: more tokens, but a search miss would read as novel.
- Wilson vs session bootstrap: corrections cluster in sessions, so the bootstrap is the one to quote.

### Open questions
- None that block Phase 11. The rule-mining doc is the operator's to open with `/plan:create`.

### Tests proven to fail

None. This phase changes documentation only.

## Phase 11: Release 2

The release and the live checks are done by the operator after this commit. This phase is the documentation and config-template half only.

### Design decisions
- No verdict is `ship` (Phases 6, 7a, 7b and 8 read `hold`, Phase 9 reads `insufficient`), so no default changes.
- The new keys are written live in the templates at their shipped defaults, as the `topics` block already is: `config/templates/oracle.yml.example`, `config/templates/cortex.yml.example`.
- The template tests require each key to be spelled and to parse to the built-in default: `sb/src/cli/bootstrap/tests.rs:assert_template_spells`. Parsing alone would pass with a key left out.
- The outcome is stated once, in root `CLAUDE.md`.

### Deviations
- The template tests are in `sb`, not in `oracle` and `cortex`: `sb` embeds the templates and already holds the tests that parse them.
- `bump release` and `otto deploy` are not run here, so the phase's `sb --version` criterion is not checked by this commit.

### Tradeoffs
- Live keys vs commented examples: a live key is checked by the test. A config bootstrapped from the template keeps these values if a built-in default later changes.

### Open questions
- None.

### Tests proven to fail

```bite
[
  {
    "break": "the oracle template ships matched-chunk rerank",
    "file": "config/templates/oracle.yml.example",
    "old": "    text: summary\n",
    "new": "    text: matched\n",
    "run": "cargo test -p sb --lib cli::bootstrap",
    "tests": ["oracle_template_spells_the_measured_options_at_their_defaults"]
  },
  {
    "break": "the cortex template lowers the candidate threshold",
    "file": "config/templates/cortex.yml.example",
    "old": "  min-weight: 0.85\n",
    "new": "  min-weight: 0.80\n",
    "run": "cargo test -p sb --lib cli::bootstrap",
    "tests": ["cortex_template_spells_the_outdated_scan_at_its_defaults"]
  },
  {
    "break": "the cortex template drops the scan cadence key",
    "file": "config/templates/cortex.yml.example",
    "old": "  interval-secs: 3600\n\n# `sb cortex associate`",
    "new": "\n# `sb cortex associate`",
    "run": "cargo test -p sb --lib cli::bootstrap",
    "tests": ["cortex_template_spells_the_outdated_scan_at_its_defaults"]
  }
]
```

## Audit fixes

Five defects the implementation audit found in the shipped code. No default changes. Every break below was applied, seen to fail the tests it names, and reverted.

### 1. The outdated flags could contradict the stored judgments
- **Finding:** a scan put its own reply in its label map even when `put_outdated_label` had kept another scan's earlier answer, and derived the flags from that map.
- **Fix:** the last step of a scan reads the pairs and the stored labels again and swaps the flags, all in one `BEGIN IMMEDIATE`: `SearchIndex::publish_note_outdated`, `cortex/src/outdated.rs:flagged`. No reply reaches a flag except through the table. Reading the pairs again means a scan that finishes last does not undo a flag from a scan that started later, as long as both use the same pattern, judge models and `min-weight`. With different settings, the scan that finishes last publishes the flags of its own settings.
- **A clear during a scan:** it lands before or after the swap, never inside it. A scan that finishes after a clear publishes its flags. The clear does not cancel the scan.
- **Cost:** the pair query runs under the write lock. The same join takes about 0.5 s on the live index (60 pairs, read-only `sqlite3`), once per scan. Another writer waits, inside the 5 s busy timeout.

```bite
[
  {
    "break": "flags also count a stored current as outdated",
    "file": "cortex/src/outdated.rs",
    "old": "== Some(OutdatedLabel::Outdated);",
    "new": ".is_some();",
    "run": "cargo test -p cortex --lib outdated",
    "tests": [
      "a_label_another_scan_stored_first_decides_the_flag"
    ]
  },
  {
    "break": "a scan publishes from the pairs it read at its start",
    "file": "cortex/src/outdated.rs",
    "old": "    let written = index.publish_note_outdated(|index| {\n        report.outdated = flagged(index, cfg, version)?;",
    "new": "    let written = index.publish_note_outdated(|index| {\n        report.outdated = flagged(index, cfg, version)?;\n        report.outdated.retain(|r| pairs.iter().any(|p| p.newer.path == r.outdated_by));",
    "run": "cargo test -p cortex --lib outdated",
    "tests": [
      "a_scan_that_finishes_last_keeps_what_a_later_scan_judged"
    ]
  },
  {
    "break": "a scan leaves the swap out",
    "file": "cortex/src/outdated.rs",
    "old": "        Ok(report.outdated.clone())",
    "new": "        Ok(Vec::new())",
    "run": "cargo test -p cortex --lib outdated",
    "tests": [
      "a_clear_during_a_scan_lands_before_the_swap"
    ]
  },
  {
    "break": "the swap takes the write lock only at its first write",
    "file": "vault/src/search/outdated.rs",
    "old": "TransactionBehavior::Immediate",
    "new": "TransactionBehavior::Deferred",
    "run": "cargo test -p vault --features vec --lib search::outdated",
    "tests": [
      "no_other_connection_writes_between_the_derivation_and_the_swap"
    ]
  },
  {
    "break": "the old flags go before the derivation, outside the transaction",
    "file": "vault/src/search/outdated.rs",
    "old": "        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;\n        let rows = derive(self)?;",
    "new": "        self.conn.execute(\"DELETE FROM note_outdated\", [])?;\n        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;\n        let rows = derive(self)?;",
    "run": "cargo test -p vault --features vec --lib search::outdated",
    "tests": [
      "a_derivation_that_fails_leaves_the_flags_alone"
    ]
  }
]
```

### 2. A zero interval panicked the cortex daemon
- **Finding:** `tokio::time::interval` asserts a period above 0, and the daemon builds every interval whether or not its feature is on.
- **Fix:** config load refuses 0 for all nine keys and names the key: `Config::daemon_intervals`, `check_daemon_intervals`. The explicit `--config` file, `~/.config/sb/cortex.yml` and the service config all go through it. `embed.cadence-secs` and `daemon.poll-interval` are two of the nine, though neither is named `interval-secs`.
- A second test counts the intervals `daemon.rs` builds, so a tenth one without a key fails.

```bite
[
  {
    "break": "daemon.poll-interval is not read",
    "file": "cortex/src/config.rs",
    "old": "(\"daemon.poll-interval\", self.daemon.poll_interval)",
    "new": "(\"daemon.poll-interval\", 1)",
    "run": "cargo test -p cortex --lib config::tests",
    "tests": [
      "a_zero_daemon_interval_is_refused_at_load_by_its_key"
    ]
  },
  {
    "break": "daemon.cold-interval-secs is not read",
    "file": "cortex/src/config.rs",
    "old": "(\"daemon.cold-interval-secs\", self.daemon.cold_interval_secs)",
    "new": "(\"daemon.cold-interval-secs\", 1)",
    "run": "cargo test -p cortex --lib config::tests",
    "tests": [
      "a_zero_daemon_interval_is_refused_at_load_by_its_key"
    ]
  },
  {
    "break": "embed.cadence-secs is not read",
    "file": "cortex/src/config.rs",
    "old": "(\"embed.cadence-secs\", self.embed.cadence_secs)",
    "new": "(\"embed.cadence-secs\", 1)",
    "run": "cargo test -p cortex --lib config::tests",
    "tests": [
      "a_zero_daemon_interval_is_refused_at_load_by_its_key"
    ]
  },
  {
    "break": "graph.graph-interval-secs is not read",
    "file": "cortex/src/config.rs",
    "old": "(\"graph.graph-interval-secs\", self.graph.graph_interval_secs)",
    "new": "(\"graph.graph-interval-secs\", 1)",
    "run": "cargo test -p cortex --lib config::tests",
    "tests": [
      "a_zero_daemon_interval_is_refused_at_load_by_its_key"
    ]
  },
  {
    "break": "graph.fact-interval-secs is not read",
    "file": "cortex/src/config.rs",
    "old": "(\"graph.fact-interval-secs\", self.graph.fact_interval_secs)",
    "new": "(\"graph.fact-interval-secs\", 1)",
    "run": "cargo test -p cortex --lib config::tests",
    "tests": [
      "a_zero_daemon_interval_is_refused_at_load_by_its_key"
    ]
  },
  {
    "break": "actions.association.interval-secs is not read",
    "file": "cortex/src/config.rs",
    "old": "                self.actions.association.interval_secs,",
    "new": "                1,",
    "run": "cargo test -p cortex --lib config::tests",
    "tests": [
      "a_zero_daemon_interval_is_refused_at_load_by_its_key"
    ]
  },
  {
    "break": "topics.interval-secs is not read",
    "file": "cortex/src/config.rs",
    "old": "(\"topics.interval-secs\", self.topics.interval_secs)",
    "new": "(\"topics.interval-secs\", 1)",
    "run": "cargo test -p cortex --lib config::tests",
    "tests": [
      "a_zero_daemon_interval_is_refused_at_load_by_its_key"
    ]
  },
  {
    "break": "outdated.interval-secs is not read",
    "file": "cortex/src/config.rs",
    "old": "(\"outdated.interval-secs\", self.outdated.interval_secs)",
    "new": "(\"outdated.interval-secs\", 1)",
    "run": "cargo test -p cortex --lib config::tests",
    "tests": [
      "a_zero_daemon_interval_is_refused_at_load_by_its_key"
    ]
  },
  {
    "break": "entities.discover-interval-secs is not read",
    "file": "cortex/src/config.rs",
    "old": "(\"entities.discover-interval-secs\", self.entities.discover_interval_secs)",
    "new": "(\"entities.discover-interval-secs\", 1)",
    "run": "cargo test -p cortex --lib config::tests",
    "tests": [
      "a_zero_daemon_interval_is_refused_at_load_by_its_key"
    ]
  },
  {
    "break": "the daemon builds an interval with no listed key",
    "file": "cortex/src/daemon.rs",
    "old": "    let mut outdated_interval =",
    "new": "    let _unlisted = tokio::time::interval(Duration::from_secs(7));\n    let mut outdated_interval =",
    "run": "cargo test -p cortex --lib config::tests",
    "tests": [
      "every_interval_the_daemon_builds_is_checked"
    ]
  },
  {
    "break": "the load path skips the check",
    "file": "cortex/src/config.rs",
    "old": "        config.check_daemon_intervals()?;\n",
    "new": "        let _ = config.check_daemon_intervals();\n",
    "run": "cargo test -p cortex --lib config::tests",
    "tests": [
      "a_zero_daemon_interval_is_refused_at_load_by_its_key"
    ]
  }
]
```

### 3. Extra rerank candidates vanished on sparse searches
- **Finding:** `rerank_within_budget` returned on a fused list of at most one note, before the extras joined it.
- **Fix:** the decision comes after `RerankInput::plan`. It fails open when the fused list has at most one note and no extra joined it. With no extras that is the old condition exactly, outcome tag included. One extra on an empty fused list is scored and served.
- **Callers:** none of them returns early on zero fused hits. The graph source proposes nothing there, because it is seeded from the fused head.

```bite
[
  {
    "break": "a short fused list returns before the extras join it",
    "file": "oracle/src/server/pipeline.rs",
    "old": "        if input_k == 0 {\n",
    "new": "        if fused_paths.len() <= 1 || input_k == 0 {\n",
    "run": "cargo test -p oracle --lib pipeline",
    "tests": [
      "a_fused_list_of_zero_or_one_note_is_still_reranked_with_its_extras",
      "a_sparse_search_that_fails_open_returns_no_extras",
      "a_filtered_search_serves_its_extras_when_the_vector_head_is_sparse"
    ]
  },
  {
    "break": "the test counts scored notes, so a lone extra and a one-slot head fail open",
    "file": "oracle/src/server/pipeline.rs",
    "old": "        if fused_paths.len() <= 1 && input.scored == fused_paths {",
    "new": "        if input.scored.len() <= 1 {",
    "run": "cargo test -p oracle --lib pipeline",
    "tests": [
      "a_fused_list_of_zero_or_one_note_is_still_reranked_with_its_extras",
      "a_short_list_that_gains_no_extra_fails_open_as_before"
    ]
  },
  {
    "break": "a short list with no extra is scored",
    "file": "oracle/src/server/pipeline.rs",
    "old": "        if fused_paths.len() <= 1 && input.scored == fused_paths {",
    "new": "        if fused_paths.is_empty() && input.scored == fused_paths {",
    "run": "cargo test -p oracle --lib pipeline",
    "tests": [
      "a_short_list_that_gains_no_extra_fails_open_as_before",
      "rerank_single_candidate_fails_open"
    ]
  },
  {
    "break": "an over-budget query returns the combined list",
    "file": "oracle/src/server/pipeline.rs",
    "old": "            return Ok(RerankOutcome::OverBudget(fused_paths));",
    "new": "            return Ok(RerankOutcome::OverBudget(input.scored));",
    "run": "cargo test -p oracle --lib pipeline",
    "tests": [
      "a_sparse_search_that_fails_open_returns_no_extras"
    ]
  }
]
```

### 4. Two races between scoring and lookup
- **Findings:** a note merged away after its list was read was still served. A transcript chunk re-embedded at the same index was scored on its new text.
- **Fix, tombstones:** a search drops the notes merged since, then resolves the rest, in one read snapshot opened after inference: `resolve_live_paths` for the explicit modes, and the stages after rerank in `run_pipeline_traced`. The check comes before `limit`, so the configured pipeline's page stays full. It also comes before the outdated filter, so a merged replacement does not cost the older note.
- **Fix, chunks:** `VectorHit` carries the winning row's `vector_hash`, and `embedding_row_text` requires it. A row that was replaced is a WARN, and the note is scored on its summary, as Phase 8 promised.
- **Why not one transaction per retrieval:** it would stay open across query embedding and the rerank, up to the rerank budget and a model load on the first query.
- `note_read` and `topic_map` still serve a tombstone. `resolve_note_paths` is unchanged for `topic_map`.
- **Cost:** `search_vector` p50 at 21,000 rows went from 18.9 and 19.2 ms to 20.6 and 21.2 ms (two release runs each).

```bite
[
  {
    "break": "a mode resolves its list without the second tombstone check",
    "file": "oracle/src/server/pipeline.rs",
    "old": "            let live = Self::drop_tombstones(db, paths)?;",
    "new": "            let live = paths;",
    "run": "cargo test -p oracle --lib pipeline",
    "tests": [
      "a_note_merged_while_a_mode_searches_is_not_served"
    ]
  },
  {
    "break": "the configured pipeline skips the tombstone check after rerank",
    "file": "oracle/src/server/pipeline.rs",
    "old": "                let live = Self::drop_tombstones(db, candidates)?;",
    "new": "                let live = candidates;",
    "run": "cargo test -p oracle --lib pipeline",
    "tests": [
      "a_note_merged_during_the_rerank_leaves_the_page_whole"
    ]
  },
  {
    "break": "the chunk text is read by index alone",
    "file": "vault/src/search/vector.rs",
    "old": "                   AND vector_hash = ?5\",",
    "new": "                   AND ?5 = ?5\",",
    "run": "cargo test -p vault -p oracle --features vault/vec --lib --no-fail-fast -- row_text matched",
    "tests": [
      "a_chunk_replaced_at_the_same_index_falls_back_to_the_summary",
      "row_text_is_the_named_row_of_the_active_model"
    ]
  },
  {
    "break": "a hit keeps the hash of the note's first row, not of the winner",
    "file": "vault/src/search/vector.rs",
    "old": "                    let hash = hash(lead.key())?;",
    "new": "                    let hash = lead.get().1.clone();",
    "run": "cargo test -p vault --features vec --lib search_vector",
    "tests": [
      "search_vector_names_the_row_that_won"
    ]
  },
  {
    "break": "the snapshot opens no transaction",
    "file": "vault/src/search.rs",
    "old": "        let tx = self.conn.unchecked_transaction()?;\n        let out = f();\n        tx.finish()?;",
    "new": "        let out = f();",
    "run": "cargo test -p vault --features vec --lib tombstone",
    "tests": [
      "a_read_snapshot_sees_no_commit_of_another_connection"
    ]
  },
  {
    "break": "tombstones_among names every listed note",
    "file": "vault/src/search/query.rs",
    "old": " AND path IN ({TOMBSTONE_PATHS})\"\n            ))?\n            .query_map(rusqlite::params_from_iter(paths)",
    "new": " AND path NOT IN (SELECT '{TOMBSTONE_PATHS:.0}')\"\n            ))?\n            .query_map(rusqlite::params_from_iter(paths)",
    "run": "cargo test -p vault --features vec --lib tombstone",
    "tests": [
      "tombstones_among_names_the_merged_notes_of_a_list"
    ]
  }
]
```

### 5. `sb doctor` called the serve log a stray backup
- **Finding:** `serve-log.db`, `-wal` and `-shm` were not on the list of files oracle owns.
- **Fix:** the list is built from the `vault::paths` helpers: `oracle_dir_allowed_files` in `sb/src/cli/checks.rs`, which replaces the constant. A dated copy of the eval cache still warns.

```bite
[
  {
    "break": "the serve log is not on the list",
    "file": "sb/src/cli/checks.rs",
    "old": "[vault::paths::oracle_db_path(), vault::paths::oracle_serve_log_path()]",
    "new": "[vault::paths::oracle_db_path()]",
    "run": "cargo test -p sb --lib cli::checks",
    "tests": [
      "oracles_own_files_are_no_strays_and_anything_else_is"
    ]
  },
  {
    "break": "the sidecars are not on the list",
    "file": "sb/src/cli/checks.rs",
    "old": "allowed.extend([format!(\"{db}-wal\"), format!(\"{db}-shm\"), db]);",
    "new": "allowed.extend([db]);",
    "run": "cargo test -p sb --lib cli::checks",
    "tests": [
      "oracles_own_files_are_no_strays_and_anything_else_is"
    ]
  },
  {
    "break": "nothing is a stray",
    "file": "sb/src/cli/checks.rs",
    "old": "            (!allowed.contains(&name)).then(",
    "new": "            (false && !allowed.contains(&name)).then(",
    "run": "cargo test -p sb --lib cli::checks",
    "tests": [
      "oracles_own_files_are_no_strays_and_anything_else_is"
    ]
  }
]
```

### Disclosures
- **Strict `parse_score` also reaches the answerability eval.** Phase 8 made it accept only a line that is one integer from 0 to 3. `sb oracle eval` grades answerability with the same parser, so a malformed reply there is now `judge-error`. Before, it became whatever integer came first.
- **Phase 9 did not use the decision row the plan names.** The plan makes the session-stratum confirm row decisive for Phases 7 and 9. Phase 9 was decided on flag correctness, with the all-query row as its guard, and its notes say strata decide nothing. Both the session-stratum row and the all-query row have zero variance on confirm, so the verdict stands.

## Review panel fixes

A review panel audited the five fixes above. It found one regression and four smaller items, fixed here.

- **Doctor lost an error on a zero interval.** Its config section only parsed the file, so it showed a config the daemon refuses as good, and the stop-budget check returned nothing. The config section now uses the daemon's loader (`cortex_config_finding`), and the stop budget is checked on a file with a zero interval too.
- **A zero interval stops every `sb cortex` command, not only the daemon.** That stays, except for `daemon --stop` and `daemon --status`, which build no interval (`Config::load_without_interval_check`). `--uninstall` still refuses.
- **`outdated-by` could name a merged note.** The field is now left out when the replacement is a tombstone. The older note stays.
- **Three breaks no test caught.** The vector mode had its own call to the tombstone check: every mode that ranks paths now shares one. The tombstone check now takes a `ReadSnapshot`, which only `SearchIndex::read_snapshot` makes, so calling it outside a snapshot does not compile. Doctor's call to the stray-file check has a test.

```bite
[
  {
    "break": "doctor does not see what the daemon refuses",
    "file": "sb/src/cli/checks.rs",
    "old": "cortex::config::Config::load_service_config(path)",
    "new": "cortex::config::Config::load_without_interval_check(Some(&path.to_path_buf()))",
    "run": "cargo test -p sb --lib cli::checks",
    "tests": [
      "a_zero_cortex_interval_is_an_error_and_hides_no_other"
    ]
  },
  {
    "break": "a zero interval hides the stop budget",
    "file": "sb/src/cli/checks/stop_timeout.rs",
    "old": "Config::load_without_interval_check(None)",
    "new": "Config::load(None)",
    "run": "cargo test -p sb --lib cli::checks",
    "tests": [
      "a_zero_cortex_interval_is_an_error_and_hides_no_other"
    ]
  },
  {
    "break": "daemon --stop and --status refuse a zero interval",
    "file": "sb/src/cli/cortex.rs",
    "old": "cortex::config::Config::load_without_interval_check(path)",
    "new": "cortex::config::Config::load(path)",
    "run": "cargo test -p sb --lib cli::cortex",
    "tests": [
      "only_daemon_stop_and_status_load_a_zero_interval"
    ]
  },
  {
    "break": "every command accepts a zero interval",
    "file": "sb/src/cli/cortex.rs",
    "old": "            _ => cortex::config::Config::load(path),",
    "new": "            _ => cortex::config::Config::load_without_interval_check(path),",
    "run": "cargo test -p sb --lib cli::cortex",
    "tests": [
      "only_daemon_stop_and_status_load_a_zero_interval"
    ]
  },
  {
    "break": "outdated-by names a merged note",
    "file": "oracle/src/server/pipeline.rs",
    "old": "                    outdated_by.retain(|_, by| !merged.contains(by));",
    "new": "                    let _ = merged;",
    "run": "cargo test -p oracle --lib pipeline",
    "tests": [
      "a_note_merged_during_the_rerank_leaves_the_page_whole"
    ]
  },
  {
    "break": "a ranked list resolves its tombstones",
    "file": "oracle/src/server/pipeline.rs",
    "old": "            let live = Self::drop_tombstones(db, paths)?;",
    "new": "            let live = paths;",
    "run": "cargo test -p oracle --lib pipeline",
    "tests": [
      "a_ranked_list_resolves_without_its_merged_notes",
      "a_note_merged_while_a_mode_searches_is_not_served"
    ]
  },
  {
    "break": "doctor never looks for stray files",
    "file": "sb/src/cli/checks.rs",
    "old": "        findings.extend(stray_oracle_file_findings(dir));",
    "new": "        let _ = dir;",
    "run": "cargo test -p sb --lib cli::checks",
    "tests": [
      "the_data_dir_section_reports_a_stray_oracle_file"
    ]
  }
]
```
