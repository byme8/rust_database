# Remote peer prototype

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

The server accepts unauthenticated, unencrypted reads on loopback. Any local process with the address can read the published dataset. Use trusted local test data. Writes go through the local Database or Discussions API. Readers need no writer connection or access to its redb file. Writer commit, publication and visibility on a peer are separate events. A wait timeout leaves the original write committed.

## How publication and reads work

1. The writer saves changed collection keys and relationship targets with each transaction. The first publication scans the change directory to export current versions. It establishes the oldest remotely available revision. Preexisting history stays at the writer.
2. Each later publication uses a consistent redb read transaction. A manifest identifies the database and immutable roots for the base, recent changes and archived revisions. SHA-256 addresses separate body and tree blocks. Changing a key rewrites its tree path. Old roots stay readable.
3. A background publisher checks the committed revision at the configured interval. It preserves intervening revisions even when several commits arrive together. Every 128 revisions, or on explicit checkpoint, recent changes fold into a new base. Publication replaces HEAD after persisting the blocks. A failed publication can leave unreachable blocks.
4. A remote peer fetches the manifest at connection. A TCP feed sends successive revision descriptors and heartbeats. The follower checks identity and ordering, persists its position and reconnects after errors. The follower interval controls retry delay. The server checks for new publications every 100 ms. Manual sync jumps to the latest manifest. Use snapshot_at for earlier published commits.
5. Query execution stays in the peer. Index-only reads merge ordered base and recent entries, applying removals before the limit. A body lookup first resolves the immutable body hash. Reads check RAM, local disk and then the server. Offline misses return errors. The reader verifies checksums and can replace damaged cached blocks when connected.
6. The RAM LRU budget covers block payloads. Explicit trim_disk_cache removes older downloaded blocks by file modification time and preserves the manifest. This maintenance pass enumerates local cache files. Concurrent downloads can exceed the requested target. The publisher retains old blocks indefinitely. No automatic disk quota or garbage collector is implemented.

## Verification and remaining work

- [Remote tests](../tests/remote.rs) cover ordered merges, split pages, old roots, checkpoint rollover, cache eviction and wrong-source protection.
- [Live tests](../tests/live.rs) cover interrupted followers, historical reverse links, a separate reader process, and discussion queries after offline restart.
- Run `cargo test --release --test history_scale -- --ignored --nocapture` separately. This [workload](../tests/history_scale.rs) writes 10 GiB of logical payload history and can require over 20 GiB of temporary disk. It keeps one 1 MiB record active. Both 1 GiB and 10 GiB checkpoints required zero peer block downloads at open, two for the first ID and record lookup, and zero additional downloads over 100 warm reads. This measures peer demand after checkpoint preparation. It does not establish total memory bounds, startup cost on the writer or performance with a large active index.
- Production work remains on authentication, transport encryption, remote write submission, schema compatibility checks, batching publication I/O, disk retention, full mirrors and fault injection during publication. The recent index is an immutable disk tree with a bounded reader cache. Reactive query deltas remain separate future work.
