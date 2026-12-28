use eyre::{Context, Result};
use std::path::Path;

mod migrate;

#[cfg(test)]
mod tests;

#[derive(clap::Args)]
pub struct BootstrapArgs {
    /// Skip the embedding model prefetch (network-light bootstrap on install machines without GPU/disk budget).
    #[arg(long)]
    pub skip_prefetch_model: bool,

    /// Skip registering systemd units. Useful on machines that already have
    /// per-machine drop-ins in place that bootstrap shouldn't overwrite.
    #[arg(long)]
    pub skip_systemd: bool,

    /// Migrate legacy config layout (~/.config/{borg,cortex,obsidian-cortex,oracle,second-brain})
    /// into the unified ~/.config/sb/ layout. Safe to run repeatedly; copies legacy files only when
    /// the new location is empty, refuses on byte differences, never deletes the legacy directory.
    #[arg(long)]
    pub migrate: bool,

    /// Preview (default) or, with `--apply`, delete legacy config directories
    /// (~/.config/{borg,cortex,obsidian-cortex,oracle,second-brain}) that
    /// have already been migrated into ~/.config/sb/. Fail-closed per
    /// directory: refuses (and names the file) if anything beyond the
    /// migrated files, `patterns/*.md`, and the `.migrated-to-sb` marker is
    /// present. Standalone action - runs no other bootstrap step.
    #[arg(long)]
    pub prune_legacy_config: bool,

    /// Perform the deletion instead of previewing it. Only meaningful with
    /// `--prune-legacy-config`.
    #[arg(long)]
    pub apply: bool,

    /// Sign + install the Firefox capture extension after standard bootstrap.
    /// First run on a machine: requires sudo for the policy-file write.
    /// Subsequent runs are unattended; pair with `otto deploy` for auto-refresh.
    #[arg(long)]
    pub extension: bool,

    /// Refresh shipped shared YAMLs (canonical-tags, tag-mapping) and the
    /// patterns directory from the binary's embedded copies, overwriting any
    /// operator edits. Per-host templates (borg.yml, cortex.yml, oracle.yml)
    /// and GENERATED state (tag-proposals.yml, glossary.yml) are still
    /// write-if-missing under --force - the first hold per-host config, the
    /// second are produced by `sb cortex sweep` and `sb cortex concept-promote`
    /// and would be reverted by every `otto deploy` if --force reclaimed them.
    #[arg(long)]
    pub force: bool,
}

pub(crate) const BORG_TEMPLATE: &str = include_str!("../../../config/templates/borg.yml.example");
pub(crate) const CORTEX_TEMPLATE: &str = include_str!("../../../config/templates/cortex.yml.example");
pub(crate) const ORACLE_TEMPLATE: &str = include_str!("../../../config/templates/oracle.yml.example");

pub(crate) const CANONICAL_TAGS_YML: &str = include_str!("../../../config/canonical-tags.yml");
pub(crate) const TAG_MAPPING_YML: &str = include_str!("../../../config/tag-mapping.yml");
pub(crate) const TAG_PROPOSALS_YML: &str = include_str!("../../../config/tag-proposals.yml");
pub(crate) const GLOSSARY_YML: &str = include_str!("../../../config/glossary.yml");

/// Custom fabric patterns shipped with sb. Embedded byte-for-byte; the
/// explicit list (rather than `include_dir!`) makes adding a pattern a
/// deliberate code change reviewable in a PR.
///
/// Public consumer's install verb writes these to
/// `vault::paths::patterns_dir()`; doctor's drift check reads them back.
pub(crate) const PATTERNS: &[(&str, &str)] = &[
    ("condense.md", include_str!("../../../borg/patterns/condense.md")),
    (
        "distill-article.md",
        include_str!("../../../borg/patterns/distill-article.md"),
    ),
    (
        "distill-article-chunk.md",
        include_str!("../../../borg/patterns/distill-article-chunk.md"),
    ),
    (
        "distill-article-reduce.md",
        include_str!("../../../borg/patterns/distill-article-reduce.md"),
    ),
    (
        "distill-image.md",
        include_str!("../../../borg/patterns/distill-image.md"),
    ),
    (
        "distill-repo.md",
        include_str!("../../../borg/patterns/distill-repo.md"),
    ),
    (
        "distill-thread.md",
        include_str!("../../../borg/patterns/distill-thread.md"),
    ),
    (
        "distill-thread-chunk.md",
        include_str!("../../../borg/patterns/distill-thread-chunk.md"),
    ),
    (
        "distill-thread-reduce.md",
        include_str!("../../../borg/patterns/distill-thread-reduce.md"),
    ),
    (
        "distill-video.md",
        include_str!("../../../borg/patterns/distill-video.md"),
    ),
    (
        "distill-video-chunk.md",
        include_str!("../../../borg/patterns/distill-video-chunk.md"),
    ),
    (
        "distill-video-reduce.md",
        include_str!("../../../borg/patterns/distill-video-reduce.md"),
    ),
    (
        "distill-voicenote.md",
        include_str!("../../../borg/patterns/distill-voicenote.md"),
    ),
    (
        "distill-voicenote-chunk.md",
        include_str!("../../../borg/patterns/distill-voicenote-chunk.md"),
    ),
    (
        "distill-voicenote-reduce.md",
        include_str!("../../../borg/patterns/distill-voicenote-reduce.md"),
    ),
    (
        "distill-session.md",
        include_str!("../../../borg/patterns/distill-session.md"),
    ),
    (
        "distill-session-chunk.md",
        include_str!("../../../borg/patterns/distill-session-chunk.md"),
    ),
    (
        "distill-session-reduce.md",
        include_str!("../../../borg/patterns/distill-session-reduce.md"),
    ),
    (
        "obsidian-tags.md",
        include_str!("../../../borg/patterns/obsidian-tags.md"),
    ),
    (
        "obsidian-note.md",
        include_str!("../../../borg/patterns/obsidian-note.md"),
    ),
    (
        "obsidian-youtube-slides.md",
        include_str!("../../../borg/patterns/obsidian-youtube-slides.md"),
    ),
    (
        "eval-cluster-failures.md",
        include_str!("../../../borg/patterns/eval-cluster-failures.md"),
    ),
    (
        "extract-entities.md",
        include_str!("../../../borg/patterns/extract-entities.md"),
    ),
    (
        "extract-triples.md",
        include_str!("../../../borg/patterns/extract-triples.md"),
    ),
    (
        "extract-repos-touched.md",
        include_str!("../../../borg/patterns/extract-repos-touched.md"),
    ),
    (
        "judge-claims.md",
        include_str!("../../../borg/patterns/judge-claims.md"),
    ),
    (
        "judge-distillation.md",
        include_str!("../../../borg/patterns/judge-distillation.md"),
    ),
    (
        "judge-outdated.md",
        include_str!("../../../borg/patterns/judge-outdated.md"),
    ),
    (
        "judge-relevance.md",
        include_str!("../../../borg/patterns/judge-relevance.md"),
    ),
    (
        "synth-capture-intent.md",
        include_str!("../../../borg/patterns/synth-capture-intent.md"),
    ),
    (
        "weekly-digest.md",
        include_str!("../../../borg/patterns/weekly-digest.md"),
    ),
];

pub async fn run(args: BootstrapArgs) -> Result<()> {
    if args.prune_legacy_config {
        let report = migrate::prune_legacy(args.apply).context("prune legacy config directories")?;
        if report.lines.is_empty() {
            println!("No migrated legacy config directories found.");
        }
        for line in &report.lines {
            println!("{line}");
        }
        if !args.apply {
            println!();
            println!("Dry run only; rerun with --apply to delete.");
        }
        return Ok(());
    }

    // Auto-migrate on first invocation that detects a legacy directory, unless
    // --migrate was passed explicitly (which forces it regardless of detection).
    if args.migrate || migrate::legacy_detected() {
        println!("Detected legacy config layout - migrating into ~/.config/sb/...");
        let report = migrate::migrate_legacy_layout().context("migrate legacy config layout")?;
        for line in &report.lines {
            println!("{line}");
        }
        if report.had_conflicts {
            eyre::bail!(
                "migration refused due to byte differences with existing ~/.config/sb/ files - \
                 resolve manually then rerun"
            );
        }
        println!();
    }

    extract_canonical_assets(args.force)?;

    if !args.skip_systemd {
        println!();
        println!("Installing systemd units...");
        register_systemd_units().await?;
    }

    if !args.skip_prefetch_model {
        println!();
        println!("Prefetching embedding model (this can take ~1-2 minutes on first run)...");
        prefetch_embedding_model()?;
    }

    if args.extension {
        println!();
        println!("Installing Firefox capture extension (sudo required for first policy write)...");
        install_extension()?;
    }

    println!();
    println!("\u{2705} Bootstrap complete. Run `sb status` to see live state.");
    Ok(())
}

fn install_extension() -> Result<()> {
    let version = env!("CARGO_PKG_VERSION");
    let repo_root = borg::extension::repo_root().context("locate repo root for extension install")?;
    let config = borg::config::load_config(None).context("load borg config for extension install")?;
    let opts = borg::extension::install::InstallOpts::default();
    let result = borg::extension::install::run(&repo_root, &config, opts, version).context("extension install")?;
    if let Some(xpi) = &result.xpi_path {
        println!("signed: {}", xpi.display());
    }
    if let Some(policy) = &result.policy_path {
        let verb = if result.policy_changed { "updated" } else { "current" };
        println!("policy {}: {}", verb, policy.display());
    }
    println!(
        "Firefox capture extension installed; the daily-use loop is now `bump && otto deploy` \
         (auto-refresh via the otto deploy hook)."
    );
    Ok(())
}

/// Extract every embedded canonical asset to `~/.config/sb/`. Two sets are
/// always write-if-missing, `force` or not: per-host templates (borg.yml,
/// cortex.yml, oracle.yml), which hold per-host config, and GENERATED state
/// (tag-proposals.yml, glossary.yml), which the machine produces and an
/// always-write would silently revert on every `otto deploy`. Shipped shared
/// YAMLs (canonical-tags, tag-mapping) and patterns honor `force`:
/// write-if-missing by default, always-write under `--force`.
///
/// Pulled out of `run` so unit tests can exercise the extraction in
/// isolation against an `XDG_CONFIG_HOME` tempdir.
pub(crate) fn extract_canonical_assets(force: bool) -> Result<()> {
    let targets = [
        ("borg", vault::paths::borg_config(), BORG_TEMPLATE),
        ("cortex", vault::paths::cortex_config(), CORTEX_TEMPLATE),
        ("oracle", vault::paths::oracle_config(), ORACLE_TEMPLATE),
    ];
    for (name, path, template) in &targets {
        write_if_missing(name, path, template)?;
    }

    // Machine-generated state. `sb cortex sweep` writes tag-proposals.yml and
    // `sb cortex concept-promote` writes glossary.yml, so an always-write here
    // means every `otto deploy` (which runs `sb bootstrap --force`) resets the
    // proposal queue to `proposals: []` and reverts every concept promotion.
    // A fresh machine still gets the seed; an existing one keeps its state.
    let generated = [
        ("tag-proposals", vault::paths::tag_proposals(), TAG_PROPOSALS_YML),
        ("glossary", vault::paths::glossary(), GLOSSARY_YML),
    ];
    for (name, path, contents) in &generated {
        write_if_missing(name, path, contents)?;
    }

    let shared = [
        ("canonical-tags", vault::paths::canonical_tags(), CANONICAL_TAGS_YML),
        ("tag-mapping", vault::paths::tag_mapping(), TAG_MAPPING_YML),
    ];
    for (name, path, contents) in &shared {
        if force {
            write_always(name, path, contents)?;
        } else {
            write_if_missing(name, path, contents)?;
        }
    }

    let patterns_dir = vault::paths::patterns_dir();
    std::fs::create_dir_all(&patterns_dir)
        .with_context(|| format!("create patterns dir: {}", patterns_dir.display()))?;
    for (filename, contents) in PATTERNS {
        let path = patterns_dir.join(filename);
        if force {
            write_always(filename, &path, contents)?;
        } else {
            write_if_missing(filename, &path, contents)?;
        }
    }

    Ok(())
}

fn write_if_missing(name: &str, path: &Path, template: &str) -> Result<()> {
    if path.exists() {
        println!("\u{2139}\u{fe0f}  {name}: already present at {}", path.display());
        return Ok(());
    }
    let parent = path
        .parent()
        .ok_or_else(|| eyre::eyre!("config path has no parent: {}", path.display()))?;
    std::fs::create_dir_all(parent).with_context(|| format!("create parent dir for {name}: {}", parent.display()))?;
    std::fs::write(path, template).with_context(|| format!("write {name} template to {}", path.display()))?;
    println!("\u{2705} {name}: wrote template -> {}", path.display());
    Ok(())
}

fn write_always(name: &str, path: &Path, contents: &str) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| eyre::eyre!("config path has no parent: {}", path.display()))?;
    std::fs::create_dir_all(parent).with_context(|| format!("create parent dir for {name}: {}", parent.display()))?;
    std::fs::write(path, contents).with_context(|| format!("write {name} to {}", path.display()))?;
    println!("\u{2705} {name}: refreshed from embedded copy -> {}", path.display());
    Ok(())
}

async fn register_systemd_units() -> Result<()> {
    let borg_config = borg::config::load_config(None).context("load borg config for daemon install")?;
    let borg_install = borg::opts::DaemonOpts {
        install: true,
        uninstall: false,
        reinstall: false,
        start: false,
        stop: false,
        restart: false,
        status: false,
    };
    let borg_outcome = borg::daemon(borg_config, borg_install)
        .await
        .context("borg daemon --install")?;
    match &borg_outcome {
        borg::DaemonOutcome::Installed { unit_path } | borg::DaemonOutcome::Reinstalled { unit_path } => {
            println!("Wrote {}", unit_path.display());
            println!("Service installed and started.");
        }
        _ => println!("borg daemon: unexpected outcome from --install ({borg_outcome:?})"),
    }

    let cortex_config = cortex::config::Config::load(None).context("load cortex config for daemon install")?;
    // NEVER pass the CWD as the cli_override. `resolve_vault_root` returns an
    // override before it looks at config, so `Some(&cwd)` made `sb bootstrap`
    // bake whatever directory it was run from into the unit's `--vault`,
    // silently beating `vault.root-path`. On 2026-08-15 a bootstrap run from
    // inside this repo wrote `--vault <second-brain checkout>`; cortex then
    // governed its own source tree as a vault and rewrote 203 files (every
    // pattern, the eval fixtures, and the AGENTS.md files, which the naming
    // lint also renamed to lowercase).
    //
    // The comment this replaces argued the daemon "re-resolves via --vault at
    // start time", which is exactly the problem: the wrong path is what got
    // written into the unit. Pass None so config wins, and let the marker-gated
    // CWD fallback inside the resolver handle a config-less install. A failure
    // to resolve is now fatal rather than silently CWD, because writing a unit
    // that points somewhere arbitrary is worse than not writing one.
    let cortex_vault = cortex_config
        .vault_root(None)
        .context("resolve cortex vault root for daemon install (set vault.root-path in cortex.yml)")?;
    let cortex_install = cortex::opts::DaemonOpts {
        install: true,
        uninstall: false,
        start: false,
        stop: false,
        status: false,
    };
    let outcome = cortex::daemon::run(&cortex_vault, &cortex_config, &cortex_install)
        .await
        .context("cortex daemon --install")?;
    for line in &outcome.lines {
        println!("{line}");
    }

    // The nightly harvest timer (design doc 2026-07-20 harvest-completion):
    // unit-writing is scoped to `sb bootstrap` ONLY, never
    // `otto deploy` (which stays restart-only). Re-loaded rather than reused
    // because `borg_config` above was already consumed by-value by
    // `borg::daemon(borg_config, ...)`.
    log::debug!("register_systemd_units: installing sb-harvest.{{service,timer}}");
    let harvest_config = borg::config::load_config(None).context("load borg config for harvest timer install")?;
    for line in borg::harvest::timer::install(&harvest_config)? {
        println!("{line}");
    }

    // The daily eval timer and the weekly report timer: the same units-then-enable shape, but this one is
    // enabled here (`enable --now`) because nothing else would turn it on.
    // A config that cannot render the units (llm.api-keys named but no
    // eval.env-bootstrap) fails the bootstrap, loudly, after every other unit
    // has landed.
    log::debug!("register_systemd_units: installing sb-eval.{{service,timer}}");
    let eval_config = borg::config::load_config(None).context("load borg config for eval timer install")?;
    for line in borg::eval::timer::install(&eval_config)? {
        println!("{line}");
    }
    for args in borg::eval::timer::enable_commands() {
        run_systemctl(&args)?;
    }
    println!(
        "Enabled and started {} and {}",
        borg::eval::timer::EVAL_TIMER,
        borg::eval::timer::REPORT_TIMER
    );

    Ok(())
}

/// Run `systemctl <args>` and fail with its stderr when it exits non-zero.
fn run_systemctl(args: &[String]) -> Result<()> {
    let out = std::process::Command::new("systemctl")
        .args(args)
        .output()
        .with_context(|| format!("failed to run systemctl {}", args.join(" ")))?;
    if !out.status.success() {
        eyre::bail!(
            "systemctl {} failed ({}): {}",
            args.join(" "),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

fn prefetch_embedding_model() -> Result<()> {
    // Warm the embedding cache via cortex's dedicated prefetch entry, for the
    // backend cortex.yml's `embed.backend` resolves to on this CPU. Returns
    // the resolved model name; bootstrap prints it so the operator sees
    // exactly which model was fetched.
    let cortex_config = cortex::config::Config::load(None).context("load cortex config for model prefetch")?;
    let resolved = cortex::embed::prefetch(None, cortex_config.embed.backend).context("prefetch embedding model")?;
    println!("Prefetched embedding model {resolved}.");
    Ok(())
}
