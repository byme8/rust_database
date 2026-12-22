# Collections

A collection is a durable namespace for one entity type. A group is an indexed value inside that namespace. User 7 and task 7 may share a group number and commit revision while keeping independent bodies, versions and membership histories.

## Implemented Rust API

Most applications should use `#[derive(Entity)]` as shown in the [guide](../README.md#define-the-model). This page covers the trait underneath, for custom formats and computed index keys.

Each entity provides a stable name and a codec. The example uses UTF-8 for a single field. Register each collection at open. The order of registration has no effect on storage identity.

```rust
use rust_database::{Database, Entity, Result};

struct User(String);
struct Task(String);

impl Entity for User {
    const NAME: &'static str = "users";
    fn encode(&self) -> Result<Vec<u8>> { Ok(self.0.as_bytes().to_vec()) }
    fn decode(bytes: &[u8]) -> Result<Self> {
        Ok(Self(String::from_utf8(bytes.to_vec())?))
    }
}

impl Entity for Task {
    const NAME: &'static str = "tasks";
    fn encode(&self) -> Result<Vec<u8>> { Ok(self.0.as_bytes().to_vec()) }
    fn decode(bytes: &[u8]) -> Result<Self> {
        Ok(Self(String::from_utf8(bytes.to_vec())?))
    }
}

# fn main() -> Result<()> {
# let path = std::env::temp_dir().join(format!("collections-doc-{}.redb", std::process::id()));
# {
let db = Database::builder()
    .collection::<User>()
    .collection::<Task>()
    .open(&path)?;

let created = db.transaction(|tx| {
    tx.collection::<User>()?.insert(7, 1, &User("Alex".into()))?;
    tx.collection::<Task>()?.insert(7, 1, &Task("Publish".into()))
})?;

let peer = db.peer(1024 * 1024)?;
let before = peer.snapshot();
let (version, task) = before.collection::<Task>()?.get_versioned(7)?.unwrap();
assert_eq!(version, created);
db.collection::<Task>()?.update(7, version, 2, &task)?;
peer.sync()?;

let after = peer.snapshot();
assert_eq!(before.collection::<Task>()?.ids(1, None, 25)?, [7]);
assert_eq!(after.collection::<Task>()?.ids(2, None, 25)?, [7]);
assert_eq!(after.collection::<User>()?.ids(1, None, 25)?, [7]);
let raw = after.collection_by_name("users")?.get_raw(7)?.unwrap();
assert_eq!(raw.body, b"Alex");
# }
# std::fs::remove_file(path)?;
# Ok(())
# }
```

## Database-assigned identities

Use `let id = db.collection::<User>()?.create(1, &user)?;` for a new record in group 1. The authoritative writer seeks the greatest historical ID for that collection and allocates the next number under the same write lock as the commit. The first generated ID is 1. Failed writes publish nothing. Overflow fails without wrapping. IDs are scoped to the collection, so different entity types may share the same number. Revisions remain database-wide.

Use `transaction_with` to return IDs to the application after a successful commit. An ID created inside the closure can be used immediately as a typed reference.

```rust
use rust_database::{Database, Result, discussion::{Author, AuthorKind, Message, Thread}};
# fn main() -> Result<()> {
# let path = std::env::temp_dir().join(format!("batch-doc-{}.redb", std::process::id()));
# {
let db = Database::builder()
    .collection::<Author>()
    .collection::<Thread>()
    .collection::<Message>()
    .open(&path)?;
let (revision, (topic, opening)) = db.transaction_with(|tx| {
    let author = tx.collection::<Author>()?.create(0, &Author {
        name: "Alex".into(), kind: AuthorKind::Human,
    })?;
    let topic = tx.collection::<Thread>()?.create(0, &Thread {
        title: "Release plan".into(), creator: author,
    })?;
    let opening = tx.collection::<Message>()?.create(0, &Message {
        thread: topic, author, reply_to: None, text: "Which checks are left?".into(),
    })?;
    Ok((topic, opening))
})?;
let view = db.peer(1024 * 1024)?.snapshot_at(revision)?;
assert_eq!(view.resolve(opening)?.unwrap().thread, topic);
# }
# std::fs::remove_file(path)?;
# Ok(())
# }
```

The first staged `create` acquires the writer until commit or abort. Keep the closure short and avoid waiting on any other writer. Nested writes to the same database on that thread return an error while the lock is held. Propagate staging errors with `?`. An aborted batch consumes no IDs. A subsequent batch can reuse those numbers, so keep provisional IDs inside the closure until commit succeeds.

Each collection advances independently, including past explicit IDs staged earlier in the batch. A later explicit insert that collides with an allocated ID rejects the batch. Use `transaction` when the caller only needs the revision.

Explicit-key insert remains available for imports. The example above uses explicit values to demonstrate namespace isolation. The [discussion example](discussions.md) uses generated IDs throughout.

## Invariants

- Each name selects distinct durable location, body and group index trees. The original unnamed byte API keeps its existing tables. Empty and duplicate registered names fail. Lookup by name is read-only and restricted to registered collections.
- Cache keys include the collection name, even for absent records. All collections in a peer share its eviction budget and visible revision. Reading through a held snapshot cannot mix revisions.
- A transaction stages typed inserts, conditional updates and conditional deletes. Validate each version against the pre-commit state. Reject empty batches and repeated writes to the same collection and ID. Any propagated closure error or commit conflict aborts the batch. Persist all affected keys and indexes in one storage transaction at one new revision.
- Opening a database requires the stored set of names and codec IDs. The default codec ID is the fully qualified Rust type name. Override `Entity::codec_id` with a stable, versioned string for durable data. A format change under the same ID cannot be detected in a hand-written entity. The derive adds a layout fingerprint to its codec ID and does detect it. List earlier codec IDs in `Entity::PREVIOUS_CODECS` to keep reading them. A legacy file records names only. Its first successful open adopts the provided codec IDs and builds incoming reference counts from existing outgoing edges.

## Deletion and time travel

```rust
use rust_database::{Database, Result, discussion::{Author, AuthorKind, Thread}};
# fn main() -> Result<()> {
# let path = std::env::temp_dir().join(format!("delete-doc-{}.redb", std::process::id()));
# {
let db = Database::builder().collection::<Author>().collection::<Thread>().open(&path)?;
let creator = db.collection::<Author>()?.create(0, &Author {
    name: "Sam".into(), kind: AuthorKind::Human,
})?;
let thread = db.collection::<Thread>()?.create(1, &Thread {
    title: "Draft".into(), creator,
})?;
let peer = db.peer(1024 * 1024)?;
let before = peer.snapshot();
let (version, _) = before.collection::<Thread>()?
    .get_versioned(thread.raw())?.ok_or("missing thread")?;
let revision = db.collection::<Thread>()?.delete(thread, version)?;
peer.sync()?;
assert!(peer.snapshot().resolve(thread)?.is_none());
assert!(peer.snapshot_at(before.revision())?.resolve(thread)?.is_some());
let timestamp = db.commit_micros(revision)?.unwrap();
let as_of = db.revision_at_micros(timestamp)?.unwrap();
assert_eq!(as_of, revision);
# }
# std::fs::remove_file(path)?;
# Ok(())
# }
```

Deleting a referenced record fails unless the same transaction removes all incoming references. Stage changes through `tx.collection::<T>()?.delete(id, version)?` in any order. The writer retracts group membership and outgoing links at the deletion revision and reserves the ID permanently. Old versions remain readable. Deletion does not erase history from disk.

Commit times are nondecreasing Unix microseconds recorded in the same transaction. A lookup returns the latest revision at or before the requested time, including ties. Revision zero and commits made before timestamp support have no recorded time. Revision numbers give the exact order.

## Named field indexes

Declare each exact-match key on the entity. A unique key can have one live owner per collection. A regular key can match any number of IDs.

```rust
use rust_database::{Database, Entity, Index, Result};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Member { email: String, team: String }

impl Entity for Member {
    const NAME: &'static str = "members";
    const INDEXES: &'static [Index<Self>] = &[
        Index::unique("email", |m| m.email.to_ascii_lowercase().into_bytes()),
        Index::new("team", |m| m.team.as_bytes().to_vec()),
    ];
    fn encode(&self) -> Result<Vec<u8>> { Ok(bincode::serialize(self)?) }
    fn decode(bytes: &[u8]) -> Result<Self> { Ok(bincode::deserialize(bytes)?) }
}

# fn main() -> Result<()> {
# let path = std::env::temp_dir().join(format!("index-doc-{}.redb", std::process::id()));
# {
let db = Database::builder().collection::<Member>().open(&path)?;
let alex = db.collection::<Member>()?.create(0, &Member {
    email: "Alex@example.org".into(), team: "reviewers".into(),
})?;
let view = db.peer(1024 * 1024)?.snapshot();
let (id, member) = view.find_unique::<Member>("email", "alex@example.org")?.unwrap();
assert_eq!(id, alex);
assert_eq!(member.team, "reviewers");
let page = view.lookup::<Member>("team", "reviewers", None, 20)?;
assert_eq!(page, [alex]);
let next = view.lookup::<Member>("team", "reviewers", page.last().copied(), 20)?;
assert!(next.is_empty());
# }
# std::fs::remove_file(path)?;
# Ok(())
# }
```

Local, published and TCP snapshots expose the same methods. `lookup` returns ascending typed IDs after an exclusive cursor without reading record bodies. `find_unique` resolves the matching record, returns `None` on absence and rejects non-unique indexes. Queries compare bytes exactly. Apply the same normalization on writes and lookups. Each extractor produces one value, including the empty byte string. The encoded prefix including collection and index names must fit in 8,192 bytes.

The writer releases previous claims before checking the final claims. Swaps and reuse after deletion work within one transaction. Duplicate claims abort the entire commit. A pinned snapshot retains its former memberships and owners.

Index names, kinds and definitions are part of the stored schema. Reordering declarations is safe. Adding, removing or redefining an index makes `open` fail until [`open_or_migrate`](migration.md) has rebuilt it. The database cannot compare function bodies, so change the string passed to `Index::defined_by` whenever you change an extractor. The derive does this from the field list.

`Index::ascending`, `Index::descending` and `Index::partitioned` declare ordered indexes, which `Query::range` reads.

See the [collection acceptance tests](../tests/collections.rs) for isolation, offline reads, rollback and reopening with a different registration order.
