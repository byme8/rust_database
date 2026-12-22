# Implementation plan

## First increment — move a task between projects

Build one complete path through the public API. A project is an index group, a task is a record, and the group-to-ID index provides reverse traversal. Keep the original Store replication tests as a separate baseline. The new Database uses its own file and schema. Do not open an existing Store file expecting migration.

| Owner | Deliverable | Acceptance |
|---|---|---|
| Acceptance agent | Public integration tests before implementation | Two peers observe different revisions of the same task, then converge. A stale move fails. |
| Storage agent | Durable version and membership indexes | One commit updates forward and reverse lookups. An ID page reads no bodies. |
| Cache agent | Bounded LRU cache | Eviction, replacement, oversized entries and zero capacity are deterministic. |
| Integration lead | Database, Peer and Snapshot, verification | A peer fetches pages and bodies on demand. A held view stays fixed across synchronization. |

Use independent peer caches over one in-process durable source. Publication consists of explicitly advancing a peer's visible revision. Offline mode blocks source access. This exercises the read contract before a network transport exists. Index reads count logical source requests, not physical disk I/O. The cache budget accounts for weighted entries, separately from the storage engine cache and caller-owned results.

## Current status

The [discussion example](discussions.md) uses typed IDs, atomic target checks and versioned reverse indexes. It also runs against [remote snapshots](remote-peers.md). Models can be [derived](../README.md#define-the-model).

[Typed collections](collections.md) and conditional multi-collection batches are implemented, as are [migrations](migration.md). The numeric API remains available for the unnamed collection.

The first increment passes the [peer acceptance suite](../tests/peer.rs). The source stores immutable body versions and versioned group membership changes. A peer caches 64-ID pages keyed by group, revision and exclusive cursor, plus record locations and immutable bodies. The peer mutex serializes cache misses. A group scan can still visit historical IDs that have left it. Future segment trees must bound that cost and allow concurrent independent reads. RemotePeer uses a separate persistent block cache and ordered TCP feed.

## Original increments in dependency order

Increments 1 to 4 are implemented, and this list is kept for their acceptance criteria. Release verification is still open: TLS between two separate machines and recovery time after a crash on a large file have not been measured.

1. **Immutable segment transport.** Local TCP, mutual TLS, cache trimming and publication compaction.
2. **Recent commits and indexing.** The publisher streams ordered manifests and folds the recent tree into the base. Reduce write amplification and verify recovery during interrupted publication. Run the paused-indexer scenario in the [test plan](integration-tests.md).
3. **Typed transactions.** Add typed IDs, schema, references, constraints and atomic batches. Replace the numeric task fixture with the [application example](../examples/guide.rs). Keep the lower-level tests.
4. **Connected applications.** Implement subscriptions, authenticated transport, request deduplication and full offline mirrors. Run separate desktop and API processes against one writer.
5. **Release verification.** Test migration, fault injection, crash recovery and the 1 GiB and 10 GiB history workloads from the [specification](README.md).

For each increment, write public behavior tests first, verify the expected failure, implement the smallest supported path and run `./tools/build-check.sh`. Record unimplemented behavior explicitly. Passing storage tests alone does not qualify a peer feature.
