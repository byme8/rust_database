# Deletion policies

Ordinary conditional deletion restricts removal of referenced records. Choose additional actions explicitly for a single operation. For example, a discussion store can delete messages in a thread and detach replies to those messages.

```rust
use rust_database::{Database, Id, Result, discussion::{Message, Thread}};

fn remove_topic(db: &Database, thread: Id<Thread>, version: u64) -> Result<u64> {
    db.delete_plan()
        .cascade::<Message, Thread>("thread")
        .set_null::<Message, Message>("reply_to", |message| &mut message.reply_to)
        .delete(thread, version)
}
```

The first type parameter identifies the record **holding** the reference. The second identifies its target. The field name must match the name emitted by `Entity::links`. The accessor must return the actual optional field. Give accessors no side effects. An unlisted incoming edge from a surviving record, such as a thread link in this example, still blocks the operation.

The planner traverses versioned reverse indexes in pages of 64 against a pinned snapshot. A visited set keyed by collection and ID terminates cycles and shared paths. A record is deleted once even if multiple paths reach it. Deletion takes precedence over clearing a field. Multiple optional fields on a surviving record become one ordinary conditional update, retaining group membership and re-extracting secondary keys.

The database commits the resulting mutations together. A stale version, newly introduced incoming reference, uniqueness conflict, invalid accessor, or invalid graph aborts the whole operation. Re-read before retrying. Historical snapshots retain the original graph. A plan accepts at most 4,096 affected records including the root and 32 MiB of cumulative re-encoded set-null bodies.

Run `cargo test --test delete` for [cycle, rollback and history coverage](../tests/delete.rs).
