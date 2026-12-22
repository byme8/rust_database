# Discussion history

Run `cargo run --example discussions` to create two linked topics, record a conversation, reopen it and print the history. The [example](../examples/discussions.rs) cleans up its temporary database. Use a persistent path in an application.

```rust
use rust_database::{Result, discussion::*};

fn record(path: &std::path::Path) -> Result<()> {
    let db = Discussions::open(path)?;
    let owner = db.add_author("Alex", AuthorKind::Human)?;
    let (topic, opening) = db.start_with_message("Release plan", owner, "Which checks are left?")?;
    assert_eq!(db.view().message(opening)?.unwrap().thread, topic);

    let view = db.view();
    for (_, message) in view.messages(topic, None, 25)? {
        let author = view.author(message.author)?.ok_or("missing author")?;
        println!("{} wrote {}", author.name, message.text);
    }
    Ok(())
}
```

## Public contract

- Creation returns a database-assigned typed ID. Each author has a display name and a Human, Agent or System kind. Identity is independent of the name. Generated message IDs follow commit order. Pages are ordered by numeric ID with an exclusive cursor.
- `start_with_message` commits the thread and its opening message together. Both IDs are assigned by the database. Use `start` when an empty thread is intentional.
- Each thread belongs to one creator. Messages belong to a thread and author. Optional replies must point to an existing message in that thread. The append-only service rejects missing endpoints and self-links. Cross-thread connections are separate records.
- Thread links are directed. Use child → origin for Fork, dependent → prerequisite for DependsOn and source → destination for Related. Look up both incoming and outgoing edges to show all neighbors. Multiple edges and cycles between distinct threads are allowed.
- Hold a BoardView to resolve authors, messages, replies and links at one revision. Acquire another view after posting. The service exposes started_by, messages, by_author, replies, incoming and outgoing. Each loads the requested page and its bodies. The example uses one local peer.
- The service does not generate timestamps, authenticate authors, summarize text or synchronize remote machines. The lower-level collection API enforces reference existence. Same-thread replies are a rule of Discussions.

## Reusable database primitives

Use Id<T> for type-safe identity. Implement Entity::links with one Link::new per populated field. A transaction checks targets against its final staged records, so sources can precede targets. The writer maintains a current outgoing index and a versioned reverse index in the same durable transaction. Reassigning a field retracts the old edge and adds the new one. Previous revisions remain readable.

Snapshot::resolve loads the typed target. Snapshot::related returns typed source IDs without loading their bodies. Its cache key includes source collection, field name, target collection and ID, snapshot revision and cursor. Field names are stable strings. Renaming a linked field or adding links to old records needs a rebuild. `open_or_migrate` does it when the change shows in `Entity::REFERENCES`, which the derive fills in. These hand-written entities do not declare it, so for them the change is not detected.

Run `cargo test --test discussion --test references` for the [application scenarios](../tests/discussion.rs) and [index invariants](../tests/references.rs).
