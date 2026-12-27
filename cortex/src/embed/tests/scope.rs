//! The embed tick deletes the rows of notes that left embedding scope.

use super::*;

/// A tombstone's rows go on the next tick, and taking the tombstone away
/// re-embeds the note on the tick after, with no mtime change.
#[test]
fn the_tick_drops_a_tombstones_rows_and_re_embeds_it_once_revived() {
    let mut index = SearchIndex::open_memory().expect("open");
    let m = MockEmbedder::new(8, "mock-scope-test");
    index.set_active_embedding(m.model_version(), m.dim()).expect("set");
    let vault = TempDir::new().expect("vault");
    let config = tick_config(vault.path(), DEFAULT_MAX_CHUNKS_PER_TICK, DEFAULT_MAX_CHUNKS_PER_CALL);
    let stop = StopHandle::never();
    let mut carry = EmbedCarry::default();
    for rel in ["notes/live.md", "notes/dead.md"] {
        write_note_with_summary(vault.path(), rel, "a note");
        index.insert_test_note_row(rel, "article", 100).expect("row");
    }
    let mut tick = |index: &mut SearchIndex| {
        embed_tick(index, &m, vault.path(), &config, &stop, &mut carry).expect("tick");
        let mut have = Vec::new();
        for rel in ["notes/live.md", "notes/dead.md"] {
            if index
                .embedding_text(rel, EmbeddingKind::Summary)
                .expect("text")
                .is_some()
            {
                have.push(rel);
            }
        }
        have
    };

    assert_eq!(tick(&mut index), ["notes/live.md", "notes/dead.md"]);
    index.set_test_superseded_by("notes/dead.md", "live").expect("absorb");
    assert_eq!(tick(&mut index), ["notes/live.md"]);
    index.set_test_superseded_by("notes/dead.md", "").expect("revive");
    assert_eq!(tick(&mut index), ["notes/live.md", "notes/dead.md"]);
}
