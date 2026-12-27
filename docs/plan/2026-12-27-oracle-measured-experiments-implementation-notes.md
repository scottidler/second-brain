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
