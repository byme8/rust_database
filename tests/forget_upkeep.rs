#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{
    Builder, Database, Entity, Id, PublishedSnapshot, Query, Reader, Result, Snapshot, Transaction,
};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Entity, Serialize, Deserialize, Debug, PartialEq)]
#[entity(name = "projects")]
struct Project {
    name: String,
}

mod plain {
    use super::*;
    #[derive(Entity, Serialize, Deserialize)]
    #[entity(name = "tasks")]
    pub struct Task {
        pub project: Id<Project>,
    }
}

#[derive(Entity, Serialize, Deserialize, Debug, PartialEq)]
#[entity(name = "tasks")]
struct Task {
    #[reference]
    project: Id<Project>,
}

fn unlinked() -> Builder {
    Database::builder()
        .collection::<Project>()
        .collection::<plain::Task>()
}

fn linked() -> Builder {
    Database::builder()
        .collection::<Project>()
        .collection::<Task>()
}

fn project(name: &str) -> Project {
    Project { name: name.into() }
}

fn forgotten(path: &Path) -> Result<()> {
    let db = unlinked().open(path)?;
    let projects = db.collection::<Project>()?;
    let old = projects.create(0, &project("old"))?;
    let new = projects.create(0, &project("new"))?;
    let tasks = db.collection::<plain::Task>()?;
    let task = tasks.create(0, &plain::Task { project: old })?;
    tasks.update(task.raw(), 3, 0, &plain::Task { project: new })?;
    projects.delete(old, 1)?;
    let head = projects_renamed(&db, new)?;
    db.forget_before(head)?;
    Ok(())
}

fn projects_renamed(db: &Database, id: Id<Project>) -> Result<u64> {
    let view = db.peer(0)?.snapshot();
    let (version, _) = view.versioned(id)?.ok_or("missing project")?;
    db.collection::<Project>()?
        .update(id.raw(), version, 0, &project("renamed"))
}

fn tasks_of(view: &impl Reader, id: u64) -> Result<Vec<u64>> {
    let query = Query::<Task>::related("project", Id::<Project>::new(id));
    let page = query.ids(view, None, 10)?;
    Ok(page.rows.into_iter().map(Id::raw).collect())
}

// TEST_POINT: the rebuild replays survivors, one of which refers to a record written after it.
#[test]
fn index_change_after_a_forget_indexes_the_survivors() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("db");
    forgotten(&path)?;
    let db = linked().open_or_migrate(&path, |_| {})?;
    let view = db.peer(0)?.snapshot();
    assert_eq!(tasks_of(&view, 2)?, [1]);
    assert!(tasks_of(&view, 1)?.is_empty());
    Ok(())
}

fn shout(before: &Snapshot, tx: &mut Transaction<'_>) -> Result<()> {
    let id = Id::<Project>::new(2);
    let (version, found) = before.versioned(id)?.ok_or("missing project")?;
    let name = found.name.to_uppercase();
    tx.collection::<Project>()?
        .update(id.raw(), version, 0, &Project { name })
}

// TEST_POINT: a data migration reads and writes survivors older than the floor.
#[test]
fn data_migration_runs_after_a_forget() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("db");
    forgotten(&path)?;
    let db = unlinked()
        .migration("shout", shout)
        .open_or_migrate(&path, |_| {})?;
    let view = db.peer(0)?.snapshot();
    assert_eq!(view.resolve(Id::new(2))?, Some(project("RENAMED")));
    Ok(())
}

// TEST_POINT: retiring deletes every survivor of a collection whose history was cut.
#[test]
fn a_collection_is_retired_after_a_forget() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("db");
    forgotten(&path)?;
    let db = Database::builder()
        .collection::<Project>()
        .retire::<plain::Task>()
        .open_or_migrate(&path, |_| {})?;
    let view = db.peer(0)?.snapshot();
    assert!(db.collection::<plain::Task>().is_err());
    assert!(view.resolve(Id::<Project>::new(2))?.is_some());
    let names: Vec<_> = db.migrations()?.into_iter().map(|m| m.name).collect();
    assert_eq!(names, ["retire:tasks"]);
    Ok(())
}

// TEST_POINT: a first publication walks a change log that has gaps below the floor.
#[test]
fn a_forgotten_file_publishes_to_a_new_directory() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("db");
    forgotten(&path)?;
    let db = unlinked().open(&path)?;
    let directory = files.0.join("published");
    let revision = db.publish(&directory)?;
    let view = PublishedSnapshot::open_local(&directory, 0)?;
    assert_eq!(view.revision(), revision);
    assert_eq!(view.resolve(Id::<Project>::new(1))?, None);
    assert_eq!(
        view.resolve(Id::<Project>::new(2))?,
        Some(project("renamed"))
    );
    let task = view.resolve(Id::<plain::Task>::new(1))?;
    assert_eq!(task.ok_or("missing task")?.project, Id::new(2));
    Ok(())
}
