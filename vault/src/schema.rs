use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// The `tags:` frontmatter key. Named once here because it is the one
/// `CORTEX_PRESERVE_KEYS` entry with its own merge and capping policy, so
/// every writer that special-cases it spells it the same way.
pub const TAGS_KEY: &str = "tags";

/// Frontmatter keys owned by cortex. Borg preserves these across reingest so a
/// fetch of an already-classified URL does not strip the classification work.
/// Single source of truth; do not duplicate this list.
/// `tags` is the one key on this list that MERGES rather than replaces: a
/// reingest unions the preserved list with the freshly derived one, preserved
/// first, capped at `max-per-note`. Every other key here is carried forward
/// verbatim. Without it a refetch would strip tags cortex or a migration
/// added, which is the failure the tags-only design doc's reingest-union rule exists to close.
pub const CORTEX_PRESERVE_KEYS: &[&str] = &[
    TAGS_KEY,
    "status",
    "cortex-classified",
    "cortex-classified-by",
    "cortex-confidence",
    "cortex-quality",
    "cortex-quality-issues",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum NoteType {
    Youtube,
    Article,
    Github,
    Social,
    Reddit,
    Image,
    Pdf,
    Audio,
    Note,
    Vocab,
    Document,
    Code,
    Book,
    Video,
    Research,
    Daily,
    Meeting,
    Moc,
    Link,
    Poem,
    System,
    /// Auto-stubbed entity hub note (concept / creator / source) produced by
    /// `sb cortex hub`. Doubles as human-navigable knowledge and a
    /// machine-readable knowledge bundle (graph-augmented-memory).
    Entity,
    /// Periodic intel digest note produced by `cortex intel`.
    Digest,
    /// Review note produced by `cortex intel`.
    Review,
    /// Distilled Claude Code session/thread note produced by `sb borg harvest`
    /// (harvest-clyde-sessions design).
    Session,
    /// The open-reminders checklist the daily note template lists from.
    Reminders,
}

impl NoteType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Youtube => "youtube",
            Self::Article => "article",
            Self::Github => "github",
            Self::Social => "social",
            Self::Reddit => "reddit",
            Self::Image => "image",
            Self::Pdf => "pdf",
            Self::Audio => "audio",
            Self::Note => "note",
            Self::Vocab => "vocab",
            Self::Document => "document",
            Self::Code => "code",
            Self::Book => "book",
            Self::Video => "video",
            Self::Research => "research",
            Self::Daily => "daily",
            Self::Meeting => "meeting",
            Self::Moc => "moc",
            Self::Link => "link",
            Self::Poem => "poem",
            Self::System => "system",
            Self::Entity => "entity",
            Self::Digest => "digest",
            Self::Review => "review",
            Self::Session => "session",
            Self::Reminders => "reminders",
        }
    }

    /// Human-readable gloss for this note type, rendered into
    /// `system/schemas/type-values.md` by `sb cortex schema` and returned by
    /// oracle's `schema_info`. Exhaustive on purpose: a new variant cannot ship
    /// undescribed.
    pub fn description(&self) -> &'static str {
        match self {
            Self::Youtube => "YouTube video summary",
            Self::Article => "Blog post, news article, web content",
            Self::Github => "GitHub repository or project",
            Self::Social => "X/Twitter or other social-media post (Reddit has its own type)",
            Self::Reddit => "Reddit post or comment thread",
            Self::Image => "Captured image, distilled from its extracted text and visual content",
            Self::Pdf => "PDF document capture",
            Self::Audio => "Voice note or other audio capture, distilled from its transcript",
            Self::Note => "Original thought, evergreen note, general",
            Self::Vocab => "Vocabulary word (English or Spanish)",
            Self::Document => "Office document or other non-PDF file capture",
            Self::Code => "Code snippet or source file capture",
            Self::Book => "Book note or review",
            Self::Video => "Non-YouTube video content",
            Self::Research => "Deep dive research output",
            Self::Daily => "Daily journal entry",
            Self::Meeting => "Meeting notes or transcript",
            Self::Moc => "Map of Content, index note",
            Self::Link => "Bookmarked URL with light annotation",
            Self::Poem => "Creative writing, poetry",
            Self::System => "Vault operational note",
            Self::Entity => {
                "Entity hub (concept, creator, or source) stubbed by `sb cortex hub`; \
                 carries no `origin` or `status`"
            }
            Self::Digest => "Periodic intel digest produced by `sb cortex intel`",
            Self::Review => "Vault review note produced by `sb cortex intel`",
            Self::Session => "Distilled Claude Code session, pulled by `sb borg harvest`",
            Self::Reminders => "Reminders checklist; open items show in every daily note",
        }
    }

    pub fn all() -> &'static [Self] {
        &[
            Self::Youtube,
            Self::Article,
            Self::Github,
            Self::Social,
            Self::Reddit,
            Self::Image,
            Self::Pdf,
            Self::Audio,
            Self::Note,
            Self::Vocab,
            Self::Document,
            Self::Code,
            Self::Book,
            Self::Video,
            Self::Research,
            Self::Daily,
            Self::Meeting,
            Self::Moc,
            Self::Link,
            Self::Poem,
            Self::System,
            Self::Entity,
            Self::Digest,
            Self::Review,
            Self::Session,
            Self::Reminders,
        ]
    }

    /// Note kinds whose published body carries a `## Transcript` section that
    /// the embed loop chunks and embeds. Drives the SQL `note_type IN (...)` filter
    /// in `vault::search::vector::stale_embedding_targets` so it can never
    /// drift from the actual enum strings. Adding a new transcript-bearing
    /// kind means adding a variant here, not editing SQL.
    ///
    /// The conceptual buckets from the hybrid-retrieval design doc map to
    /// these enum variants:
    /// - Image            -> `Image`
    /// - VoiceNote / Audio -> `Audio`
    /// - Idea             -> `Note`
    /// - Vocabulary       -> `Vocab`
    /// - Video            -> `Video`
    /// - Thread           -> `Social` (X/Twitter) and `Reddit`
    ///
    /// `Article` and `Youtube` were added in the distillation
    /// overhaul: articles now persist their fetched markdown in-note
    /// under `## Transcript`, and slide-published YouTube notes gain the
    /// appended distilled `## Transcript` section. Without them here the embed
    /// loop's `note_type IN (...)` filter would FTS-index those new sections
    /// but never embed them.
    pub fn transcript_eligible() -> &'static [Self] {
        &[
            Self::Image,
            Self::Audio,
            Self::Note,
            Self::Vocab,
            Self::Video,
            Self::Youtube,
            Self::Article,
            Self::Social,
            Self::Reddit,
        ]
    }

    /// Transcript-eligible kinds whose verbatim transcript lives in the staged
    /// `distilled.yml` (resolved via `notes.trace`), NOT in the published note
    /// body. As of the distillation-output-restore, Video / Youtube /
    /// Article notes no longer carry a `## Transcript` body section — the
    /// verbatim text is a consumed intermediate kept in borg's staging, and
    /// cortex embeds transcript chunks by reading it out of staging. The
    /// threads (Social / Reddit) followed in the x-post-fetcher design: no
    /// in-note `## Transcript`. The remaining transcript-eligible kinds
    /// (Image / Audio / Note / Vocab — the verbatim-preservation kinds) keep
    /// their in-note `## Transcript` section as the embedding source. A subset of
    /// [`transcript_eligible`](Self::transcript_eligible); every variant here is
    /// also there.
    pub fn transcript_from_staging(&self) -> bool {
        matches!(
            self,
            Self::Youtube | Self::Video | Self::Article | Self::Social | Self::Reddit
        )
    }
}

impl fmt::Display for NoteType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

impl FromStr for NoteType {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "youtube" => Ok(Self::Youtube),
            "article" => Ok(Self::Article),
            "github" => Ok(Self::Github),
            "social" => Ok(Self::Social),
            "reddit" => Ok(Self::Reddit),
            "image" => Ok(Self::Image),
            "pdf" => Ok(Self::Pdf),
            "audio" => Ok(Self::Audio),
            "note" => Ok(Self::Note),
            "vocab" => Ok(Self::Vocab),
            "document" => Ok(Self::Document),
            "code" => Ok(Self::Code),
            "book" => Ok(Self::Book),
            "video" => Ok(Self::Video),
            "research" => Ok(Self::Research),
            "daily" => Ok(Self::Daily),
            "meeting" => Ok(Self::Meeting),
            "moc" => Ok(Self::Moc),
            "link" => Ok(Self::Link),
            "poem" => Ok(Self::Poem),
            "system" => Ok(Self::System),
            "entity" => Ok(Self::Entity),
            "digest" => Ok(Self::Digest),
            "review" => Ok(Self::Review),
            "session" => Ok(Self::Session),
            "reminders" => Ok(Self::Reminders),
            _ => Err(format!("unknown note type: {s}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    Authored,
    Assisted,
    Generated,
}

impl Origin {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Authored => "authored",
            Self::Assisted => "assisted",
            Self::Generated => "generated",
        }
    }

    /// Human-readable gloss for this origin, rendered into
    /// `system/schemas/origin-values.md` by `sb cortex schema` and returned by
    /// oracle's `schema_info`. Exhaustive on purpose: a new variant cannot ship
    /// undescribed.
    pub fn description(&self) -> &'static str {
        match self {
            Self::Authored => {
                "Scott decided it exists and did the thinking: daily notes, original thoughts, \
                 meeting notes typed by hand"
            }
            Self::Assisted => {
                "Scott's impetus, machine's hands: borg ingestions, transcript summaries, \
                 research compiled from sources"
            }
            Self::Generated => {
                "AI decided it exists and did the thinking: vault pattern analysis, theme \
                 extraction, digest generation"
            }
        }
    }

    pub fn all() -> &'static [Self] {
        &[Self::Authored, Self::Assisted, Self::Generated]
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

impl FromStr for Origin {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "authored" => Ok(Self::Authored),
            "assisted" => Ok(Self::Assisted),
            "generated" => Ok(Self::Generated),
            _ => Err(format!("unknown origin: {s}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Unread,
    Reading,
    Reviewed,
    Starred,
}

impl Status {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Unread => "unread",
            Self::Reading => "reading",
            Self::Reviewed => "reviewed",
            Self::Starred => "starred",
        }
    }

    /// Human-readable gloss for this status, rendered into
    /// `system/schemas/status-values.md` by `sb cortex schema` and returned by
    /// oracle's `schema_info`. Exhaustive on purpose: a new variant cannot ship
    /// undescribed.
    pub fn description(&self) -> &'static str {
        match self {
            Self::Unread => "Ingested but not yet looked at",
            Self::Reading => "Currently reading or reviewing",
            Self::Reviewed => "Read and processed",
            Self::Starred => "High value, reference often",
        }
    }

    pub fn all() -> &'static [Self] {
        &[Self::Unread, Self::Reading, Self::Reviewed, Self::Starred]
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

impl FromStr for Status {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "unread" => Ok(Self::Unread),
            "reading" => Ok(Self::Reading),
            "reviewed" => Ok(Self::Reviewed),
            "starred" => Ok(Self::Starred),
            _ => Err(format!("unknown status: {s}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum Method {
    Telegram,
    Discord,
    Http,
    Clipboard,
    Cli,
    Ntfy,
    Signal,
    Manual,
    /// Nightly/on-demand `sb borg harvest` pull from clyde's session export
    /// contract (harvest-clyde-sessions design).
    Harvest,
}

impl Method {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Telegram => "telegram",
            Self::Discord => "discord",
            Self::Http => "http",
            Self::Clipboard => "clipboard",
            Self::Cli => "cli",
            Self::Ntfy => "ntfy",
            Self::Signal => "signal",
            Self::Manual => "manual",
            Self::Harvest => "harvest",
        }
    }

    /// Human-readable gloss for this ingest method. No `*-values.md` file is
    /// rendered for `Method` (the four generated schema docs cover type,
    /// origin, status, tags); this feeds oracle's `schema_info`. Exhaustive on
    /// purpose: a new variant cannot ship undescribed.
    pub fn description(&self) -> &'static str {
        match self {
            Self::Telegram => "Telegram message to the borg bot",
            Self::Discord => "Discord message to the borg bot",
            Self::Http => "HTTP POST to borg's ingest endpoint (Firefox extension, scripts)",
            Self::Clipboard => "Clipboard capture from the desktop hotkey client",
            Self::Cli => "`sb borg ingest` run by hand",
            Self::Ntfy => "ntfy topic subscription",
            Self::Signal => "Signal Note-to-Self or allowlisted peer DM",
            Self::Manual => "Written by hand in the vault; never passed through borg",
            Self::Harvest => "Nightly `sb borg harvest` pull from clyde's session export",
        }
    }

    pub fn all() -> &'static [Self] {
        &[
            Self::Telegram,
            Self::Discord,
            Self::Http,
            Self::Clipboard,
            Self::Cli,
            Self::Ntfy,
            Self::Signal,
            Self::Manual,
            Self::Harvest,
        ]
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

impl FromStr for Method {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "telegram" => Ok(Self::Telegram),
            "discord" => Ok(Self::Discord),
            "http" => Ok(Self::Http),
            "clipboard" => Ok(Self::Clipboard),
            "cli" => Ok(Self::Cli),
            "ntfy" => Ok(Self::Ntfy),
            "signal" => Ok(Self::Signal),
            "manual" => Ok(Self::Manual),
            "harvest" => Ok(Self::Harvest),
            _ => Err(format!("unknown method: {s}")),
        }
    }
}

/// Validate a `<org>/<repo>` repo slug: exactly one `/` splitting two
/// non-empty components (harvest-clyde-sessions design). Second-brain
/// NEVER re-derives the slug - clyde ships it canonical - so this is the ONLY
/// check applied. A value that fails (`""`, no `/`, more than one `/`, an
/// empty component) SKIPS the repo hub edge and is logged loudly by the caller,
/// but the note still publishes: a malformed slug implies an upstream clyde
/// bug, never a reason to discard distilled knowledge.
pub fn validate_repo_slug(slug: &str) -> bool {
    let mut parts = slug.split('/');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(org), Some(repo), None) => !org.is_empty() && !repo.is_empty(),
        _ => false,
    }
}

#[cfg(test)]
mod tests;
