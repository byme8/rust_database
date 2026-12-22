# Embedded Rust database

**Target** — A native application or API service can query locally available data while disconnected, follow typed relationships, and observe committed changes from other instances. The first release must work with history larger than RAM and with multiple independently stored replicas. A standalone installation runs the same engine with an embedded writer.

## Start here

- [Library guide](../README.md) explains how to use what is implemented today: models, queries, writes, migrations and remote readers.

- [Thread browser and benchmarks](../demo/README.md) covers the native GPUI demo, fixture generation and measured inbox queries.

- [Remote peers](remote-peers.md) explains live publication, historical snapshots, offline reads and current limitations.

- [Discussion history](discussions.md) shows the working author, message, reply and thread-link APIs.

- [Collections](collections.md) defines durable namespaces, typed access and atomic cross-collection writes.

- [Implementation plan](implementation-plan.md) lists parallel work and the acceptance criteria for each increment.

- [Original API proposal](application-api.md) maps the first design to the API that was built.
- [Integration test plan](integration-tests.md) separates executable coverage from planned peer behavior.
- [Datomic-style peer architecture](peer-architecture.md) traces a read and a write through immutable segments, the recent in-memory index and a shared transactor.

The application embeds a peer that executes queries locally. A connected peer fetches immutable index and data segments directly from storage as needed and overlays recent commits. Standalone mode embeds all roles. Both modes are first-release requirements.

## Working set and persistence

- Use redb initially for durable ordered trees, transactional updates and a configurable page cache. Keep storage-specific types behind the engine boundary. Open existing files by reading metadata and tree roots. Normal startup must never enumerate records, replay all history or rebuild indexes.
- Persist primary, unique, ordered secondary and reverse relationship indexes. Load only the paths and pages a query touches. An index-only query need not fetch entity bodies. Fetch related data on traversal. No implicit recursive object loading.
- Replicate ordered changes independently of query activity. Connected peers fetch historical segments on demand. A full disk mirror provides complete offline coverage. Eviction from RAM never removes durable local data.
- Set a per-instance page-cache budget. Bound change batches by bytes and count, stream query results, and limit transaction and record sizes. Track cache usage separately from writer buffers, caller-owned results, pinned snapshots and OS file caching. Expose cache hits, misses, reads, replication lag and retained disk bytes. Never promise zero I/O for a cold lookup.
- Keep immutable versions by entity and commit number, including deletion tombstones. Point-in-time lookup finds the last version at or before the requested commit. Keep current indexes separate from historical scans. Retain history by default. Reclaim obsolete physical pages without discarding logical history. Surface disk exhaustion as a failed write, never silently truncate history.

## Application contract

Illustrative Rust surface, independent of storage format.

```rust
let view = db.snapshot()?;
let task = view.get(task_id)?;
let project = view.get(task.project)?;
let tasks = view.related(Task::project, project.id)?;
let changes = db.subscribe(open_tasks(project.id).limit(25)).await?;
```

- Define entities with stable type and field identifiers, typed Id<T> and Ref<T>, optional references, unique fields and declared indexes. IDs remain stable across replicas. Many-to-many links use association entities with two indexed references and a unique pair.
- A snapshot observes exactly one committed revision across all traversals. Concurrent commits become visible to new snapshots. Release pinned pages when the view drops. Report an error for a requested future revision.
- Transactions support insert, update and delete across entities. Validate the final proposed state at the writer. Enforce uniqueness and referential integrity, including references created in the same transaction. Default delete policy is restrict. Allow explicit cascade with cycle detection and set-null on optional fields.
- Publish entity versions, index removals and additions, reverse edges, change record and revision atomically. Failure exposes none of them. Require expected versions for updates based on stale reads. Acknowledge durable commits only after storage confirms them.
- Queries support equality, ordered ranges, composite keys, relationship traversal and deterministic pagination within a snapshot. Make full scans explicit. Subscriptions deliver an initial result and revision, followed by ordered additions, changes and removals after local commit or replica apply. Slow consumers receive a resync signal instead of an unbounded queue.
- Persist schema and format versions. Reject incompatible files or streams before applying changes. Run migrations explicitly, with resumable index backfills and atomic activation.

## Replication protocol

1. One authoritative writer per database orders commits. Standalone writes call it locally. Connected clients submit mutation batches with a request ID and expected versions. Persist deduplication outcomes so retry after a lost response returns the original result.
2. Bind each replica to a database identity and schema version. Bootstrap from a consistent manifest at revision R and continue at R + 1. Full mirrors also fetch the referenced segments. Bounded replay from zero is reserved for small fixtures. Verify and install checkpoints atomically.
3. Each change carries identity, revision and all mutations for one transaction. Apply in order using the same storage path as local writes. Persist the applied revision in the same transaction. Ignore verified duplicates, reject conflicting entries and stop at gaps. Resume from the last durable revision after restart.
4. Read locally at the last applied revision. Expose the revision and a wait-until-applied operation with timeout for read-your-writes across replicas. Disconnected replicas serve covered reads and explicitly report missing segments. Reject disconnected writes explicitly. Automatic failover and merging divergent writers are outside this release.
5. Test the protocol first in process with independent files, then over an authenticated, encrypted connection between separate processes. Only trusted peers authorized for the entire dataset may access shared segments or receive a full replica. An untrusted UI must use a scoped API. A native desktop app can host the database. Browser persistence requires a separate adapter.

## Delivery and verification

Each milestone includes tests. The first release requires all four.

| Milestone | Acceptance criteria |
|---|---|
| 1. Storage and replication kernel | Write versions to disk, reopen, seek current and historical values, and incrementally synchronize two replicas with independent cache budgets. Test interruption, replay and wrong source. |
| 2. Peer reads and typed transactions | Pass the [segment and overlay tests](peer-architecture.md#required-integration-tests). Move a task between projects. Both reverse indexes and the forward reference change together on every replica. Verify duplicate keys, dangling references, delete policies, rollback and concurrent snapshots. |
| 3. Application API | Run the same task-list example embedded and behind an API. Verify pagination, subscription resync, schema migration and read-your-writes. |
| 4. Network and resource validation | Run one writer and two remote replicas. Inject gaps, duplicates, disconnects, process kills, disk-full errors and checkpoint interruption. Compare revisions and contents after recovery. |

For the resource test, generate at least 1 GiB of historical payloads under a 16 MiB cache budget, then repeat with ten times the history and the same active set. Measure cold startup, page reads, peak memory, warm lookup latency and catch-up throughput. Fail if ordinary open scans history, a point lookup scans unrelated records, a warmed resident lookup fetches storage pages, or cache and replication buffers exceed their configured budgets. Report process memory separately. Establish latency targets from measurements on the intended hardware.

SQL compatibility, multi-writer consensus, offline write merging, arbitrary historical joins and browser deployment are outside the first release.
