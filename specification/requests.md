# Retryable writer requests and history

Call `Database::transaction_once` at the authoritative writer. Use a fresh globally unique 128-bit request ID for each operation and persist it at the caller until acknowledgement. Retry a lost response using that ID, the same request bytes and the same result type.

```rust
let receipt = db.transaction_once(request_id, &encoded_request, |tx| {
    tx.collection::<Author>()?.create(0, &author)
})?;
let author_id = receipt.value;
let revision = receipt.revision;
```

Include the caller scope, operation, every argument, expected versions and codec version in the canonical bytes. The writer compares a SHA-256 digest of those bytes. It cannot verify that a closure corresponds to the supplied input. Authenticate and authorize callers before checking receipts. Use only database operations in the closure. The writer lock spans the check, closure, result encoding and commit.

The receipt and writes commit together. The original revision and bincode-encoded value survive a restart and later edits. Successful retries report `replayed == true` without executing the closure. Different input under the same ID fails. A failed operation leaves no receipt and can run again. Receipts persist indefinitely in the writer database. Each encoded result must fit in `MAX_RECORD` bytes. Typed IDs serialize as their numeric value with collection identity supplied by the Rust type.

## Reading committed history

- `db.changes_since(0, 25)?` returns up to 25 whole commits in ascending order. Each carries its revision, optional Unix timestamp in microseconds and changed record identities ordered by collection and ID. A deletion sets `deleted` on that record. The empty collection name represents raw bytes.
- `db.history(author_id, 0, 25)?` and `db.raw_history(id, 0, 25)?` seek one record's versions and final tombstone. No query reads record bodies. Use `peer.snapshot_at(version.revision)?` for historical values after synchronizing the peer.
- Pass the last returned revision as the next exclusive cursor. Future cursors fail. Each call observes one writer snapshot, so another page can include newly committed revisions.

See [request and history tests](../tests/requests.rs).
