# Using the database from Rust

Start with the [implemented collection API](collections.md) for a runnable example. The examples below show the longer-term design.

These examples specify the proposed public API. They follow one task board across a desktop app and an API service. For the implemented numeric record and group API, see the [peer tests](../tests/peer.rs). The separate Store prototype covers byte-record replication. Names and signatures below are open for review.

## Define the model once

```rust
#[derive(Entity)]
struct User {
    #[id]
    id: Id<User>,
    #[unique]
    email: String,
}

#[derive(Entity)]
struct Project {
    #[id]
    id: Id<Project>,
    name: String,
    #[relation(on_delete = restrict)]
    owner: Ref<User>,
}

#[derive(Entity)]
#[index(project, completed, due, id)]
struct Task {
    #[id]
    id: Id<Task>,
    title: String,
    #[relation(on_delete = restrict)]
    project: Ref<Project>,
    #[relation(on_delete = set_null)]
    assignee: Option<Ref<User>>,
    completed: bool,
    due: i64,
}

let schema = schema![User, Project, Task];
```

A reference is a typed ID. Reading a task does not fetch its project. Each declared relation maintains a reverse index. The composite key supports stable ordering even when tasks share a due date.

## Open a local app or connect a peer

```rust
let db = Database::builder(schema.clone())
    .cache_bytes(32 * 1024 * 1024)
    .standalone("board.db")?;
```

For a trusted desktop or API process using shared storage, replace the opening call. The endpoint supplies the database identity, manifest location and commit stream.

```rust
let db = Database::builder(schema)
    .cache_bytes(32 * 1024 * 1024)
    .disk_cache("board.cache")
    .coverage(Coverage::OnDemand)
    .connect(endpoint, credentials).await?;
```

Choose Coverage::FullMirror and await db.wait_for_coverage(revision) before promising offline access to every record at that revision. Local reads are synchronous and may block on a cold miss. Run them on a worker thread in a UI or async server.

## Create related records in one commit

```rust
let created = db.transact(|tx| {
    let owner = tx.create(NewUser { email: "alex@example.org".into() })?;
    let board = tx.create(NewProject { name: "Release".into(), owner: owner.into() })?;
    let task = tx.create(NewTask {
        title: "Publish notes".into(), project: board.into(),
        assignee: Some(owner.into()), completed: false, due: 1_800_000_000,
    })?;
    Ok((owner, board, task))
}).await?;
let (owner, board, task_id) = created.ids;

db.wait_until_applied(created.revision, Duration::from_secs(5)).await?;
```

The proposed API above uses transaction-local references. The implemented [transaction_with API](collections.md#database-assigned-identities) assigns typed IDs inside the closure and returns its result after commit. The writer validates it as a unit. A duplicate email rejects all three inserts. A wait timeout means the peer has not confirmed visibility yet. Do not submit a new insert because of that timeout.

## Follow relationships in a consistent view

```rust
let view = db.snapshot()?;
let task = view.get(task_id)?;
let project = view.get(task.project)?;
let user = view.get(project.owner)?;
let assigned = view.related(Task::assignee, user.id)?.page(25)?;
let by_email = view.find_unique(User::email, "alex@example.org")?;
assert_eq!(by_email.unwrap().id, user.id);
```

For the implemented exact-match API see [named field indexes](collections.md#named-field-indexes). The following describes the proposed interface.

get returns a versioned record or NotFound. find_unique returns an optional record. Both propagate storage errors. A missing segment never means an empty relationship.

## Share one screen query with the API service

```rust
fn open_tasks(board: Id<Project>) -> Query<Task> {
    Task::query()
        .filter(Task::project.eq(board))
        .filter(Task::completed.eq(false))
        .order_by((Task::due.asc(), Task::id.asc()))
}

fn first_page(db: &Database, board: Id<Project>) -> Result<Page<Task>> {
    let view = db.snapshot()?;
    view.run(open_tasks(board)).page(25)
}
```

The desktop screen calls first_page directly on its worker. An API handler authorizes the caller for the board before invoking the same function on its local peer. For stable pagination, keep one view for the bounded lifetime of the interaction.

```rust
let view = db.snapshot()?;
let first = view.run(open_tasks(board)).page(25)?;
if let Some(cursor) = first.next {
    let second = view.run(open_tasks(board)).after(cursor).page(25)?;
    render(second.items);
}
let ids = view.run(open_tasks(board)).ids().page(25)?;
```

IDs come from the index alone. Reject a cursor used with a different view or query.

## Move a task and inspect its history

```rust
let before = db.snapshot()?;
let old = before.get(task_id)?;
let moved = db.transact(|tx| {
    tx.update(task_id, old.version(), |task| {
        task.project = destination.into();
    })
}).await?;

db.wait_until_applied(moved.revision, Duration::from_secs(5)).await?;
let after = db.snapshot()?;
assert_eq!(before.get(task_id)?.project.id(), board);
assert_eq!(after.get(task_id)?.project.id(), destination);
let original = after.get_at(task_id, created.revision)?;
assert_eq!(original.project.id(), board);
```

The destination must already exist. The update closure edits a local copy and sends a conditional mutation. A concurrent edit returns Conflict. Reload and let the user resolve it. A successful move updates both project lists at one revision. get_at seeks one entity's history even after the original snapshot has been dropped.

## Keep a screen live

```rust
let mut feed = db.subscribe(open_tasks(board).limit(25)).await?;
while let Some(event) = feed.next().await {
    match event? {
        Event::Initial { rows, revision } => screen.replace(rows, revision),
        Event::Delta { changes, revision } => screen.apply(changes, revision),
        Event::ResyncRequired => feed = db.subscribe(open_tasks(board).limit(25)).await?,
    }
}
```

Registration and the initial view share a revision boundary. No commit can fall between them. Deltas include row positions so the screen can reorder tasks. Completing the first task removes it and promotes the previous 26th task in the same update.

## Handle a disconnected peer

```rust
match first_page(&db, board) {
    Ok(page) => screen.show(page),
    Err(Error::MissingSegment { .. }) => screen.show_offline_placeholder(),
    Err(error) => return Err(error),
}
```

A disconnected peer can serve covered reads at its last applied revision. A write known to be unsent fails with Offline. If the response was lost after submission, recover the outcome using the original request ID. After reconnecting, the peer resumes the commit stream and refreshes subscriptions.
