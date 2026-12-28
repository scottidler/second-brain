# sb — Unified CLI (Composition Root)

> Read before touching `sb/`. Parent: `../CLAUDE.md`.

## Purpose

`sb` is the only binary in the workspace. It unifies the lib-only crates (borg, cortex, oracle) under one CLI and threads versions into them. Subcommands dispatch to library entry points; `status` / `doctor` / `bootstrap` are standalone. It owns the workspace's only `build.rs` (emits `BUILD_VERSION`). **The CLI is the only place `println!`/`eprintln!` are allowed** — libraries return typed data; `sb` formats and prints.

## Entry Points

- `main.rs::main()` — eyre hook → `Cli` parse → logger init → dispatch.
- `cli.rs`: `Cli` (clap root, `version = env!("BUILD_VERSION")`), `Cmd` (subcommand enum: Borg, Cortex, Oracle, Status, Doctor, Bootstrap), `Cmd::run()` (async dispatch).
- `build.rs` — `BUILD_VERSION` from `git describe --tags --always`.

## Command Modules (`src/cli/`)

- `borg.rs` (+`cli/borg/`) — Daemon, Ingest (`sb borg ingest [OPTIONS] [TARGETS]...`: 1+ items, each an `http(s)` URL or a URL-list file (one URL per line, blank and `#` lines skipped, expanded in place; `-` reads the list from stdin), plus repeatable `--file <FILE>` content files (image, pdf, document, audio) ingested as notes, or `--clipboard` (conflicts with TARGETS and `--file`); a positional content file is an error pointing at `--file`; `-t` is greedy so it goes after the targets; `--note` applies to URLs only, never with `--file`; orchestration is `borg::ingest_targets`, `sb` prints one line per target plus the `batch <id>:` line; exit 0 every target ok and seal accepted, 1 any target or the seal failed, 2 usage or classification error with nothing submitted, returned as `ExitWith`), Note, Hotkey, Extension, Migrate, Audit, Log, Queue (`sb borg queue`: `borg::queue::fetch` -> `output::emit`), ChannelSearch (`sb borg channel-search <@HANDLE> <QUERY> [--limit N] [--format]`: runs `borg::youtube::search_channel` in-process on this machine, not through the daemon, -> `output::emit`), Wait (`sb borg wait`, `cli/borg/wait.rs`: pins the plain-`/queue` batch id, polls `?batch=<id>` every 2s under one monotonic `--timeout` deadline; pure `decide(snapshot, deadline_reached)` is the exit table 0/3/4/5, returned as `ExitWith`; prints only the final snapshot), Distill (`sb borg distill <URL> [--output DIR]`: `borg::distill` returns `DistillRun { dir, trace_id, note, failure }` and `sb` prints DIR then the note path; exit 0 succeeded and every file written, 1 any error (no daemon, no `distill` feature, non-empty `--output`, download error, rejected manifest path, poll ceiling; stderr names the trace id), 2 clap usage, 3 the trace failed after its partial files were written, returned as `ExitWith(3)`), Reingest, … → borg lib.
- `cortex.rs` — Classify, Lint, Link, Intel, State, Daemon, Migrate, Sweep, Summarize, Embed, Graph, Topics (`sb cortex topics [--train [--k N] [--seed N] | --clear] [--format]`: `cortex::topics::run` -> `output::emit`; `--k`/`--seed` require `--train`, `--clear` conflicts with it; exit 0 on success including `status: absent`, 1 on `status: stale` without `--train` (report printed, then `SilentFailure`) or any error: a pending note under `--train`, `n < k`, a bad row, corrupt topic state), Outdated (`sb cortex outdated [--clear] [--format]`: `cortex::outdated::run` -> `output::emit`; exit 1 when a judge call gave no label, report printed first), … → cortex lib (after-help checks `fabric` availability).
- `oracle.rs`: Eval (`sb oracle eval`: `oracle::eval::run`; `--metric ndcg|chunk-aware`, where `chunk-aware` needs `--compare-db` or `--compare-config`), Serve, Index, Stats (prints "By tag (top 20)" plus the true "Distinct tags" count; the old "By domain" block is gone with the facet), Call (`--list`, `--json`), Log (`sb oracle log [--since <WHEN>] [--gaps] [--format]`: `oracle::log` -> `output::emit`; `--since` is parsed by `borg::receipts::parse_since`, as for `sb borg log`; a missing serve log exits 1); width-aware tool-list formatting; exit codes via `outcome_is_failure`.
- `bootstrap.rs`, `status.rs`, `doctor.rs`, `checks.rs` (+`checks/cpu.rs`: the `cpu` doctor section, resolved backend per consumer, read-only pin; `checks/signal.rs`: the `signal` section, link state and the messages borg could not read; `checks/topics.rs`: the `topics` section via `SearchIndex::peek_topics`, a read-only connection that never migrates: status, generation, age, assigned / in-scope, mean cosine since the train beside `train-mean-cosine`; Warn on `Stale` naming `sb cortex topics --train`, `Absent` is Info) — setup + health.

## Contracts & Invariants

- **Version threading:** `env!("BUILD_VERSION")` / `env!("CARGO_PKG_VERSION")` are passed into libs at init (e.g. `borg::serve_init(config, env!("BUILD_VERSION"))`, `extension::stage(…, env!("CARGO_PKG_VERSION"), …)`). Libraries never call `env!` for these.
- **Errors:** eyre hook installed before parse; libs return `eyre::Result`; `sb` formats.
- **Exit codes:** decided only in `main.rs`'s one match via `error::exit_code`: `ExitWith(n)` -> n, `SilentFailure` -> 1, other errors -> eyre print + 1. Clap's usage-error exit 2 happens in `Cli::parse()` before that match. Never `std::process::exit` in a command.
- **Stdio belongs to `sb`** — libs must not print directly.

## Patterns

- **Add a subcommand:** add a `Cmd` variant → create `src/cli/<name>.rs` with a `<Name>Cli`/`<Name>Args` struct + `pub async fn run(self) -> Result<()>` → add a dispatch arm in `Cmd::run()` → `pub mod` declare it.

## Module Map

- `main.rs`, `lib.rs`, `cli.rs`, `error.rs` (+`error/`), `logger.rs`, `build.rs`.
- `cli/`: `borg.rs`, `cortex.rs`, `oracle.rs`, `bootstrap.rs`, `status.rs`, `doctor.rs`, `checks.rs`, `output.rs` (+`output/`: `emit(&T, Option<Format>)`, yaml on a TTY, json piped, `--format` override).
