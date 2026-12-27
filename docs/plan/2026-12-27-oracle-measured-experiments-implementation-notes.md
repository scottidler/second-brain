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
