#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{
    Builder, Database, Entity, Id, MigrationProgress, Query, Result, Snapshot, Transaction,
};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Entity, Serialize, Deserialize, Debug, Clone, PartialEq)]
#[entity(name = "tasks")]
struct Task {
    title: String,
}

#[derive(Entity, Serialize, Deserialize, Debug, Clone, PartialEq)]
#[entity(name = "tickets")]
struct Ticket {
    #[unique]
    title: String,
}

#[derive(Entity, Serialize, Deserialize, Debug, Clone, PartialEq)]
#[entity(name = "notes")]
struct Note {
    #[reference]
    task: Option<Id<Task>>,
}

fn old() -> Builder {
    Database::builder()
        .collection::<Task>()
        .collection::<Note>()
}

fn new() -> Builder {
    Database::builder()
        .collection::<Note>()
        .collection::<Ticket>()
        .migration("tasks-to-tickets", copy)
        .retire::<Task>()
}

fn copy(before: &Snapshot, tx: &mut Transaction<'_>) -> Result<()> {
    let tasks = before.collection::<Task>()?;
    for id in tasks.ids(0, None, usize::MAX)? {
        let title = tasks.get(id)?.ok_or("missing task")?.title;
        tx.collection::<Ticket>()?
            .insert(id, 0, &Ticket { title })?;
    }
    Ok(())
}

fn fill(path: &Path, linked: bool) -> Result<u64> {
    let db = old().open(path)?;
    for title in ["a", "b", "c"] {
        let title = title.into();
        db.collection::<Task>()?.create(0, &Task { title })?;
    }
    db.collection::<Task>()?.delete(Id::new(2), 2)?;
    let task = linked.then(|| Id::new(3));
    db.collection::<Note>()?.create(0, &Note { task })?;
    Ok(db.peer(0)?.snapshot().revision())
}

#[test]
fn a_renamed_collection_keeps_its_data_and_its_history() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("db");
    let copied_from = fill(&path, false)?;
    let mut steps = Vec::new();
    let db = new().open_or_migrate(&path, |step| steps.push(step))?;
    let retired = MigrationProgress::Retire {
        collection: "tasks",
    };
    assert_eq!(steps.pop(), Some(retired));
    let view = db.peer(0)?.snapshot();
    let tickets = Query::<Ticket>::group(0).page(&view, None, 10)?;
    let titles: Vec<_> = tickets
        .rows
        .iter()
        .map(|r| r.value.title.as_str())
        .collect();
    assert_eq!(titles, ["a", "c"]);
    assert!(view.collection::<Task>().is_err());
    assert!(db.collection::<Task>().is_err());
    drop((view, db));

    let db = new().open_or_migrate(&path, |step| panic!("ran again: {step:?}"))?;
    drop(db);
    let db = Database::builder()
        .collection::<Note>()
        .collection::<Ticket>()
        .collection::<Task>()
        .open(&path)?;
    let peer = db.peer(0)?;
    let tasks = |view: &Snapshot| view.collection::<Task>()?.ids(0, None, 10);
    assert_eq!(tasks(&peer.snapshot())?, []);
    assert_eq!(tasks(&peer.snapshot_at(copied_from)?)?, [1, 3]);
    Ok(())
}

#[test]
fn a_referenced_collection_is_not_retired() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("db");
    fill(&path, true)?;
    let error = new().open_or_migrate(&path, |_| {});
    let error = error.err().ok_or("retired a referenced record")?;
    assert_eq!(
        error.to_string(),
        "retiring tasks: record is still referenced"
    );
    let db = Database::builder()
        .collection::<Note>()
        .collection::<Ticket>()
        .collection::<Task>()
        .open(&path)?;
    let view = db.peer(0)?.snapshot();
    assert_eq!(view.collection::<Task>()?.ids(0, None, 10)?, [1, 3]);
    let related = Query::<Note>::related("task", Id::<Task>::new(3));
    assert_eq!(related.ids(&view, None, 10)?.rows, [Id::new(1)]);
    let applied: Vec<_> = db.migrations()?.into_iter().map(|m| m.name).collect();
    assert_eq!(applied, ["tasks-to-tickets"]);
    Ok(())
}

#[test]
fn a_stored_collection_cannot_be_left_out() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("db");
    fill(&path, false)?;
    let error = Database::builder()
        .collection::<Note>()
        .open_or_migrate(&path, |_| {});
    let error = error.err().ok_or("opened without a stored collection")?;
    assert_eq!(
        error.to_string(),
        "tasks is stored here: register it or retire it"
    );
    old().open(&path)?;
    Ok(())
}
