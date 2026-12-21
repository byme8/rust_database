# Peer architecture

The design follows [Datomic's Peer model](https://docs.datomic.com/index.html) and its [memory index and segment cache](https://docs.datomic.com/operation/caching.html). The application contains the query engine. The transactor decides which changes commit. Storage supplies immutable pieces of the database directly to peers. Rust entities and typed indexes are our own data model.

```text
 Desktop process                   API service process
 ┌─────────────────────────┐       ┌─────────────────────────┐
 │ UI → Rust peer          │       │ Handler → Rust peer     │
 │ query engine, snapshots │       │ query engine, snapshots │
 │ recent index, RAM cache │       │ recent index, RAM cache │
 │ persistent disk cache   │       │ persistent disk cache   │
 └─────────────────────────┘       └─────────────────────────┘
             │                                  │
             ├── submit writes / follow commits ┤
             │         ↕ transactor             │
             │         ↓ durable log            │
             │         ↓ background indexer     │
             └── read immutable storage ────────┘
                  manifests, trees, bodies
```

In standalone mode all roles live in one process and storage lives on local disk. A server can host a peer alone or also host the writer and storage. In connected mode a trusted peer can execute a new query without sending the query to the writer. A storage request names a segment. A write request contains typed mutations and preconditions. Replicating the entire physical database is optional.

## What a snapshot owns

A manifest records the database identity, schema, indexed revision B and immutable tree roots. A snapshot at T owns a consistent manifest plus the effects of commits in (B, T]. It pins the logical versions needed for reads. It does not pin every page in RAM. Calling snapshot again can return a newer T. The old view never advances.

| Structure | Ordered key or lookup | Purpose |
|---|---|---|
| Current entities | type, ID | Locate a version and immutable body |
| Secondary index | type, index, field values, ID | Seek, sort and paginate without loading every body |
| Reverse references | target type, target ID, source field, source ID | Find incoming edges and enforce deletion rules |
| Version history | type, ID, revision | Seek the preceding version or tombstone |
| Recent index | Same logical keys, revision and add/remove operation | Overlay committed changes since B on every affected tree |

Large bodies live separately. Index leaves contain IDs and version references, with optional covering fields. Cache entries use database identity and immutable segment identity. Validate fetched bytes against their manifest references before admitting them. Eviction discards a local copy. It never changes the meaning of a snapshot.

## One read and one move

1. A desktop peer opens at B = 100 and receives commits 101–103. It builds sorted recent changes only for this suffix. Opening never replays the database from revision one.
2. A screen asks for the first 25 open tasks in project A. The peer seeks the composite tree, checking RAM, local disk and then shared storage for each missing segment. It merges base entries with recent additions and removals in key order, then applies the limit. Only visible task bodies are fetched. A second query can reuse these pages even with a different limit.
3. Another peer moves task 7 from A to B. The transactor validates its expected version and target reference, then durably appends commit 104. The commit describes the body change, removal of old index keys and insertion of new ones. The writer can acknowledge before other peers apply it.
4. Each peer applies the complete change to a new recent index and publishes revision 104 atomically. Existing views at 103 still find task 7 in A. New views find it in B. A subscription to A removes task 7 and fills the vacant row if needed.
5. The indexer writes changed tree paths and publishes a manifest through 104 only after every referenced segment is durable. A peer at 106 can now swap to that manifest plus 105–106. Retire the covered suffix only when older readers release it. Unchanged segments remain reusable.

## Recovery and bounds

- Persist the manifest reference and contiguous applied position with the recoverable suffix. On restart verify them together. Fetch missing commits in order. If a suffix is unavailable, install a newer consistent manifest and resume. Never advertise a revision with missing changes.
- Cap the recent index independently of the segment cache. Spill sorted changes to local disk when indexing falls behind. If disk space runs out, stop advancing and report lag. Keep the last valid view readable.
- Retain immutable roots and segments required by live snapshots and checkpoints. Reclaim unreachable storage only after those readers are safe. Preserve historical entity versions independently of old physical roots.
- A **connected peer** stores the manifest, recent changes and requested segments locally. Offline cache misses return MissingSegment, never an empty result. A **full mirror** downloads and verifies all segments for a revision before advertising complete offline coverage. Standalone storage is complete by construction. Both use bounded RAM.
- The current redb prototype implements local version seeks and ordered full replay. It does not implement shared immutable trees, a recent overlay or remote segment reads. Introduce a segment store with local-file and remote implementations, then test both through the same peer API.

## Required integration tests

Use one writer, two peers, an instrumented segment store and a paused indexer. Reproduce the move above before and after manifest publication. Count segment requests and body reads. Verify zero remote fetches for a warm repeat, no body reads for an ID-only query, and no query requests to the writer. Evict a page and confirm that revision 103 can refetch its original contents. Disconnect both peers and distinguish a missing page from a missing entity. Restart during manifest installation, resume at a contiguous revision, and compare results with the writer. Force the recent index to spill and verify identical ordered results without duplicate IDs.
