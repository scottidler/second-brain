//! Shared test utilities for creating isolated mini-vaults.
//!
//! Every test that needs a vault gets its own `TestVault` in a fresh tmpdir.
//! The fixture creates a realistic set of notes covering all the cases our
//! modules need to validate: good notes, bad names, missing frontmatter,
//! alias tags, broken links, duplicates, scope-tagged notes, etc.

#![cfg(test)]

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Suite-wide lock for every test (in ANY module of this crate's test
/// binary) that either mutates the process-global `XDG_CONFIG_HOME` env var,
/// or calls a code path that resolves the REAL `XDG_CONFIG_HOME`-relative
/// canonical-tag/tag-mapping assets - `crate::startup::validate_canonical_assets`
/// and everything that calls it (`intel::run`, `sweep::run`/`migrate`/
/// `scan_proposals`, `classify::run`, and `daemon::configured_actions` when
/// `intel`/`sweep` are among the enabled actions).
///
/// `cargo test` runs a crate's unit tests on multiple threads by default.
/// `startup/tests.rs` previously guarded its own env mutation with a
/// *private* `static ENV_LOCK` that nothing outside that file could acquire,
/// so any other test resolving the same env var mid-mutation raced it: a
/// transient `validate_canonical_assets` failure with no relation to the
/// code under test (cortex-daemon-oscillation-loop design doc). Every affected test - in
/// `startup/tests.rs`, `sweep/tests.rs`, and `daemon/tests.rs` - now acquires THIS shared lock instead of a
/// per-file private one, closing the race suite-wide.
pub static ENV_LOCK: Mutex<()> = Mutex::new(());

/// Acquire [`ENV_LOCK`] without propagating poisoning.
///
/// `ENV_LOCK.lock().expect("env lock")` turns ONE failing test into every
/// later test that touches the env var also failing, with `PoisonError`
/// instead of the real cause. That is exactly what happened the first time
/// CI ran in a clean container: three `daemon::tests` failed for a real
/// reason and eight `startup`/`sweep` tests then failed for no reason at
/// all, burying the actual defect. The lock guards an `()` - there is no
/// state to corrupt - so recovering the guard is always safe.
pub fn lock_env() -> std::sync::MutexGuard<'static, ()> {
    ENV_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Redirect `XDG_CONFIG_HOME` at a temp dir, restoring it on drop.
pub struct EnvGuard {
    key: &'static str,
    original: Option<std::ffi::OsString>,
}

impl EnvGuard {
    pub fn set(key: &'static str, value: &Path) -> Self {
        let original = std::env::var_os(key);
        // SAFETY: intentional env mutation for path-resolution tests, held
        // under `lock_env()` so no other test reads the var mid-mutation.
        unsafe { std::env::set_var(key, value) };
        Self { key, original }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        // SAFETY: restore env to avoid leaking state into later tests.
        unsafe {
            match self.original.take() {
                Some(v) => std::env::set_var(self.key, v),
                None => std::env::remove_var(self.key),
            }
        }
    }
}

/// A private `XDG_CONFIG_HOME` holding valid canonical-tag assets.
///
/// `crate::startup::validate_canonical_assets` resolves
/// `config_root()/canonical-tags.yml` and `tag-mapping.yml`, and so does
/// everything that calls it: `intel::run`, `sweep::run`/`migrate`/
/// `scan_proposals`, and `classify::run`. Tests that let those resolve to the
/// developer's REAL `~/.config/sb/` pass only on a machine where
/// `sb bootstrap` has run, and fail in any clean checkout or container. Hold
/// one of these instead: the assets are minimal but valid, so the validation
/// passes on its own terms rather than on machine state.
///
/// Keep the binding alive for the whole test (`let _cfg = ...`, never `let _ =`),
/// and take `lock_env()` first.
pub struct HermeticConfigHome {
    _dir: tempfile::TempDir,
    _guard: EnvGuard,
}

pub fn hermetic_config_home() -> HermeticConfigHome {
    let dir = tempfile::tempdir().expect("config home tmpdir");
    let sb = dir.path().join("sb");
    fs::create_dir_all(&sb).expect("create config root");
    // A small but REAL vocabulary, not `tags: {}`. Classification is
    // tags-first now: an empty vocabulary makes every note unclassifiable, so
    // an empty one would silently turn every classify assertion in every
    // hermetic test into "held for review" rather than exercising the path
    // under test. These are the tags the daemon and classify fixtures use.
    fs::write(
        sb.join("canonical-tags.yml"),
        "max-per-note: 7
tags:
  tech:
    - rust
    - cli
    - programming
    - kubernetes
  ai:
    - ai
    - llm
",
    )
    .expect("write canonical-tags.yml");
    fs::write(
        sb.join("tag-mapping.yml"),
        "{}
",
    )
    .expect("write tag-mapping.yml");
    let guard = EnvGuard::set("XDG_CONFIG_HOME", dir.path());
    HermeticConfigHome {
        _dir: dir,
        _guard: guard,
    }
}

use crate::config::{
    ActionsConfig, AssociationConfig, BackfillConfig, BrokenLinksConfig, Config, DaemonConfig, DuplicatesConfig,
    FabricConfig, FrontmatterConfig, IntelConfig, LinkingConfig, LinkingEntities, LlmConfig, NamingConfig,
    QualityConfig, SchemaConfig, ScopeConfig, ScopeMatch, ScopeRule, StateConfig, SweepConfig, TagsConfig, VaultConfig,
};
use crate::vault::{self, Frontmatter, Note};

/// An isolated mini-vault in a temp directory.
/// Dropped automatically when it goes out of scope.
pub struct TestVault {
    pub dir: tempfile::TempDir,
}

impl Default for TestVault {
    fn default() -> Self {
        Self::new()
    }
}

impl TestVault {
    /// Create a fresh mini-vault with a realistic set of notes.
    pub fn new() -> Self {
        let dir = tempfile::tempdir().expect("failed to create temp dir");
        let root = dir.path();

        // -- Well-formed notes (v2 schema) --
        write(
            root,
            "rust-guide.md",
            "---\ntitle: Rust Guide\ndate: 2026-03-10\ntype: note\norigin: assisted\ntags:\n  - rust\n  - programming\n---\nA guide to Rust programming.\n\nSee also the Python Guide for comparisons.\n",
        );
        write(
            root,
            "python-guide.md",
            "---\ntitle: Python Guide\ndate: 2026-03-11\ntype: note\norigin: authored\ntags:\n  - python\n  - programming\n---\nA guide to Python programming.\n\nRelated: [[rust-guide]]\n",
        );
        write(
            root,
            "daily-standup.md",
            "---\ntitle: Daily Standup\ndate: 2026-03-16\ntype: meeting\norigin: assisted\ntags:\n  - sre\n  - tatari\n---\nDiscussed deployment pipeline.\n\nJohn Smith presented the new approach.\n",
        );

        // -- Bad filename (not lowercase-hyphenated) --
        write(
            root,
            "My Awesome Note.md",
            "---\ntitle: My Awesome Note\ndate: 2026-03-12\ntype: note\norigin: authored\ntags:\n  - writing\n---\nThis filename violates naming conventions.\n",
        );

        // -- Missing frontmatter entirely --
        write(root, "bare-note.md", "Just some text, no frontmatter at all.\n");

        // -- Missing required fields (no date, no type, no tags) --
        write(
            root,
            "partial-frontmatter.md",
            "---\ntitle: Partial\n---\nHas title but missing date, type, tags.\n",
        );

        // -- Tag that is an alias (should resolve) --
        write(
            root,
            "ai-research.md",
            "---\ntitle: AI Research\ndate: 2026-03-13\ntype: research\norigin: assisted\ntags:\n  - ai\n  - k8s\n---\nResearch on AI and Kubernetes.\n",
        );

        // -- Non-canonical tag --
        write(
            root,
            "hobby-project.md",
            "---\ntitle: Hobby Project\ndate: 2026-03-14\ntype: note\norigin: authored\ntags:\n  - obscure-hobby\n---\nA personal hobby project.\n",
        );

        // -- Broken wikilink --
        write(
            root,
            "linker.md",
            "---\ntitle: Linker\ndate: 2026-03-15\ntype: note\norigin: authored\ntags:\n  - rust\n---\nSee [[nonexistent-page]] for more.\n\nAlso see [[rust-guide]] which exists.\n",
        );

        // -- Duplicate content (exact) --
        write(
            root,
            "duplicate-a.md",
            "---\ntitle: Duplicate A\ndate: 2026-03-14\ntype: note\norigin: assisted\ntags:\n  - rust\n---\nThis is the exact same body content for duplicate detection.\n",
        );
        write(
            root,
            "duplicate-b.md",
            "---\ntitle: Duplicate B\ndate: 2026-03-14\ntype: note\norigin: assisted\ntags:\n  - rust\n---\nThis is the exact same body content for duplicate detection.\n",
        );

        // -- Scope: work note with granola source --
        write(
            root,
            "work-meeting.md",
            "---\ntitle: Work Meeting\ndate: 2026-03-16\ntype: meeting\norigin: authored\ntags:\n  - sre\nsource: granola-meeting-notes\n---\nConfidential work meeting.\n",
        );

        // -- Video type (missing type-specific fields: source, creator) --
        write(
            root,
            "cool-video.md",
            "---\ntitle: Cool Video\ndate: 2026-03-15\ntype: video\norigin: assisted\ntags:\n  - rust\n---\nNotes on a cool video.\n",
        );

        // -- Note in a subfolder --
        write(
            root,
            "projects/obsidian-cortex.md",
            "---\ntitle: Obsidian Cortex\ndate: 2026-03-16\ntype: note\norigin: authored\ntags:\n  - rust\n  - obsidian\n---\nThe vault governance tool.\n",
        );

        // -- Daily note (no tags required per v2 exemption) --
        write(
            root,
            "daily/2026-03-18.md",
            "---\ntitle: 2026-03-18\ndate: 2026-03-18\ntype: daily\norigin: authored\ntags: []\n---\nDaily journal entry.\n",
        );

        // -- Inbox note (no tags required per path exemption) --
        write(
            root,
            "inbox/untriaged-link.md",
            "---\ntitle: Untriaged Link\ndate: 2026-03-18\ntype: link\norigin: assisted\ntags: []\nsource: https://example.com\n---\nPending triage.\n",
        );

        // -- Note with invalid enum values --
        write(
            root,
            "bad-enums.md",
            "---\ntitle: Bad Enums\ndate: 2026-03-18\ntype: blogpost\norigin: robot\ntags: []\n---\nThis note has invalid enum values.\n",
        );

        // -- Legacy note with deprecated fields --
        write(
            root,
            "legacy-note.md",
            "---\ntitle: Legacy Note\ndate: 2026-01-15\ntype: link\nurl: https://old-url.com\nauthor: Some Author\nduration_min: 45\nfolder: Tech\ntags:\n  - rust\n---\nThis is a legacy note with deprecated fields.\n",
        );

        // -- Protected file (should be skipped) --
        write(
            root,
            "system/views/borg-ledger.md",
            "---\ntitle: Borg Ledger\n---\nManaged by borg, do not touch.\n",
        );

        // -- Ignored directory (.obsidian) --
        write(
            root,
            ".obsidian/workspace.md",
            "---\ntitle: Workspace\n---\nObsidian internal.\n",
        );

        // -- Non-markdown file (should be ignored) --
        fs::write(root.join("readme.txt"), "Not a note.").expect("write txt");

        TestVault { dir }
    }

    /// Path to the vault root.
    pub fn root(&self) -> &Path {
        self.dir.path()
    }

    /// Parse all notes in the vault using the standard scanner.
    pub fn scan(&self) -> Vec<Note> {
        vault::scan_vault(self.root(), &self.vault_config()).expect("scan vault")
    }

    /// Parse all notes with a custom VaultConfig.
    pub fn scan_with(&self, config: &VaultConfig) -> Vec<Note> {
        vault::scan_vault(self.root(), config).expect("scan vault")
    }

    /// Return the default VaultConfig matching the fixture layout.
    pub fn vault_config(&self) -> VaultConfig {
        VaultConfig {
            root_path: None,
            ignore: vec![".git".to_string(), ".obsidian".to_string()],
            exclude: vec!["system/**".to_string()],
            include: Vec::new(),
        }
    }

    /// Return a full Config wired to this vault.
    pub fn config(&self) -> Config {
        Config {
            vault: self.vault_config(),
            log_level: "warn".to_string(),
            schema: SchemaConfig::default(),
            actions: ActionsConfig {
                naming: NamingConfig {
                    style: "lowercase-hyphenated".to_string(),
                    max_length: 80,
                    exempt_patterns: Vec::new(),
                },
                frontmatter: FrontmatterConfig {
                    required: vec![
                        "title".to_string(),
                        "date".to_string(),
                        "type".to_string(),
                        "tags".to_string(),
                    ],
                    exempt: HashMap::new(),
                    path_exempt: HashMap::new(),
                    type_fields: {
                        let mut m = HashMap::new();
                        m.insert("video".to_string(), vec!["source".to_string(), "creator".to_string()]);
                        m.insert("meeting".to_string(), vec!["scope".to_string(), "company".to_string()]);
                        m
                    },
                    auto_title: true,
                    deprecated_drops: Vec::new(),
                },
                tags: TagsConfig {
                    style: "lowercase-hyphenated".to_string(),
                    canonical: vec![
                        "rust".to_string(),
                        "python".to_string(),
                        "programming".to_string(),
                        "ai-llm".to_string(),
                        "kubernetes".to_string(),
                        "sre".to_string(),
                        "obsidian".to_string(),
                        "writing".to_string(),
                    ],
                    aliases: {
                        let mut m = HashMap::new();
                        m.insert("ai".to_string(), "ai-llm".to_string());
                        m.insert("k8s".to_string(), "kubernetes".to_string());
                        m
                    },
                },
                scope: ScopeConfig {
                    rules: vec![
                        ScopeRule {
                            match_criteria: ScopeMatch {
                                tags: Some(vec!["sre".to_string(), "tatari".to_string()]),
                                source_contains: None,
                            },
                            set: {
                                let mut m = HashMap::new();
                                m.insert("scope".to_string(), serde_yaml::Value::String("work".to_string()));
                                m.insert("company".to_string(), serde_yaml::Value::String("tatari".to_string()));
                                m
                            },
                        },
                        ScopeRule {
                            match_criteria: ScopeMatch {
                                tags: None,
                                source_contains: Some("granola".to_string()),
                            },
                            set: {
                                let mut m = HashMap::new();
                                m.insert("scope".to_string(), serde_yaml::Value::String("work".to_string()));
                                m.insert("confidential".to_string(), serde_yaml::Value::Bool(true));
                                m
                            },
                        },
                    ],
                },
                linking: LinkingConfig {
                    scan_for: vec!["all".to_string()],
                    entities: LinkingEntities {
                        people: vec!["John Smith".to_string()],
                        projects: vec!["obsidian-cortex".to_string()],
                        concepts: Vec::new(),
                    },
                    targets: Default::default(),
                    min_word_length: 3,
                    aliases: HashMap::new(),
                },
                intel: IntelConfig {
                    daily_note: true,
                    weekly_review: true,
                    output_path: "notes/ai".to_string(),
                    batch_weekly: None,
                    max_input_tokens: 50000,
                    fabric_timeout_secs: 30,
                    model: None,
                    max_output_tokens: 1024,
                    llm_timeout_secs: 30,
                },
                duplicates: DuplicatesConfig {
                    threshold: 0.85,
                    same_type_only: false,
                    exclude: Vec::new(),
                },
                association: AssociationConfig::default(),
                broken_links: BrokenLinksConfig {
                    check_wikilinks: true,
                    check_urls: false,
                },
                quality: QualityConfig { min_word_count: 50 },
            },
            state: StateConfig {
                cache_dir: ".cortex".to_string(),
            },
            daemon: DaemonConfig::default(),
            migrations: Vec::new(),
            llm: LlmConfig::default(),
            sweep: SweepConfig::default(),
            backfill: BackfillConfig::default(),
            fabric: FabricConfig::default(),
            embed: crate::config::EmbedConfig::default(),
            graph: crate::config::GraphConfig::default(),
            entities: crate::config::EntitiesConfig::default(),
            topics: crate::config::TopicsConfig::default(),
            outdated: crate::config::OutdatedConfig::default(),
            tags: crate::config::TagsSection::default(),
            staging_root: ::vault::paths::borg_stages_dir(),
            archive_root: ::vault::paths::borg_sources_dir(),
        }
    }

    /// Write an additional note into the vault (for test-specific needs).
    pub fn add_note(&self, relative_path: &str, content: &str) {
        write(self.root(), relative_path, content);
    }

    /// Read a file from the vault.
    pub fn read(&self, relative_path: &str) -> String {
        fs::read_to_string(self.root().join(relative_path)).expect("read file")
    }

    /// Check if a file exists in the vault.
    pub fn exists(&self, relative_path: &str) -> bool {
        self.root().join(relative_path).exists()
    }
}

/// Write a file into the vault, creating parent directories as needed.
fn write(root: &Path, relative_path: &str, content: &str) {
    let path = root.join(relative_path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(&path, content).expect("write file");
}

/// Build a Note struct in-memory (no filesystem). Useful for pure-logic tests.
pub struct NoteBuilder {
    path: PathBuf,
    title: Option<String>,
    date: Option<String>,
    note_type: Option<String>,
    origin: Option<String>,
    status: Option<String>,
    tags: Option<Vec<String>>,
    source: Option<String>,
    creator: Option<String>,
    trace: Option<String>,
    extra: HashMap<String, serde_yaml::Value>,
    body: String,
    raw: String,
}

impl NoteBuilder {
    pub fn new(path: &str) -> Self {
        Self {
            path: PathBuf::from(path),
            title: None,
            date: None,
            note_type: None,
            origin: None,
            status: None,
            tags: None,
            source: None,
            creator: None,
            trace: None,
            extra: HashMap::new(),
            body: String::new(),
            raw: String::new(),
        }
    }

    pub fn title(mut self, title: &str) -> Self {
        self.title = Some(title.to_string());
        self
    }

    pub fn date(mut self, date: &str) -> Self {
        self.date = Some(date.to_string());
        self
    }

    pub fn note_type(mut self, note_type: &str) -> Self {
        self.note_type = Some(note_type.to_string());
        self
    }

    pub fn origin(mut self, origin: &str) -> Self {
        self.origin = Some(origin.to_string());
        self
    }

    pub fn status(mut self, status: &str) -> Self {
        self.status = Some(status.to_string());
        self
    }

    pub fn tags(mut self, tags: &[&str]) -> Self {
        self.tags = Some(tags.iter().map(|s| s.to_string()).collect());
        self
    }

    pub fn source(mut self, source: &str) -> Self {
        self.source = Some(source.to_string());
        self
    }

    pub fn creator(mut self, creator: &str) -> Self {
        self.creator = Some(creator.to_string());
        self
    }

    pub fn trace(mut self, trace: &str) -> Self {
        self.trace = Some(trace.to_string());
        self
    }

    pub fn extra(mut self, key: &str, value: serde_yaml::Value) -> Self {
        self.extra.insert(key.to_string(), value);
        self
    }

    pub fn body(mut self, body: &str) -> Self {
        self.body = body.to_string();
        self
    }

    pub fn raw(mut self, raw: &str) -> Self {
        self.raw = raw.to_string();
        self
    }

    pub fn build(self) -> Note {
        Note {
            path: self.path,
            frontmatter: Frontmatter {
                title: self.title,
                date: self.date,
                note_type: self.note_type,
                origin: self.origin,
                status: self.status,
                tags: self.tags,
                source: self.source,
                creator: self.creator,
                pinned: None,
                trace: self.trace,
                ingested: None,
                trace_expires: None,
                repo: None,
                repos_touched: None,
                extra: self.extra,
            },
            body: self.body,
            raw: self.raw,
        }
    }
}

/// Every env mutation in this crate's tests goes through [`EnvGuard`] under
/// [`lock_env`]. A test that calls `set_var` directly can skip the lock, which
/// is how `test_daemon_cold_tick_fires` raced the staged-proposal tests on
/// `XDG_DATA_HOME`.
#[test]
fn env_mutation_only_in_testutil() {
    fn walk(dir: &Path, offenders: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).expect("read src dir") {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                walk(&path, offenders);
            } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("testutil.rs") {
                let text = std::fs::read_to_string(&path).expect("read source");
                if text.contains("env::set_var") || text.contains("env::remove_var") {
                    offenders.push(path.display().to_string());
                }
            }
        }
    }
    let mut offenders = Vec::new();
    walk(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut offenders);
    assert!(
        offenders.is_empty(),
        "env mutated outside testutil::EnvGuard: {offenders:?}"
    );
}
