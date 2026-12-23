use rust_database::{Database, Entity, Id, Query, Reader, Result, Snapshot};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

const SINGLE: u64 = 1;
const CROWD: u64 = 2;
const NEIGHBOURS: u64 = 3;
const CROWD_SIZE: usize = 1000;
const LARGE_BYTES: usize = 1_040_000;

const SMALL_MARKER: &str = "small-private-text";
const LARGE_MARKER: &str = "large-private-text";
const INDEXED_MARKER: &str = "indexed-private-text";
const CROWD_MARKER: &str = "crowd-private-text";
const MARKERS: [&str; 4] = [SMALL_MARKER, LARGE_MARKER, INDEXED_MARKER, CROWD_MARKER];

#[derive(Entity, Serialize, Deserialize)]
#[entity(name = "papers")]
struct Paper {
    #[index]
    title: String,
    text: String,
}

fn paper(title: &str, text: &str) -> Paper {
    Paper {
        title: title.into(),
        text: text.into(),
    }
}

fn open(path: &Path) -> Result<Database> {
    Database::builder().collection::<Paper>().open(path)
}

fn occurrences(bytes: &[u8], marker: &str) -> usize {
    let marker = marker.as_bytes();
    bytes
        .windows(marker.len())
        .filter(|window| window[0] == marker[0] && *window == marker)
        .count()
}

fn print_file(path: &Path, moment: &str) -> Result<()> {
    let bytes = fs::read(path)?;
    let [small, large, indexed, crowd] = MARKERS.map(|marker| occurrences(&bytes, marker));
    println!(
        "{moment:<22} {:>9} bytes, found: small {small}, large {large}, indexed {indexed}, group {crowd}",
        bytes.len()
    );
    Ok(())
}

fn rewrite(db: &Database, id: Id<Paper>, value: &Paper) -> Result<u64> {
    let view = db.peer(0)?.snapshot();
    let (version, _) = view.versioned(id)?.ok_or("missing paper")?;
    db.collection::<Paper>()?
        .update(id.raw(), version, SINGLE, value)
}

fn write_markers(db: &Database) -> Result<[Id<Paper>; 2]> {
    let papers = db.collection::<Paper>()?;
    let small = papers.create(SINGLE, &paper("small", SMALL_MARKER))?;
    let version = rewrite(db, small, &paper("small", &format!("{SMALL_MARKER} again")))?;
    papers.delete(small, version)?;

    let long = LARGE_MARKER.repeat(LARGE_BYTES / LARGE_MARKER.len());
    let large = papers.create(SINGLE, &paper("large", &long))?;
    rewrite(db, large, &paper("large", "public"))?;

    let indexed = papers.create(SINGLE, &paper(INDEXED_MARKER, "text"))?;
    rewrite(db, indexed, &paper("indexed", "public"))?;

    let (created, crowd) = db.transaction_with(|tx| {
        let mut papers = tx.collection::<Paper>()?;
        (0..CROWD_SIZE)
            .map(|index| {
                let public = "public ".repeat(index);
                papers.create(NEIGHBOURS, &paper("neighbour", &public))?;
                papers.create(CROWD, &paper("crowd", CROWD_MARKER))
            })
            .collect::<Result<Vec<_>>>()
    })?;
    db.transaction(|tx| {
        let mut papers = tx.collection::<Paper>()?;
        crowd.iter().try_for_each(|id| papers.delete(*id, created))
    })?;
    Ok([large, indexed])
}

fn intact_neighbours(view: &Snapshot) -> Result<usize> {
    let ids = Query::<Paper>::group(NEIGHBOURS).ids(view, None, 10_000)?;
    for (index, id) in ids.rows.iter().enumerate() {
        let found = view.fetch(*id)?.ok_or("missing neighbour")?;
        if found.text != "public ".repeat(index) {
            return Err("changed neighbour".into());
        }
    }
    Ok(ids.rows.len())
}

fn print_reads(who: &str, view: &Snapshot, ids: [Id<Paper>; 2]) -> Result<()> {
    let texts = ids
        .map(|id| view.fetch(id))
        .into_iter()
        .map(|found| Ok(found?.ok_or("missing paper")?.text))
        .collect::<Result<Vec<_>>>()?;
    let titled = |title| -> Result<_> {
        let query = Query::<Paper>::equal("title", title);
        Ok(query.ids(view, None, 10)?.rows.len())
    };
    println!(
        "{who}: texts {texts:?}, titled indexed {}, titled with the marker {}, deleted group {}, neighbours {}",
        titled("indexed")?,
        titled(INDEXED_MARKER)?,
        Query::<Paper>::group(CROWD).ids(view, None, 10)?.rows.len(),
        intact_neighbours(view)?,
    );
    Ok(())
}

pub fn run(path: &Path) -> Result<()> {
    let db = open(path)?;
    let second = open(path)?;
    let ids = write_markers(&db)?;
    let peer = db.peer(0)?;
    let view = peer.snapshot();

    print_file(path, "before forget_before")?;
    db.forget_before(view.revision())?;
    print_file(path, "after forget_before")?;
    let returned = db.shrink()?;
    print_file(path, "after shrink")?;
    println!("shrink returned {returned} bytes");

    print_reads("snapshot from before", &view, ids)?;
    print_reads("second handle", &second.peer(0)?.snapshot(), ids)?;
    let papers = second.collection::<Paper>()?;
    let next = papers.create(SINGLE, &paper("next", "written after shrink"))?;
    peer.sync()?;
    let text = peer.snapshot().fetch(next)?.map(|paper| paper.text);
    println!("record {} from the second handle: {text:?}", next.raw());

    let nested = db.transaction(|tx| {
        tx.collection::<Paper>()?
            .create(SINGLE, &paper("never", "stored"))?;
        db.shrink().map(|_| ())
    });
    println!("shrink inside a transaction: {:?}", nested.err());
    Ok(())
}
