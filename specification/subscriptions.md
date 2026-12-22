# Query subscriptions

Use a subscription to keep a small result page in sync with a database or peer. The query returns ordered pairs of stable, unique row keys and comparable projected values. Include the version in the value when the screen should notice even an edit that leaves all displayed fields unchanged.

```rust
use rust_database::{Database, Event, Result};

fn observe(db: &Database) -> Result<()> {
    let mut feed = db.subscribe(64, |view| {
        view.ids(1, None, 25)?.into_iter().map(|id| {
            let item = view.get(id)?.ok_or("missing item")?;
            Ok((id, item.body))
        }).collect()
    })?;

    // Run this loop again on the next refresh tick.
    while let Some(event) = feed.try_next()? {
        match event {
            Event::Initial { revision, rows } => println!("Replace at {revision} with {rows:?}"),
            Event::Delta { revision, changes } => println!("Apply at {revision} in order {changes:?}"),
            Event::ResyncRequired => feed.resync()?,
        }
    }
    Ok(())
}
```

Registration pins and evaluates a snapshot immediately. The first poll returns that page even if further commits have already arrived. Database subscriptions observe commits directly. A local peer observes only its synced revisions. A remote peer observes revisions installed by sync, reconnect or its background follower. Polling a subscription never advances another peer.

Each poll replays visible revisions in order until the next changed page or the sampled head. A checkpoint at the same revision produces no second event. Unchanged projections advance `feed.revision()` silently. A storage error or invalid query result leaves the failing revision pending for retry. Keep the query deterministic and read from the supplied snapshot. Poll on a worker thread when reads can block.

Apply each delta as one update, processing its `RowChange` entries sequentially. Positions are zero-based and relative to the result of the preceding operation. Remove a moved row at `from` before inserting it at `to`. A moved row can also receive a changed value. When a row leaves a limited page the next matching row can enter in the same delta.

The first argument limits outstanding revisions, including revisions unrelated to the query. A larger gap produces one `ResyncRequired` event and pauses delivery until `resync()` succeeds. The next poll returns an initial page. There is no background event queue. A subscription retains one page of at most 4,096 rows. Callers must bound query allocation and projected payload sizes. Queries are reevaluated per revision and reordering can take quadratic time, so prefer short pages.

Run `cargo test --test subscription` for the [integration tests](../tests/subscription.rs).
