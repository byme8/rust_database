# Integration test plan

## Executable today

Run `cargo test --test discussion --test references` for [discussion history](discussions.md), forward references, reverse-index updates and offline cache isolation.

Run `cargo test --test collections` for [typed collection tests](../tests/collections.rs). Test identical IDs, groups and revisions, shared snapshots, offline cache isolation, reordering on reopen and rollback on conflict.

Run `cargo test --test storage --test replication --test peer` for the public API suites or `./tools/build-check.sh` for all checks. Each test owns a temporary directory with separate redb files. No network service is needed.

| Suite | Observable outcome |
|---|---|
| [In-process peers](../tests/peer.rs) | A move updates both groups atomically. Cold historical views stay stable. Verify stale writes, pagination across pages, body-free ID reads, offline misses and eviction followed by historical refetch. |
| [Storage](../tests/storage.rs) | Empty and maximum-sized records survive reopen. An oversized update leaves the previous value and revision intact. |
| Storage | Four concurrent writes to one ID receive consecutive revisions. A replica sees the value assigned to each revision regardless of thread scheduling. |
| Storage | A child exits without closing either database after applying one of two commits. Reopening recovers exactly that prefix and resumes at the second commit. |
| [Replication](../tests/replication.rs) | Two replicas stop at different revisions, reopen independently and converge after another write. Compare all 32 original versions with generated payloads. |
| Replication | Wrong identities, role changes, writes to replicas and invalid replication directions fail without advancing the durable revision. |

A separate unit test injects gaps and duplicate or conflicting messages through the private apply path. Public pull cannot generate malformed entries. The process test covers exit after commit. Mid-commit failures and power loss require separate fault injection.

## Next executable scenario — a peer opens a project

Use the [task board API](application-api.md) against both local storage and an instrumented remote segment store. Keep a simple expected list of IDs independent of the engine. Create a writer, a desktop peer and an API peer with independent caches. Pause indexing at revision 100. Seed project A with open tasks 1–26 in due order, project B with task 27 and an unrelated archive in separate segments. Commits 101–103 affect only the archive. Wait for explicit revision barriers instead of sleeping.

| Action | Required result |
|---|---|
| Open at 103 with an empty cache | Fetch manifest and recent suffix. No archive body reads or replay of commits 1–100. |
| Request A's first 25 IDs | Return 1–25 in order. Fetch only required index paths, zero bodies and zero query calls to the writer. |
| Fetch task 7 and repeat | First fetch reads its body. Warm repeat performs zero additional segment requests. |
| Subscribe to A and hold a view at 103 | Initial page contains 1–25. Pause delivery to the API peer. |
| Move task 7 to B at 104 | Desktop sees 1–6 and 8–26. One delta removes 7 and adds 26. B contains 7 and 27. The old view and paused peer retain 7 in A. |
| Resume delivery, then publish the 104 manifest | Both peers agree before and after switching roots. No second subscription delta for the same move. |
| Evict the old page, then read the held view | Refetch the original segment and resolve task 7 to A. |
| Disconnect with only A cached | Covered queries work. An uncached archive lookup reports MissingSegment. A covered absent ID reports NotFound. A full mirror succeeds on the archive lookup. |

Record requests by peer, segment ID, kind, bytes and revision. Reset counters between steps without flushing cached data. Inject pauses and failures at the storage and stream boundaries. Report the seed, applied revision, manifest revision and request trace on failure.

## Further release gates

- **Integrity** — Reject stale versions, dangling references and duplicate keys. Assert unchanged forward and reverse indexes, revision and subscription stream after rejection. Exercise cascade cycles and set-null.
- **Recovery** — Drop a response after durable commit and retry the same request ID. Expect one revision. Interrupt manifest installation and replica apply on either side of publication. Reject corrupt segments before caching. Verify the same history after reconnect.
- **Scale** — Run the [resource test](README.md#delivery-and-verification) separately from the fast suite. Force recent-index spill with indexing paused. Compare every page with the independent expected order. Record peak cache and buffer counters separately from process memory. The small history fixture alone cannot prove bounded memory.
- **Deployment** — Repeat the move across separate processes with authenticated transport. Disconnect one peer and verify the other continues. Reject unauthorized segment requests and incompatible schemas before exposing data.
