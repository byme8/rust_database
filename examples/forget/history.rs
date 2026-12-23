use rust_database::{Database, Entity, Event, Id, Query, Reader, Result, Snapshot};
use serde::{Deserialize, Serialize};
use std::path::Path;

const DIARY: u64 = 1;
const BULK: u64 = 2;
const BULK_NOTES: usize = 1500;

#[derive(Entity, Serialize, Deserialize)]
#[entity(name = "folders")]
struct Folder {
    #[unique]
    title: String,
}

#[derive(Entity, Serialize, Deserialize)]
#[entity(name = "notes", ascending(by_day = (folder, day)))]
struct Note {
    #[reference]
    folder: Id<Folder>,
    #[index]
    author: String,
    text: String,
    day: i64,
}

mod reindexed {
    use super::*;

    #[derive(Entity, Serialize, Deserialize)]
    #[entity(name = "notes", ascending(by_day = (folder, day)))]
    pub struct Note {
        #[reference]
        pub folder: Id<Folder>,
        #[index]
        pub author: String,
        #[index]
        pub text: String,
        pub day: i64,
    }
}

#[derive(Debug, PartialEq)]
struct Reads {
    diary: Vec<(u64, u64, String)>,
    by_alex: Vec<u64>,
    first_days: Vec<u64>,
    bulk: usize,
    in_folder: usize,
}

fn ids(view: &Snapshot, query: Query<Note>) -> Result<Vec<u64>> {
    let page = query.ids(view, None, 10_000)?;
    Ok(page.rows.into_iter().map(Id::raw).collect())
}

fn read(view: &Snapshot, folder: Id<Folder>) -> Result<Reads> {
    let diary = Query::<Note>::group(DIARY).page(view, None, 25)?;
    Ok(Reads {
        diary: diary
            .rows
            .into_iter()
            .map(|row| (row.id.raw(), row.version, row.value.text))
            .collect(),
        by_alex: ids(view, Query::equal("author", "alex"))?,
        first_days: ids(view, Query::range::<i64>("by_day", (folder,), 0..=9))?,
        bulk: ids(view, Query::group(BULK))?.len(),
        in_folder: ids(view, Query::related("folder", folder))?.len(),
    })
}

fn print_history(db: &Database, id: Id<Note>) -> Result<()> {
    for version in db.history(id, 0, 25)? {
        let state = if version.deleted { "deleted" } else { "stored" };
        println!("  {} {state} at {}", id.raw(), version.revision);
    }
    Ok(())
}

fn write_bulk(db: &Database, folder: Id<Folder>) -> Result<()> {
    let note = |text: &str, day| Note {
        folder,
        author: "sam".into(),
        text: text.into(),
        day,
    };
    let (created, bulk) = db.transaction_with(|tx| {
        let mut notes = tx.collection::<Note>()?;
        (0..BULK_NOTES)
            .map(|_| notes.create(BULK, &note("old", 100)))
            .collect::<Result<Vec<_>>>()
    })?;
    db.transaction(|tx| {
        let mut notes = tx.collection::<Note>()?;
        for id in bulk {
            notes.update(id.raw(), created, BULK, &note("new", 101))?;
        }
        Ok(())
    })?;
    Ok(())
}

pub fn run(dir: &Path) -> Result<()> {
    let path = dir.join("notes.redb");
    let app = || Database::builder().collection::<Folder>();
    let db = app().collection::<Note>().open(&path)?;
    let title = "private".into();
    let folder = db.collection::<Folder>()?.create(0, &Folder { title })?;
    let note = |author: &str, text: &str, day| Note {
        folder,
        author: author.into(),
        text: text.into(),
        day,
    };
    let notes = db.collection::<Note>()?;

    let kept = notes.create(DIARY, &note("alex", "secret", 1))?;
    let peer = db.peer(1 << 20)?;
    let first = peer.snapshot().revision();
    let mut feed = peer.subscribe(64, move |view| {
        let (version, _) = view.versioned(kept)?.ok_or("missing note")?;
        Ok(vec![(kept, version)])
    })?;
    feed.try_next()?;
    let published = dir.join("published");
    db.publish(&published)?;

    let second = notes.update(kept.raw(), first, DIARY, &note("sam", "draft", 2))?;
    notes.update(kept.raw(), second, DIARY, &note("alex", "plain", 3))?;
    write_bulk(&db, folder)?;
    let doomed = notes.create(DIARY, &note("alex", "doomed", 4))?;
    let (version, _) = db
        .peer(0)?
        .snapshot()
        .versioned(doomed)?
        .ok_or("missing note")?;
    let current = notes.delete(doomed, version)?;
    peer.sync()?;

    let before = read(&db.peer(0)?.snapshot(), folder)?;
    println!("before, at {current}: {before:?}");
    print_history(&db, kept)?;
    print_history(&db, doomed)?;

    println!(
        "\nforget_before({current}) = {}",
        db.forget_before(current)?
    );
    let after = read(&db.peer(0)?.snapshot(), folder)?;
    println!("after,  at {current}: {after:?}");
    print_history(&db, kept)?;
    print_history(&db, doomed)?;
    println!("same reads: {}", before == after);
    println!("again = {}", db.forget_before(current)?);
    println!("floor = {}", db.floor()?);

    let below = db.peer(0)?.snapshot_at(first)?;
    println!("\nread at {first}: {:?}", below.fetch(kept).err());
    let future = db.forget_before(current + 1);
    println!("forget_before({}): {:?}", current + 1, future.err());
    let old = db.publish(&published);
    println!("publish to the old directory: {:?}", old.err());
    let fresh = db.publish(dir.join("fresh"))?;
    println!("publish to a new directory: revision {fresh}");
    let lapsed = feed.try_next()? == Some(Event::ResyncRequired);
    println!("subscription asks for a resync: {lapsed}");
    feed.resync()?;
    println!("subscription after it: {:?}", feed.try_next()?);

    let next = notes.create(DIARY, &note("sam", "later", 5))?;
    println!("\ndeleted ID {}, next ID {}", doomed.raw(), next.raw());
    drop((feed, peer, below));
    drop(db);

    println!();
    let db = app()
        .collection::<reindexed::Note>()
        .open_or_migrate(&path, |step| println!("rebuild: {step:?}"))?;
    let view = db.peer(0)?.snapshot();
    for text in ["plain", "later", "secret", "draft", "doomed", "old"] {
        let found = Query::<reindexed::Note>::equal("text", text).page(&view, None, 25)?;
        let rows: Vec<_> = found
            .rows
            .iter()
            .map(|row| (row.id.raw(), row.version, &row.value.text))
            .collect();
        println!("text = {text}: {rows:?}");
    }
    let new = Query::<reindexed::Note>::equal("text", "new").ids(&view, None, 10_000)?;
    println!("text = new: {} records", new.rows.len());
    Ok(())
}
