# Harvest: include archived clyde sessions

Branch: main

## Next action

Make `sb borg harvest` pass `--include-archived` to `clyde session export` on the bulk path, ship it, then rerun the forced re-harvest so the last 41 boilerplate notes get re-distilled.

## Why this exists

- The 90-day harvest digest (marquee `~scott-idler/what-90-days-of-claude-code-sessions-taught-us`) found that ~4% of harvested "lessons" restated the harness's subagent hand-back text ("no user authority" / "permission laundering").
- clyde v0.29.1 fixed the source: it indexes a subagent report from `origin.handbackReportText`, without the harness wrapper (tatari-tv/clyde PR #143, https://github.com/tatari-tv/clyde/pull/143). New notes are clean.
- The existing notes needed a re-distill. On 2026-12-21, on ripr, `sb borg harvest --since 2026-07-23 --force --live` published 282 threads, rejected 3156, failed 0. Affected session notes dropped from 99 to 43.
- Of the 43 left:
  - 2 are legitimate lessons about a peer session asking to act after a denial: `notes/cargo-target-orphan-sweep-three-phase-rollout.md`, `notes/described-tag-classification-phase0-to-8.md`. Leave them.
  - 41 come from archived sessions (all `host: desk`, `archived: true`, with a `staged-path`). Harvest never saw them, so `--force` could not reach them.

## Root cause

- `ClydeExportReader::export_bulk` in `borg/src/harvest/reader.rs` builds the `clyde session export` args from `--cursor`, `--since`, `--limit` and `--dormant-after` only. It never passes `--include-archived`.
- clyde's bulk export drops archived rows unless that flag is set (`clyde/sessions/src/db/query.rs`, the `include_archived` filter in `Db::export`).
- The single-record path already works for archived sessions. `clyde session export --id <archived-id> --with-body` returns a `body` read from the staged copy under `~/.local/share/clyde/staged/<id>/`.
- **No clyde change is needed.** The work is all in second-brain.

## Read first

1. `borg/src/harvest/reader.rs`: `ExportReader` trait, `ClydeExportReader::export_bulk`, `export_with_body`
2. `borg/src/harvest.rs`: `run_with` (the `export_bulk` call site, cursor vs `--since` selection) and `plan_harvest`
3. `borg/src/harvest/contract.rs`: `SessionRecord.archived`, `parse_export`
4. `borg/src/harvest/` tests that stub `ExportReader` (they must keep compiling if the trait signature changes)
5. `clyde session export --help` for the flag's exact contract

## Decision for the receiver

Should archived rows be included on every run, or only on a deliberate backfill (`--since` / `--force`)?

- Always: simplest, and the nightly cursor run would also pick up a session archived before harvest saw it. Check that the watermark and the already-published check stop archived, already-harvested sessions from being re-selected.
- Backfill only: smaller change to steady-state behavior, but it adds a second code path.
- Prove whichever you pick with `--dry-run` before and after: the selected count on a cursor run must not jump.

## Tests (must bite)

- Unit test on the arg builder: `export_bulk` args contain `--include-archived` (in the cases you chose).
- Break it (drop the push), watch the test go red, restore. Paste the red output into the commit or notes.
- `otto ci` green.

## Ship and prove it live

- second-brain is ungated: `/plan:release` takes the shipit path (`bump release`, which pushes, waits for CI, tags and runs `otto deploy`).
- On ripr, confirm `sb --version` shows the new version.
- Dry-run: `sb borg harvest --since 2026-07-23 --force --dry-run`. The selected count should rise above 282, and the archived desk session ids should appear as selected.
- Live: load secrets first, because a plain shell has no `ANTHROPIC_API_KEY` (the harvest unit uses its own env-bootstrap):
  `eval "$(manifest -C ~/repos/scottidler/keep/manifest.yml secrets env)"`, then `sb borg harvest --since 2026-07-23 --force --live`
- Acceptance probe: this count must drop from 43 to 2 (the two legitimate notes above):

```
cd ~/repos/scottidler/obsidian && rg -l -i "no user authority|permission laundering" notes inbox | xargs rg -l "^type: session" | wc -l
```

## Probes for the claims above

- Bulk export hides archived rows: this prints 0, and 1 with `--include-archived` added (match on the field, not a raw `rg`, because the id also appears inside other sessions' prompts):
  `clyde session export --since 2026-07-23 | jq '[.sessions[] | select(.["session-id"]=="000985e0-d095-4606-8bdd-882c8bcf099d")] | length'`
- Archived body is readable: `clyde session export --id 000985e0-d095-4606-8bdd-882c8bcf099d --with-body --max-body-bytes 2000 | head`
- Harvest never passes the flag: `rg -n "include-archived" borg/src/harvest` returns nothing.

## Time-sensitive

- The 41 archived transcripts survive only as clyde staged copies on ripr. If clyde's staged retention reaps them, they can't be re-distilled.
- No uncommitted work in second-brain at write time (HEAD `17fce89`, v0.22.5).
- The 2026-12-21 run's log and id lists were in a session scratchpad and are gone. Regenerate the list with the acceptance probe.

## Suggested skills

- `plan:release` for the ship
- `handoff` to resume from this doc
