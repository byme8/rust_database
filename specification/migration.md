# Resumable index migration

Applications should call `open_or_migrate`, described in the [guide](../README.md#migrate). It runs the steps below and then any named data migrations. Call `migrate_indexes` directly only to control the size and timing of each step.

The operation accepts changed index declarations, added collections, and a new codec ID that lists the stored one in `Entity::PREVIOUS_CODECS`. Keep every collection name stable. Register all collections in the new builder, or [retire](../README.md#remove-or-rename-a-collection) the ones you drop. Other open handles fail once the new schema is active and must be reopened.

```rust
let schema = || Database::builder().collection::<Author>().collection::<Thread>();
while !schema().migrate_indexes(&path, 100)? {
    // The old schema can still open this file between steps.
}
let db = schema().open(&path)?;
```

Each call processes up to the requested number of complete revisions. A single large transaction can dominate a step. Backfill decodes historical versions in commit order, retaining the projected keys for one revision at a time. The writer maintains separate redb tables for staged indexes. A step saves its cursor with the staged data. Until the last step, reads and writes through the existing schema remain possible between calls. Writes that arrive between steps enter subsequent replay. The final transaction atomically activates all indexes and the target schema. Migration preserves logical revisions and does not append a user commit.

Repeat the same call to resume after interruption. A different target schema starts a fresh backfill. Supplying the current live schema returns true immediately. Keep extractor implementations unchanged across steps. A derived index stores its field list, so changing those fields triggers a rebuild. For a hand-written extractor, change the string passed to `Index::defined_by`; without that a changed function is undetectable. A new unique constraint must be satisfied at every historical revision, including deleted records while they were live. Decode failures, duplicates and storage errors abort that step without activating a partial index. Reserve space for both generations.

A change in `Entity::REFERENCES` rebuilds the link tables of every collection in the same way, with the same resumable steps. Past revisions may link to records that were deleted since or never existed. Before activation every current link must have a live target.

After activation keep publishing to the same directory. The first publication builds a new base with the new indexes and leaves the earlier roots in place, so published history and peer caches stay valid. Each manifest carries its own schema. A peer opened through the builder compares it with its declared collections and stays on its last readable snapshot when the writer has moved ahead. See [upgrading readers](../README.md#upgrade-when-readers-run-on-other-machines).

Record bodies are never rewritten. Older layouts are converted when read. Retiring a collection deletes its live records in one transaction, recorded in the migration ledger. Its history and stored name remain.

See [migration tests](../tests/migration.rs).
