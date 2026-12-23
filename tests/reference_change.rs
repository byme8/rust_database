#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{
    Builder, Database, Entity, Id, MigrationProgress, PublishedSnapshot, Query, Reader, Result,
    decode_previous,
};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Entity, Serialize, Deserialize, Debug, Clone)]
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

#[derive(Entity, Serialize, Deserialize, Debug, Clone)]
#[entity(name = "tasks")]
struct Task {
    #[reference]
    project: Id<Project>,
}

mod optional {
    use super::*;
    #[derive(Entity, Serialize, Deserialize)]
    #[entity(name = "tasks")]
    pub struct Task {
        #[reference]
        pub project: Option<Id<Project>>,
    }
}

mod required {
    use super::*;
    #[derive(Entity, Serialize, Deserialize)]
    #[entity(name = "tasks", version = 2, upgrade = in_first_project)]
    pub struct Task {
        #[reference]
        pub project: Id<Project>,
    }

    fn in_first_project(_: u32, body: &[u8]) -> Result<Task> {
        let old: optional::Task = decode_previous(body)?;
        let project = old.project.unwrap_or(Id::new(1));
        Ok(Task { project })
    }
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

fn move_to(db: &Database, id: u64, project: Id<Project>) -> Result<u64> {
    let view = db.peer(0)?.snapshot();
    let (version, mut task) = view
        .versioned(Id::<plain::Task>::new(id))?
        .ok_or("missing task")?;
    task.project = project;
    db.collection::<plain::Task>()?
        .update(id, version, 0, &task)
}

fn tasks_of(view: &impl Reader, project: Id<Project>) -> Result<Vec<u64>> {
    let query = Query::<Task>::related("project", project);
    let page = query.ids(view, None, 10)?;
    Ok(page.rows.into_iter().map(Id::raw).collect())
}

fn delete(db: &Database, project: Id<Project>) -> std::result::Result<u64, String> {
    let view = db.peer(0).map_err(|e| e.to_string())?.snapshot();
    let found = view.versioned(project).map_err(|e| e.to_string())?;
    let (version, _) = found.ok_or("missing project")?;
    let projects = db.collection::<Project>().map_err(|e| e.to_string())?;
    projects.delete(project, version).map_err(|e| e.to_string())
}

fn fill(path: &Path) -> Result<[Id<Project>; 3]> {
    let db = unlinked().open(path)?;
    let mut projects = [Id::new(0); 3];
    for (slot, name) in projects.iter_mut().zip(["kept", "removed", "other"]) {
        let name = name.into();
        *slot = db.collection::<Project>()?.create(0, &Project { name })?;
    }
    for project in [projects[0], projects[1], projects[0]] {
        db.collection::<plain::Task>()?
            .create(0, &plain::Task { project })?;
    }
    Ok(projects)
}

#[test]
fn adding_a_reference_links_the_records_already_stored() -> Result<()> {
    let files = Fixture::new()?;
    let (path, segments) = (files.0.join("db"), files.0.join("segments"));
    let [kept, removed, other] = fill(&path)?;
    {
        let db = unlinked().open(&path)?;
        db.publish(&segments)?;
        assert_eq!(move_to(&db, 2, other)?, 7);
        delete(&db, removed)?;
    }
    let old_publication = PublishedSnapshot::open_local(&segments, 0)?;
    assert!(linked().open(&path).is_err());
    assert!(!linked().migrate_indexes(&path, 5)?);
    {
        let db = unlinked().open(&path)?;
        assert_eq!(move_to(&db, 3, other)?, 9);
    }
    let mut steps = Vec::new();
    let db = linked().open_or_migrate(&path, |step| steps.push(step))?;
    let done = MigrationProgress::Schema {
        revision: 9,
        latest: 9,
    };
    assert_eq!(steps, [done]);

    let peer = db.peer(0)?;
    let at = |revision, project| tasks_of(&peer.snapshot_at(revision)?, project);
    assert_eq!(at(6, kept)?, [1, 3]);
    assert_eq!(at(6, removed)?, [2]);
    assert_eq!(at(7, removed)?, []);
    assert_eq!(at(9, kept)?, [1]);
    assert_eq!(at(9, other)?, [2, 3]);
    assert_eq!(delete(&db, kept), Err("record is still referenced".into()));

    let error = tasks_of(&old_publication, kept).unwrap_err();
    let expected = "reference project is not in this publication";
    assert_eq!(error.to_string(), expected);
    db.publish(&segments)?;
    let published = PublishedSnapshot::open_local(&segments, 0)?;
    assert_eq!(tasks_of(&published, kept)?, [1]);
    assert_eq!(tasks_of(&published, other)?, [2, 3]);
    Ok(())
}

#[test]
fn removing_a_reference_releases_its_targets() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("db");
    let [kept, ..] = fill(&path)?;
    {
        let db = linked().open_or_migrate(&path, |_| {})?;
        assert!(delete(&db, kept).is_err());
    }
    let db = unlinked().open_or_migrate(&path, |_| {})?;
    delete(&db, kept)?;
    Ok(())
}

#[test]
fn a_reference_filled_by_an_upgrade_is_linked() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("db");
    {
        let db = Database::builder()
            .collection::<Project>()
            .collection::<optional::Task>()
            .open(&path)?;
        let name = "first".into();
        db.collection::<Project>()?.create(0, &Project { name })?;
        db.collection::<optional::Task>()?
            .create(0, &optional::Task { project: None })?;
    }
    let db = Database::builder()
        .collection::<Project>()
        .collection::<required::Task>()
        .open_or_migrate(&path, |_| {})?;
    let first = Id::<Project>::new(1);
    let related = Query::<required::Task>::related("project", first);
    let page = related.ids(&db.peer(0)?.snapshot(), None, 10)?;
    assert_eq!(page.rows, [Id::new(1)]);
    assert_eq!(delete(&db, first), Err("record is still referenced".into()));
    Ok(())
}

#[test]
fn a_reference_to_a_missing_record_is_refused_without_changes() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("db");
    let [kept, removed, _] = fill(&path)?;
    delete(&unlinked().open(&path)?, removed)?;
    let error = linked().open_or_migrate(&path, |_| {});
    let error = error.err().ok_or("linked a missing record")?;
    let expected = format!(
        "tasks 2: project points at missing projects record {}",
        removed.raw()
    );
    assert_eq!(error.to_string(), expected);
    move_to(&unlinked().open(&path)?, 2, kept)?;
    let db = linked().open_or_migrate(&path, |_| {})?;
    assert_eq!(tasks_of(&db.peer(0)?.snapshot(), kept)?, [1, 2, 3]);
    Ok(())
}
