# Remote peers

The [guide](../README.md#read-from-other-machines) covers everyday use. This page describes how publication works underneath.

Run `cargo run --example live_discussions` to publish a conversation, follow a reply from an independent cache, query two snapshots and reopen the reader after shutting down the writer and server. The [example](../examples/live_discussions.rs) removes its temporary files on exit.

## Deploying on one machine

Use three separate paths for the writer database, published segments and each peer cache. Keep publisher, server and follower handles alive. A peer cache has one owner, including any snapshots that retain that owner. Clone the peer for multiple readers.

```rust
let interval = Duration::from_millis(50);
let publisher = db.publish_in_background(&segments, interval)?;
let server = SegmentServer::start(&segments)?;
let peer = RemotePeer::connect(server.addr(), &cache, 16 * 1024 * 1024)?;
let follower = peer.follow(interval)?;

let revision = db.insert(7, 10, b"draft")?;
follower.wait_until(revision, Duration::from_secs(5))?;
let view = peer.snapshot();
assert_eq!(view.ids(10, None, 25)?, [7]);
assert_eq!(view.get(7)?.unwrap().body, b"draft");
```

`SegmentServer::start` accepts unauthenticated, unencrypted reads on loopback. Any local process with the address can read the published dataset. Use `start_tls_on` with certificates on both sides for a network. `SegmentServer::writer_on` additionally accepts commands that the application defines, sent with `peer.submit`. Readers need no access to the writer's redb file. An application should open peers with `Database::builder()…connect(addr, cache)`, which also declares its collections and so survives [schema upgrades](../README.md#upgrade-when-readers-run-on-other-machines). Writer commit, publication and visibility on a peer are separate events. A wait timeout leaves the original write committed.

## How publication and reads work

1. The writer saves changed collection keys and relationship targets with each transaction. The first publication scans the change directory to export current versions. It establishes the oldest remotely available revision. Preexisting history stays at the writer.
2. Each later publication uses a consistent redb read transaction. A manifest identifies the database and immutable roots for the base, recent changes and archived revisions. SHA-256 addresses separate body and tree blocks. Changing a key rewrites its tree path. Old roots stay readable.
3. A background publisher checks the committed revision at the configured interval. It preserves intervening revisions even when several commits arrive together. Every 128 revisions, or on explicit checkpoint, recent changes fold into a new base. Publication replaces HEAD after persisting the blocks. A failed publication can leave unreachable blocks.
4. A remote peer fetches the manifest at connection. A TCP feed sends successive revision descriptors and heartbeats. The follower checks identity and ordering, persists its position and reconnects after errors. The follower interval controls retry delay. The server checks for new publications every 100 ms. Manual sync jumps to the latest manifest. Use snapshot_at for earlier published commits.
5. Query execution stays in the peer. Index-only reads merge ordered base and recent entries, applying removals before the limit. A body lookup first resolves the immutable body hash. Reads check RAM, local disk and then the server. Offline misses return errors. The reader verifies checksums and can replace damaged cached blocks when connected.
6. The RAM LRU budget covers block payloads. Explicit trim_disk_cache removes older downloaded blocks by file modification time and preserves the manifest. This maintenance pass enumerates local cache files. Concurrent downloads can exceed the requested target. The publisher retains old blocks until `compact_publication(dir, oldest_revision)` rewrites the publication without older history. `collect_unreachable_packs(dir)` removes packs left behind by failed publications. Both run only when called, and there is no automatic disk quota.

## Standalone and offline reads

```rust
db.publish(&segments)?;
let view = PublishedSnapshot::open_local(&segments, 16 << 20)?;
let recent = view.ids(10, None, 25)?;
let at = view.snapshot_at(view.revision())?;
assert_eq!(at.commit_micros(), db.commit_micros(view.revision())?);
```

Local published snapshots and TCP snapshots share one tree reader and history API. Reopen the local snapshot to see newer publications. The writer's `db.peer(...)` still reads redb directly for immediate visibility before publication. Its sync reuses unaffected cached lookups for up to 1,024 changed records. Larger backlogs leave the new index lookups cold.

A peer can start with `RemotePeer::offline(&cache, budget)?` and later call `peer.reconnect(addr)?`. Held snapshots can then fetch missing blocks while staying pinned. A refused or timed-out initial connection can use a valid cached manifest. An online connection can replace a damaged cached HEAD. When that file is unreadable the old identity cannot be verified, so only connect to a trusted source.

## Format and performance

Format 2 stores collection names, codec IDs and commit times. Republish legacy redb data to a fresh directory and use a fresh peer cache. Keep previous publications for any historical snapshots predating the new baseline. There is no automatic conversion of old published history.

The initial build sorts up to 65,536 index entries and constructs pages bottom-up. Larger inputs continue with path updates. The publisher stages immutable blocks in memory, retains roots needed by archived snapshots, and flushes packs at approximately 8 MiB of pending block data. Each pack stores a sorted hash directory followed by block bytes. The publisher syncs packs and their directory before replacing HEAD. Peers still request individual blocks. A locator index over all packs finds the one that holds a block. Its hints are checked, and a wrong or missing hint falls back to searching the packs.

Run `cargo run --release --example publish_bench` for two rounds of individual durable commits with distinct 100-byte bodies. The benchmark reports commit and publish time separately and counts cumulative bytes under the blocks directory. The [multi-pack test](../tests/packed_history.rs) checks pinned history across flushes. The [contract tests](../tests/contract.rs) exercise schema, retractions, timestamps, cache reuse and reconnection.

## Verification and known limits

- [Remote tests](../tests/remote.rs) cover ordered merges, split pages, old roots, checkpoint rollover, cache eviction and wrong-source protection.
- [Live tests](../tests/live.rs) cover interrupted followers, historical reverse links, a separate reader process, and discussion queries after offline restart.
- Run `cargo test --release --test history_scale -- --ignored --nocapture` separately. This [workload](../tests/history_scale.rs) writes 10 GiB of logical payload history and can require over 20 GiB of temporary disk. It keeps one 1 MiB record active. Both 1 GiB and 10 GiB checkpoints required zero peer block downloads at open, two for the first ID and record lookup, and zero additional downloads over 100 warm reads. This measures peer demand after checkpoint preparation. It does not establish total memory bounds, startup cost on the writer or performance with a large active index.
- [Secure transport](../tests/secure.rs), [mirrors](../tests/mirror.rs), [request receipts](../tests/requests.rs) and [subscriptions](../tests/subscription.rs) have their own tests.
- TLS has only been exercised on one machine. Every accepted peer can read the whole dataset. The recent index is an immutable disk tree with a bounded reader cache.

### Local release observations

On the same Mac, the initial 500-record publication took 28.734 s before batching and 30.9 ms with packs. The next 100 records took 6.646 s and 53.1 ms respectively. The initial block directory went from 2,915 files totaling 2,653,488 bytes to one 131,007-byte pack. The second pack brought the cumulative size to 817,780 bytes, including intermediate snapshot history. These are individual runs. Committing the first 500 records individually still took 2.19 s with the new publisher.

The separate 10 GiB history run opened a peer in 19.9 ms, fetched the group and its only active 1 MiB record in 36.0 ms and averaged 20.8 µs per warm read. Opening fetched zero blocks, the cold lookup fetched two and 100 warm reads fetched no more. This fixture repeatedly updates one record. It exercises long history with a small active set and does not measure a 10 GiB active index.
