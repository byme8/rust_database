# Collections

A collection is a durable namespace for one entity type. A group is an indexed value inside that namespace. User 7 and task 7 may share a group number and commit revision while keeping independent bodies, versions and membership histories.

## Implemented Rust API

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

Explicit-key insert remains available for imports and the existing staged batch API. The example above uses explicit values to demonstrate namespace isolation. The [discussion example](discussions.md) uses generated IDs throughout.

## Invariants

- Each name selects distinct durable location, body and group index trees. The original unnamed byte API keeps its existing tables. Empty and duplicate registered names fail. Lookup by name is read-only and restricted to registered collections.
- Cache keys include the collection name, even for absent records. All collections in a peer share its eviction budget and visible revision. Reading through a held snapshot cannot mix revisions.
- A transaction stages typed inserts and conditional updates. Validate each version against the pre-commit state. Reject empty batches and repeated writes to the same collection and ID. Any propagated closure error or commit conflict aborts the batch. Persist all affected keys and indexes in one storage transaction at one new revision.
- Keep names and encodings stable. Changing a name selects a different namespace. The builder checks Rust types within the current process. It cannot detect a new, incompatible codec registered under an existing name after restart.

## Remaining contract

The [discussion API](discussions.md) implements typed IDs and references. Add durable schema versions, migrations, derived codecs and multiple named scalar indexes per collection. A relationship key must identify the target collection and ID as well as the source collection and field. Future remote commit messages must carry every affected collection and apply the complete batch before advancing visibility. The legacy Store replication API only handles byte records.

See the [collection acceptance tests](../tests/collections.rs) for isolation, offline reads, rollback and reopening with a different registration order.
