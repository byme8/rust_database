# Original API proposal

The proposal in this file has been replaced by the implemented API. Use the [library guide](../README.md) and its runnable [example](../examples/guide.rs). This page records where the result differs from the proposal, so that older references still make sense.

| Proposed | Implemented |
|---|---|
| `schema![User, Project, Task]` | `Database::builder().collection::<User>()…` |
| `#[id] id: Id<User>` inside the struct | The ID is kept outside the record and returned by `create` |
| `Ref<User>` with `#[relation]` | `Id<User>` with `#[reference]` |
| `on_delete = restrict / set_null` on the field | Restrict always. Cascade and set-null are chosen per call with [`delete_plan`](deletion-policies.md) |
| `#[index(project, completed, due, id)]` | `ascending(by_due = (project, done, due))`. Ties are ordered by ID |
| `.standalone(path)` | `.open_or_migrate(path, progress)` |
| `.connect(endpoint, credentials).await` | `.connect(addr, cache)` or `.connect_tls(addr, cache, credentials)` |
| `Coverage::FullMirror` | [`RemotePeer::mirror`](mirror.md), called explicitly |
| `db.transact(…).await` with `NewUser` types | `db.transaction_with(…)` with the entity itself |
| `Task::query().filter(…).order_by(…)` | `Query::range("by_due", (project, false), ..)`, which names its index |
| `view.related(Task::assignee, user)` | `Query::related("assignee", user)` |
| `view.get_at(id, revision)` | `view.snapshot_at(revision)?.resolve(id)` |
| `db.wait_until_applied(revision, timeout)` | `follower.wait_until(revision, timeout)` |
| `db.subscribe(query).await` with pushed events | [`db.subscribe(limit, projection)`](subscriptions.md), which the application polls |
| Request ID on every remote write | [`transaction_once` and `submit`](requests.md) |
| `Error::MissingSegment`, `Error::Conflict` | Boxed messages, listed in the [guide](../README.md#errors) |

Two choices still differ from the proposal and are open: the API is synchronous, and errors are not a typed enum.
