use rust_database::{
    Builder, Database, Entity, Event, Id, MigrationProgress, PublishedSnapshot, Query, Reader,
    Result, SegmentServer, Snapshot, Transaction, decode_previous,
};
use serde::{Deserialize, Serialize};
use std::{path::Path, time::Duration};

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

mod v1 {
    use super::*;

    #[derive(Entity, Serialize, Deserialize)]
    #[entity(name = "tasks")]
    pub struct Task {
        pub title: String,
        #[reference]
        pub project: Id<Project>,
        pub done: bool,
    }
}

fn upgrade_task(version: u32, body: &[u8]) -> Result<Task> {
    match version {
        1 => {
            let old: v1::Task = decode_previous(body)?;
            Ok(Task {
                title: old.title,
                project: old.project,
                blocked_by: None,
                assignee: None,
                done: old.done,
                due: 0,
            })
        }
        other => Err(format!("unknown task version {other}").into()),
    }
}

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

fn app() -> Builder {
    Database::builder()
        .cache_bytes(32 * 1024 * 1024)
        .collection::<Project>()
        .collection::<Task>()
        .migration("2026-12-assign-unowned-tasks", assign_unowned_tasks)
}

fn open(path: &Path) -> Result<Database> {
    app().open_or_migrate(path, |step| match step {
        MigrationProgress::Schema { revision, latest } => {
            println!("indexing {revision}/{latest}")
        }
        MigrationProgress::Data { name, .. } => println!("running {name}"),
        MigrationProgress::Retire { collection } => println!("retiring {collection}"),
    })
}

fn open_tasks(project: Id<Project>) -> Query<Task> {
    Query::range::<i64>("by_due", (project, false), ..)
}

fn create_project(db: &Database, slug: &str, titles: &[&str]) -> Result<Id<Project>> {
    let (_revision, project) = db.transaction_with(|tx| {
        let project = tx
            .collection::<Project>()?
            .create(0, &Project { slug: slug.into() })?;
        for (day, title) in titles.iter().enumerate() {
            let task = Task {
                title: (*title).into(),
                project,
                blocked_by: None,
                assignee: Some("alex".into()),
                done: false,
                due: day as i64,
            };
            tx.collection::<Task>()?.create(0, &task)?;
        }
        Ok(project)
    })?;
    Ok(project)
}

fn move_task(db: &Database, id: Id<Task>, project: Id<Project>) -> Result<u64> {
    let view = db.peer(0)?.snapshot();
    let (version, mut task) = view.versioned(id)?.ok_or("no such task")?;
    task.project = project;
    db.collection::<Task>()?.update(id.raw(), version, 0, &task)
}

fn print_all(view: &impl Reader, project: Id<Project>) -> Result<usize> {
    let query = open_tasks(project);
    let (mut cursor, mut count) = (None, 0);
    loop {
        let page = query.page(view, cursor, 25)?;
        for row in &page.rows {
            println!("  {:?} v{} {}", row.id, row.version, row.value.title);
        }
        count += page.rows.len();
        cursor = page.next;
        if cursor.is_none() {
            return Ok(count);
        }
    }
}

fn delete_project(db: &Database, id: Id<Project>) -> Result<u64> {
    let view = db.peer(0)?.snapshot();
    let (version, _) = view.versioned(id)?.ok_or("no such project")?;
    db.delete_plan()
        .cascade::<Task, Project>("project")
        .set_null::<Task, Task>("blocked_by", |task| &mut task.blocked_by)
        .delete(id, version)
}

fn main() -> Result<()> {
    let dir = std::env::temp_dir().join(format!("guide-{}", std::process::id()));
    std::fs::create_dir(&dir)?;
    let outcome = run(&dir);
    std::fs::remove_dir_all(&dir)?;
    outcome
}

fn run(dir: &Path) -> Result<()> {
    let path = dir.join("app.redb");
    {
        let old = Database::builder()
            .collection::<Project>()
            .collection::<v1::Task>()
            .open(&path)?;
        let project = old
            .collection::<Project>()?
            .create(0, &Project { slug: "old".into() })?;
        let task = v1::Task {
            title: "written by v1".into(),
            project,
            done: false,
        };
        old.collection::<v1::Task>()?.create(0, &task)?;
    }

    let db = open(&path)?;
    println!("applied {:?}", db.migrations()?);
    let release = create_project(&db, "release", &["test", "sign", "ship"])?;
    let backlog = create_project(&db, "backlog", &[])?;
    let peer = db.peer(16 * 1024 * 1024)?;
    let before = peer.snapshot();

    let first = open_tasks(release).page(&before, None, 1)?.rows.remove(0);
    move_task(&db, first.id, backlog)?;
    let stale = db
        .collection::<Task>()?
        .update(first.id.raw(), first.version, 0, &first.value);
    assert_eq!(stale.unwrap_err().to_string(), "record version conflict");

    peer.sync()?;
    let after = peer.snapshot();
    assert_eq!(print_all(&before, release)?, 3);
    assert_eq!(print_all(&after, release)?, 2);

    let found = Query::<Project>::equal("slug", "release").page(&after, None, 1)?;
    assert_eq!(found.rows[0].id, release);
    let mine = Query::<Task>::equal("assignee", Some("alex"))
        .filter(|task| task.title.starts_with('s'))
        .page(&after, None, 25)?;
    assert_eq!(mine.rows.len(), 2);
    let in_backlog = Query::<Task>::related("project", backlog).ids(&after, None, 25)?;
    assert_eq!(in_backlog.rows, [first.id]);
    let triage = Query::<Task>::equal("assignee", Some("triage")).ids(&after, None, 25)?;
    assert_eq!(triage.rows.len(), 1);

    let mut feed = db.subscribe(64, move |view| {
        let page = open_tasks(backlog).page(view, None, 25)?;
        Ok(page.rows.into_iter().map(|r| (r.id, r.version)).collect())
    })?;
    assert!(matches!(feed.try_next()?, Some(Event::Initial { .. })));
    move_task(&db, first.id, release)?;
    assert!(matches!(feed.try_next()?, Some(Event::Delta { .. })));

    let segments = dir.join("published");
    db.publish(&segments)?;
    let local = PublishedSnapshot::open_local(&segments, 16 * 1024 * 1024)?;
    assert_eq!(print_all(&local, release)?, 3);

    let interval = Duration::from_millis(50);
    let _publisher = db.publish_in_background(&segments, interval)?;
    let server = SegmentServer::start(&segments)?;
    let remote = app().connect(server.addr(), dir.join("cache"))?;
    let follower = remote.follow(interval)?;

    let versions = db.history(first.id, 0, 25)?;
    let original = db.peer(0)?.snapshot_at(versions[0].revision)?;
    assert_eq!(original.resolve(first.id)?.unwrap().project, release);

    let (version, _) = after.versioned(release)?.ok_or("no such project")?;
    let refused = db.collection::<Project>()?.delete(release, version);
    assert_eq!(
        refused.unwrap_err().to_string(),
        "record is still referenced"
    );
    let revision = delete_project(&db, release)?;
    follower.wait_until(revision, Duration::from_secs(5))?;
    assert_eq!(print_all(&remote.snapshot(), release)?, 0);
    println!("guide ok");
    Ok(())
}
