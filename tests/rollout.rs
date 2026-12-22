#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{
    Builder, Database, Entity, Id, PublishedSnapshot, Query, Reader, RemotePeer, Result,
    SegmentServer, decode_previous,
};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const NEWER: &str = "published data needs a newer version of this application";
const WAIT: Duration = Duration::from_secs(10);

mod v1 {
    use super::*;
    #[derive(Entity, Serialize, Deserialize, Debug, Clone, PartialEq)]
    #[entity(name = "tasks")]
    pub struct Task {
        pub title: String,
    }
}

mod v2 {
    use super::*;
    #[derive(Entity, Serialize, Deserialize, Debug, Clone, PartialEq)]
    #[entity(name = "tasks", version = 2, upgrade = super::upgrade)]
    pub struct Task {
        pub title: String,
        #[index]
        pub owner: String,
    }
}

mod v2_more_indexes {
    use super::*;
    #[derive(Entity, Serialize, Deserialize, Debug, Clone, PartialEq)]
    #[entity(name = "tasks", version = 2)]
    pub struct Task {
        #[index]
        pub title: String,
        #[index]
        pub owner: String,
    }
}

fn upgrade(_: u32, body: &[u8]) -> Result<v2::Task> {
    let old: v1::Task = decode_previous(body)?;
    Ok(task(&old.title, "nobody"))
}

fn task(title: &str, owner: &str) -> v2::Task {
    v2::Task {
        title: title.into(),
        owner: owner.into(),
    }
}

fn app<T: Entity>() -> Builder {
    Database::builder().collection::<T>()
}

struct Site {
    files: Fixture,
    server: SegmentServer,
}

impl Site {
    fn new() -> Result<Self> {
        let files = Fixture::new()?;
        let segments = files.0.join("segments");
        let db = app::<v1::Task>().open(files.0.join("db"))?;
        for title in ["a", "b", "c"] {
            let title = title.into();
            db.collection::<v1::Task>()?
                .create(0, &v1::Task { title })?;
            db.publish(&segments)?;
        }
        let server = SegmentServer::start(&segments)?;
        Ok(Self { files, server })
    }

    fn path(&self, name: &str) -> PathBuf {
        self.files.0.join(name)
    }

    fn reader<T: Entity>(&self, cache: &str) -> Result<RemotePeer> {
        app::<T>().connect(self.server.addr(), self.path(cache))
    }

    fn upgrade_writer(&self) -> Result<Database> {
        app::<v2::Task>().open_or_migrate(self.path("db"), |_| {})
    }
}

fn owned_by(view: &impl Reader, owner: &str) -> Result<Vec<u64>> {
    let page = Query::<v2::Task>::equal("owner", owner).ids(view, None, 10)?;
    Ok(page.rows.into_iter().map(Id::raw).collect())
}

fn records<T: Entity>(view: &impl Reader) -> Result<Vec<(u64, u64, T)>> {
    let rows = Query::<T>::group(0).page(view, None, 100)?.rows;
    Ok(rows
        .into_iter()
        .map(|row| (row.id.raw(), row.version, row.value))
        .collect())
}

#[test]
fn an_old_reader_keeps_its_last_snapshot_until_it_is_updated() -> Result<()> {
    let site = Site::new()?;
    let old = site.reader::<v1::Task>("cache")?;
    let before = records::<v1::Task>(&old.snapshot())?;
    assert_eq!(before.len(), 3);
    let db = site.upgrade_writer()?;
    db.collection::<v2::Task>()?.create(0, &task("d", "kim"))?;
    db.publish(site.path("segments"))?;

    assert!(!old.update_required());
    assert_eq!(old.sync().unwrap_err().to_string(), NEWER);
    assert!(old.update_required());
    assert_eq!(old.snapshot().revision(), 3);
    assert_eq!(records::<v1::Task>(&old.snapshot())?, before);
    drop(old);
    let offline = app::<v1::Task>().offline(site.path("cache"))?;
    assert_eq!(records::<v1::Task>(&offline.snapshot())?, before);
    drop(offline);
    let late = site.reader::<v1::Task>("late cache");
    assert_eq!(late.err().ok_or("read new data")?.to_string(), NEWER);

    let updated = site.reader::<v2::Task>("cache")?;
    assert!(!updated.update_required());
    let view = updated.snapshot();
    assert_eq!(owned_by(&view, "nobody")?, [1, 2, 3]);
    assert_eq!(owned_by(&view, "kim")?, [4]);
    Ok(())
}

#[test]
fn an_updated_reader_works_before_the_writer_is_updated() -> Result<()> {
    let site = Site::new()?;
    let reader = site.reader::<v2::Task>("cache")?;
    let expected = [(1, "a"), (2, "b"), (3, "c")].map(|(n, t)| (n, n, task(t, "nobody")));
    assert_eq!(records::<v2::Task>(&reader.snapshot())?, expected);
    let error = owned_by(&reader.snapshot(), "nobody").unwrap_err();
    let missing = "index owner is not in this publication";
    assert_eq!(error.to_string(), missing);

    site.upgrade_writer()?.publish(site.path("segments"))?;
    reader.sync()?;
    assert_eq!(owned_by(&reader.snapshot(), "nobody")?, [1, 2, 3]);
    Ok(())
}

fn same_history(
    db: &Database,
    from: u64,
    at: impl Fn(u64) -> Result<PublishedSnapshot>,
) -> Result<()> {
    let peer = db.peer(0)?;
    let latest = peer.snapshot().revision();
    assert!(from < latest);
    for revision in from..=latest {
        let (local, published) = (peer.snapshot_at(revision)?, at(revision)?);
        let expected = records::<v2::Task>(&local)?;
        assert_eq!(records::<v2::Task>(&published)?, expected);
        if revision > 3 {
            for owner in ["nobody", "kim", "lee"] {
                assert_eq!(owned_by(&published, owner)?, owned_by(&local, owner)?);
            }
        }
    }
    Ok(())
}

fn change(db: &Database) -> Result<()> {
    let tasks = db.collection::<v2::Task>()?;
    tasks.create(0, &task("d", "kim"))?;
    tasks.update(1, 1, 0, &task("a", "lee"))?;
    tasks.delete(Id::new(2), 2)?;
    tasks.create(0, &task("e", "lee"))?;
    tasks.update(4, 4, 0, &task("d", "lee"))?;
    Ok(())
}

#[test]
fn published_history_matches_the_writer_across_an_upgrade() -> Result<()> {
    let site = Site::new()?;
    let segments = site.path("segments");
    let reader = site.reader::<v2::Task>("cache")?;
    let db = site.upgrade_writer()?;
    db.publish(&segments)?;
    change(&db)?;
    db.publish(&segments)?;
    reader.sync()?;
    same_history(&db, 1, |revision| reader.snapshot_at(revision))?;

    let mirror = site.path("mirror");
    reader.mirror(&mirror)?;
    let mirrored = PublishedSnapshot::open_local(&mirror, 0)?;
    same_history(&db, 1, |revision| mirrored.snapshot_at(revision))?;

    db.compact_publication(&segments, 5)?;
    let compacted = PublishedSnapshot::open_local(&segments, 0)?;
    same_history(&db, 5, |revision| compacted.snapshot_at(revision))?;
    assert!(compacted.snapshot_at(3).is_err());
    Ok(())
}

fn wait_for(mut ready: impl FnMut() -> bool) -> Result<()> {
    let deadline = Instant::now() + WAIT;
    while !ready() {
        if Instant::now() > deadline {
            return Err("timed out".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

fn publish_with_title_index(path: &Path, segments: &Path) -> Result<u64> {
    let db = app::<v2_more_indexes::Task>().open_or_migrate(path, |_| {})?;
    db.publish(segments)
}

#[test]
fn a_new_index_reaches_a_connected_reader_without_a_new_commit() -> Result<()> {
    let files = Fixture::new()?;
    let (path, segments) = (files.0.join("db"), files.0.join("segments"));
    {
        let db = app::<v2::Task>().open(&path)?;
        db.collection::<v2::Task>()?.create(0, &task("a", "kim"))?;
        db.publish(&segments)?;
    }
    let server = SegmentServer::start(&segments)?;
    let reader = app::<v2_more_indexes::Task>().connect(server.addr(), files.0.join("cache"))?;
    let _follower = reader.follow(Duration::from_millis(20))?;
    let find = || {
        let query = Query::<v2_more_indexes::Task>::equal("title", "a");
        query.ids(&reader.snapshot(), None, 10)
    };
    assert!(find().is_err());
    assert_eq!(publish_with_title_index(&path, &segments)?, 1);
    wait_for(|| find().is_ok_and(|page| page.rows == [Id::new(1)]))
}
