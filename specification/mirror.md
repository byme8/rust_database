# Complete offline mirrors

Use a dedicated directory to keep the full published history available after the server stops. Normal peer startup remains lazy. A mirror is an explicit, synchronous operation that can transfer every published record. Use only a trusted source and a destination allowed to hold the full dataset.

```rust
use rust_database::{PublishedSnapshot, RemotePeer, Result};
use std::path::Path;

fn refresh(peer: &RemotePeer, directory: &Path) -> Result<PublishedSnapshot> {
    peer.sync()?;
    let revision = peer.mirror(directory)?;
    let snapshot = PublishedSnapshot::open_local(directory, 16 << 20)?;
    assert_eq!(snapshot.revision(), revision);
    Ok(snapshot)
}
```

Open the same directory with `PublishedSnapshot::open_local` on a later launch, including while disconnected. Use `snapshot_at` for any revision from the first publication through the mirrored revision. History that existed only at the writer before first publication stays there.

- The operation pins the peer's current manifest. Later commits and follower updates do not change the transfer. Run it again to advance the mirror.
- The destination has a separate role and exclusive writer lock. It refuses incompatible schemas, foreign identities, older revisions and older checkpoints at the same revision. Readers can continue using an earlier snapshot.
- The mirror checks SHA-256 addresses for the base, recent and history trees and record bodies, including data reachable only through archived snapshots. It streams archived manifests in batches of 16 and memoizes up to 8,192 visited pages. Very large histories may require repeated disk reads.
- The transfer writes individual verified blocks before replacing the destination HEAD. If interrupted, retry with the same directory. The operation traverses the graph again and reuses valid destination blocks. A failed transfer can leave extra blocks and does not advertise an incomplete new snapshot.
- The working peer cache and mirror can both consume disk space for downloaded blocks. Trimming the working cache leaves the mirror intact. The mirror retains old blocks indefinitely.

[Integration tests](../tests/mirror.rs) cover interruption, offline access after cache eviction, nested history, repair, and destination checks.
