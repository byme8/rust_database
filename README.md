# rust_database

The main goal of rust_database is to give a Rust application its own embedded database. Your structs are the schema, queries run inside your process, and every revision stays readable until you decide to forget it. Other machines can read the same data through a local cache that also works offline. It is powered by [redb](https://github.com/cberner/redb).

This guide describes what is implemented today. Every snippet comes from [examples/guide.rs](examples/guide.rs), or uses the same model. Run it with `cargo run --example guide`. Files in `specification/` hold design notes and proposals. Where they disagree with this guide, follow the guide.

## Rules

Read these first. Most mistakes come from breaking one of them.

1. Register every collection on the builder, in every process that opens the file.
2. Reads go through a **snapshot**, which never changes. To see newer data call `peer.sync()` and take another snapshot.
3. The database assigns IDs. Use `create`. Keep `insert` with an explicit ID for imports.
4. `update` and `delete` need the **version** you read. If someone changed the record since, they fail and you re-read.
5. Queries always name an index. There is no hidden full scan.
6. Changed a struct's fields, or a type stored inside it? Raise `version` and add an `upgrade` function.
7. Changed or added an index? Edit the attribute and open with `open_or_migrate`. The index is rebuilt.
8. Never rename, reorder or edit a data migration that has already run. Add a new one at the end.
9. The API is synchronous. In a UI or async server, call it from a worker thread.

## Words used here

| Term | Meaning |
|---|---|
| Collection | All records of one struct type, stored under a permanent name |
| Revision | Database-wide commit number. Each transaction adds one |
| Version | The revision that last changed one record |
| Peer | A reader with its own memory cache |
| Snapshot | A read-only view fixed at one revision |
| Group | A number given to each record on write. Pass `0` if you do not need it |
| Publication | A directory of immutable files that other processes and machines read |

## Install

The crate is not on crates.io. Use a git dependency, plus serde for the derive:

```toml
[dependencies]
rust_database = { git = "https://github.com/byme8/rust_database" }
serde = { version = "1", features = ["derive"] }
```

TLS is on by default. If you don't need it, add `default-features = false` and rustls will not be compiled.

## Define the model

```rust
use rust_database::{Entity, Id};
use serde::{Deserialize, Serialize};

#[derive(Entity, Serialize, Deserialize, Debug, Clone)]
#[entity(name = "projects")]
struct Project {
    #[unique]
    slug: String,
}

#[derive(Entity, Serialize, Deserialize, Debug, Clone)]
#[entity(
    name = "tasks",
    version = 2,
    upgrade = upgrade_task,
    ascending(by_due = (project, done, due)),
)]
struct Task {
    title: String,
    #[reference]
    project: Id<Project>,
    #[reference]
    blocked_by: Option<Id<Task>>,
    #[index]
    assignee: Option<String>,
    done: bool,
    due: i64,
}
```

A new struct starts at version 1, so leave out `version` and `upgrade`. This one has already changed once. See [Migrate](#migrate).

| Attribute | Goes on | Effect |
|---|---|---|
| `name = "tasks"` | struct | Permanent storage name. Required. Never change it. The Rust struct itself can be renamed freely |
| `version`, `upgrade` | struct | Current layout number, and the function that reads older ones |
| `#[index]` | field | Exact-match index named after the field |
| `#[unique]` | field | Exact-match index that allows one live record per value |
| `#[reference]` | field | For `Id<T>` or `Option<Id<T>>`. The target must exist, and can be queried in reverse |
| `index(n = (a, b))`, `unique(n = (a, b))` | struct | Exact match on several fields together |
| `ascending(n = (a, b, c))`, `descending(...)` | struct | Exact match on all fields except the last, ordered by the last |
| `#[opaque]` | field | The version check sees only the name of this field's type, not what is inside. For types you do not own |

A struct or enum used **inside** a record needs `#[derive(Layout)]`, or the code does not compile. It lets the database notice when that type changes.

```rust
#[derive(Layout, Serialize, Deserialize)]
enum Priority { Low, High }
```

The last field of an ordered index must be an integer, `bool` or `Id`. Text cannot be ordered yet. For a custom storage format or computed index keys, implement `Entity` by hand as shown in [collections.md](specification/collections.md).

## Open a database

Declare the application's data in one function, and use it for the writer and for remote readers.

```rust
fn app() -> Builder {
    Database::builder()
        .cache_bytes(32 * 1024 * 1024)
        .collection::<Project>()
        .collection::<Task>()
        .migration("2026-12-assign-unowned-tasks", assign_unowned_tasks)
}

let db = app().open_or_migrate(path, |step| println!("{step:?}"))?;
```

| You want | Use |
|---|---|
| Open, create if missing, run pending migrations | `app().open_or_migrate(path, progress)` |
| Open, but fail if a migration is pending | `app().open(path)` |
| Read a publication on this machine without a server | `PublishedSnapshot::open_local(dir, cache_bytes)` |
| Read from a server | `app().connect(addr, cache_dir)`, or `connect_tls` |
| Read the last downloaded data with no network | `app().offline(cache_dir)` |

`RemotePeer::connect(addr, cache_dir, cache_bytes)` also exists. It does not know your collections, so it cannot protect an older reader during an upgrade.

There is no server to start for local use. Several processes can open the same file and take turns through `<file>.lock`, so leave that file in place. A process waits up to 10 seconds for its turn.

## Query

Get a snapshot, build a query, then ask for a page. The same `Query` works on local, published and remote snapshots, because all of them implement `Reader`.

```rust
let peer = db.peer(16 * 1024 * 1024)?;
let view = peer.snapshot();

let found = Query::<Project>::equal("slug", "release").page(&view, None, 1)?;
let mine = Query::<Task>::equal("assignee", Some("alex"))
    .filter(|task| task.title.starts_with('s'))
    .page(&view, None, 25)?;
let in_backlog = Query::<Task>::related("project", backlog).ids(&view, None, 25)?;
let open = Query::<Task>::range::<i64>("by_due", (project, false), ..).page(&view, None, 25)?;
```

Keep one peer and reuse it, since the cache lives there. `page` returns rows with `id`, `version` and `value`. `ids` returns only IDs and does not read the records.

### Which query and which index

| Question | Query | Needs |
|---|---|---|
| One record, ID known | `view.resolve(id)?`, or `view.versioned(id)?` to edit it | Nothing |
| Field equals a value | `Query::equal("assignee", value)` | `#[index]` or `#[unique]` |
| Several fields equal | `Query::equal("n", (a, b))` | `index(n = (a, b))` |
| Sorted, or between two values | `Query::range::<i64>("by_due", (project, false), 0..=10)` | `ascending` or `descending` |
| Who points at this record? | `Query::related("project", project_id)` | `#[reference]` |
| Everything in a collection | `Query::group(0)` | Records created with group `0` |

To find the index name, look at the struct. `#[index]` and `#[unique]` use the field name, `#[reference]` uses the field name with `related`, and struct-level indexes use the name before `=`. To choose a new index, put the fields you match exactly first and the field you sort by last.

- Pass a value of the same type as the field. Matching is by stored bytes, so an `Option` field needs `Some(value)` and a `u32` field needs a `u32`.
- For an ordered index on one field, pass `()` as the second argument.
- `filter` runs after the index and reads each candidate record. Use it to narrow a small result, not to replace an index.

### Pages

```rust
let mut cursor = None;
loop {
    let page = query.page(&view, cursor, 25)?;
    for row in &page.rows {
        println!("{:?} {}", row.id, row.value.title);
    }
    cursor = page.next;
    if cursor.is_none() {
        break;
    }
}
```

Keep the same snapshot and query while paging. A cursor from another snapshot or query is refused. Stop only when `next` is `None`: a filtered page examines at most 4,096 records, so it can be short or empty and still have more. Change that with `scan_budget`.

## Write

### Create, one or many

```rust
let (revision, project) = db.transaction_with(|tx| {
    let project = tx.collection::<Project>()?.create(0, &Project { slug: "release".into() })?;
    tx.collection::<Task>()?.create(0, &Task { project, ..task })?;
    Ok(project)
})?;
```

A transaction applies completely or not at all. An ID from `create` can be used at once inside the closure. For a single record call `db.collection::<Project>()?.create(0, &project)?`. Keep closures short, because other writers wait. A record can be written once per transaction.

### Update or move

Moving a task to another project is an ordinary update. Every index and reverse reference follows in the same commit.

```rust
fn move_task(db: &Database, id: Id<Task>, project: Id<Project>) -> Result<u64> {
    let view = db.peer(0)?.snapshot();
    let (version, mut task) = view.versioned(id)?.ok_or("no such task")?;
    task.project = project;
    db.collection::<Task>()?.update(id.raw(), version, 0, &task)
}
```

The third argument is the group. Passing a different number moves the record to that group. On `record version conflict`, read again, reapply your change and retry.

### Delete

`db.collection::<Task>()?.delete(id, version)?` fails while another record points at the target. To handle those records too, say what should happen to each reference:

```rust
db.delete_plan()
    .cascade::<Task, Project>("project")
    .set_null::<Task, Task>("blocked_by", |task| &mut task.blocked_by)
    .delete(project_id, version)?;
```

The first type holds the reference and the second is its target. One plan covers up to 4,096 records. Deleted data stays readable in older snapshots, so it is still on disk. To erase it, see [Forget and shrink](#forget-and-shrink).

### Retry safely

If a caller can lose the answer and try again, use `db.transaction_once(request_id, request_bytes, |tx| ...)`. The same ID with the same bytes returns the first result and does not write twice. See [requests.md](specification/requests.md).

## Migrate

Declare every change in code and always open with `open_or_migrate`. It works out what a file needs, including a new or very old one.

| Change | What you do |
|---|---|
| Add, remove, rename, reorder or retype a field | Raise `version`, handle the old one in `upgrade` |
| Change a type used inside a record | The same: raise the record's `version` and handle the old one |
| Add, remove, rename or redefine an index | Change the attribute. The index is rebuilt on open |
| Add or remove `#[reference]` on a field | Change the attribute. Links are rebuilt on open. Every record's target must exist, or opening fails and names the record |
| Add a collection | Register it |
| Fill, split or fix existing data | Add `.migration(name, function)` |
| Remove a collection | Replace `.collection::<Old>()` with `.retire::<Old>()` |
| Rename a collection | Register the new one, copy the data in a migration, retire the old one |

### Change the fields

Keep the old struct in a module and convert it.

```rust
mod v1 {
    #[derive(Entity, Serialize, Deserialize)]
    #[entity(name = "tasks")]
    pub struct Task { pub title: String, #[reference] pub project: Id<Project>, pub done: bool }
}

fn upgrade_task(version: u32, body: &[u8]) -> Result<Task> {
    match version {
        1 => {
            let old: v1::Task = decode_previous(body)?;
            Ok(Task {
                title: old.title, project: old.project, done: old.done,
                blocked_by: None, assignee: None, due: 0,
            })
        }
        other => Err(format!("unknown task version {other}").into()),
    }
}
```

Old records are converted each time they are read and saved in the new layout when next updated. They are not rewritten, so keep every old version in `upgrade` for good. If you change a derived struct, or any type inside it, and forget `version`, opening fails with a clear error. The check covers field names, types, order and serde attributes. It cannot see three things, so raise the version yourself for them:

- a type marked `#[opaque]`
- a field with a serde `with` or `skip` attribute
- anything in a hand-written `Entity`

In a hand-written `Entity`, index functions and links cannot be compared either. Add `.defined_by("v2")` to an `Index` when you change its function, and it is rebuilt. List what `links` returns in `REFERENCES`, as `(field, target collection)`, and a change to that list rebuilds the links.

### Change the data

```rust
fn assign_unowned_tasks(before: &Snapshot, tx: &mut Transaction<'_>) -> Result<()> {
    let tasks = before.collection::<Task>()?;
    for id in tasks.ids(0, None, usize::MAX)? {
        let (version, mut task) = tasks.get_versioned(id)?.ok_or("missing task")?;
        if task.assignee.is_none() {
            task.assignee = Some("triage".into());
            tx.collection::<Task>()?.update(id, version, 0, &task)?;
        }
    }
    Ok(())
}
```

### Remove or rename a collection

```rust
Database::builder()
    .collection::<Ticket>()
    .migration("2027-01-tasks-to-tickets", copy_tasks_to_tickets)
    .retire::<Task>()
```

Data migrations can still read and write `Task`. After they finish, its records are deleted once and the collection disappears from the open database. This fails with `record is still referenced` while a live record in another collection points at one of them, so move those references in the migration. Keep the struct and the `retire` line in the code: older files need them, and history still holds the old records.

Keep every `.migration` and `.retire` line in the code. A build that does not declare a migration that already ran cannot open the file.

### What to expect

- Layout and index changes run first, then data migrations in the order you declared them, then retirements.
- Each data migration runs once per file and commits together with the note that it ran. If it fails, none of its changes are kept and the next open tries again.
- If several processes start together, one runs each migration and the others skip it.
- `before` shows the data as it was when that migration started. It does not include the migration's own writes.
- A new, empty file runs all data migrations too, so they must cope with no data.
- One data migration is one transaction held in memory. Others cannot use the file meanwhile, and give up after 10 seconds. Split very large changes into several migrations.
- Index rebuilds go in steps of 1,000 revisions and resume after an interruption. A new unique index must hold for **past** revisions as well as current data.
- After a layout or index change, other open handles fail with `schema changed by another instance`. Reopen them with the new code.
- After any change, keep publishing to the **same directory**. Published history and reader caches stay valid. The first publication after a layout or index change rebuilds the published indexes, so it takes longer.
- There is no way back to an older layout. Copy the file before a risky change, with every process closed.

`db.migrations()?` lists what ran, when, and at which revision.

### Upgrade when readers run on other machines

Readers and writer do not have to be updated at the same moment. This works for readers opened with `app().connect`, `connect_tls` or `offline`.

1. Update the writer. Readers with the old code stay on the last snapshot they understand and keep answering queries. `peer.update_required()` becomes `true`, and `sync` fails with `published data needs a newer version of this application`.
2. Update the readers, reusing their caches.
3. Only then call `compact_publication` or `collect_unreachable_packs`, because they remove files that old readers may still need.

Updating a reader first also works. It converts older records as it reads them. A query on an index that the writer has not published yet fails with `index … is not in this publication`.

## History

```rust
let versions = db.history(task_id, 0, 25)?;
let then = db.peer(0)?.snapshot_at(versions[0].revision)?;
let original = then.resolve(task_id)?;
```

`db.revision_at_micros(time)?` turns a Unix time in microseconds into a revision. `db.changes_since(revision, limit)?` lists which records each commit changed.

### Forget and shrink

By default, the file keeps all history. If you want to erase old data, do it in two steps:

```rust
db.forget_before(db.peer(0)?.snapshot().revision())?;
let freed = db.shrink()?;
```

`forget_before` removes everything that only older revisions can see. Reads at that revision and later give the same result as before. Reads below it fail with `revision forgotten`. An ID is never used again, even if its record is forgotten.

`shrink` copies the living data to a new file and swaps it in. After that, the forgotten bytes are not in the file. It needs free disk space for the copy, and other handles wait until it is done. Don't call it inside a transaction.

On a large file it can take seconds. If you need to stop it, use `shrink_while` like this:

```rust
let freed = db.shrink_while(|| !is_leaving.load(Ordering::Relaxed))?; // None if it was stopped
```

The closure runs while the database is locked, so don't touch the database inside it.

`db.floor()?` returns the oldest readable revision. `db.free_bytes()?` tells how much space a shrink can give back, but it walks every page.

If you publish the data, publish first and forget after. Otherwise, the publication has to start in a new directory.

## Live updates

```rust
let mut feed = db.subscribe(64, move |view| {
    let page = open_tasks(project).page(view, None, 25)?;
    Ok(page.rows.into_iter().map(|r| (r.id, r.version)).collect())
})?;

while let Some(event) = feed.try_next()? {
    match event {
        Event::Initial { rows, .. } => show(rows),
        Event::Delta { changes, .. } => apply(changes),
        Event::ResyncRequired => feed.resync()?,
    }
}
```

You poll it. Run the loop on each refresh tick, as nothing is pushed to you. Apply the changes in a delta one after another, because each position assumes the previous change was made. The first argument is how many revisions you may fall behind before a resync. Details are in [subscriptions.md](specification/subscriptions.md).

## Read from other machines

One database file is the writer. It publishes to a directory, a server shares that directory, and each reader keeps its own cache.

```rust
let interval = Duration::from_millis(50);
let publisher = db.publish_in_background(&segments, interval)?;
let server = SegmentServer::start(&segments)?;

let remote = app().connect(server.addr(), &cache)?;
let follower = remote.follow(interval)?;
follower.wait_until(revision, Duration::from_secs(5))?;
let view = remote.snapshot();
```

- Keep `publisher`, `server` and `follower` alive. Dropping one stops it.
- A commit reaches readers a moment later. Use `wait_until(revision, timeout)` to read your own write. A timeout does not undo the write.
- A reader downloads only what its queries touch. Offline, it can read what it already has. To keep everything, use `remote.mirror(dir)`. See [mirror.md](specification/mirror.md).
- `SegmentServer::start` has no login or encryption and listens on this machine only. For a network use `start_tls_on(address, dir, credentials)` and `app().connect_tls(addr, cache, credentials)`, with a certificate on both sides. Set the expected server name with `Credentials::expecting_server`.
- Every accepted reader can read **the whole dataset**. There are no per-user permissions.
- Remote writes go through `SegmentServer::writer_on(...)`, where you define the allowed commands, and `remote.submit(request_id, bytes)`.
- Old published data is kept until you call `db.compact_publication(dir, oldest_revision)?`. Snapshots older than that revision stop working.

## Errors

Errors are boxed messages, not an enum.

| Message | Meaning and fix |
|---|---|
| `record version conflict` | Someone changed the record. Read it again and retry |
| `unique index conflict in <collection>` | The unique value is already taken |
| `record is still referenced` | Use a delete plan, or clear the references first |
| `missing relation target` | A reference points at a record that does not exist |
| `unregistered entity type` | Add `.collection::<T>()` to the builder |
| `unknown index` | No such index on that struct, or it is a different kind |
| `cursor belongs to another query or snapshot` | Restart from the first page |
| `fields changed without a new version` | Raise `version` and add `upgrade` |
| `migration required`, `pending migrations` | Open with `open_or_migrate` |
| `schema changed by another instance` | Reopen with the current code |
| `<name> is stored here: register it or retire it` | The file has a collection your builder does not mention |
| `published data needs a newer version of this application` | The writer was upgraded. Update this reader |
| `index <name> is not in this publication`, or `reference <name> …` | The writer has not published this index or reference yet. Update the writer |
| `migration <name> ran on this file but is not declared here` | The file was used by a newer version. Update this application |
| `<collection> <id>: <field> points at missing …` | You added `#[reference]`, but this record's target does not exist. Fix the record with the old code first |
| `incompatible codec for <collection>` | This reader's struct differs from the published one. Update the reader |
| Compile error: `<type>` does not describe its layout | Add `#[derive(Layout)]` to that type, or `#[opaque]` to the field |
| `database busy in another instance` | Another process held the file for over 10 seconds |
| `missing segment` | Offline, and this data was never downloaded |
| `revision forgotten` | The revision is older than the last `forget_before`. Call `sync` and take a new snapshot |
| `publication is older than the forgotten history` | Publish to a new directory |
| `shrink inside a transaction` | Call `shrink` after the transaction |

## Limits

- One record holds at most 1 MiB once encoded, and one index key at most 8 KiB.
- One writer at a time. Every commit is flushed to disk, about 5 ms on the development Mac. Group related writes into one transaction.
- Processes sharing one file slow each other down, reads included. With three writing at once an insert took about 27 ms each. For many readers, publish the data instead.
- No SQL, joins, full-text search or async API.
- The file grows with every change until you forget and shrink.
- The derive macro supports structs with named fields and no generics.
- TLS between two separate machines, and recovery time after a crash on a large file, have not been tested.
