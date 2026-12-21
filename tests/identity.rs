#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{Database, Result, discussion::*};

#[test]
fn generated_ids_follow_imports_and_never_wrap() -> Result<()> {
    let files = Fixture::new()?;
    let db = Database::builder()
        .collection::<Author>()
        .open(files.0.join("ids"))?;
    let authors = db.collection::<Author>()?;
    let alex = Author {
        name: "Alex".into(),
        kind: AuthorKind::Human,
    };
    authors.insert(500, 0, &alex)?;
    let id = authors.create(0, &alex)?;
    assert_eq!(id.raw(), 501);
    assert_eq!(authors.get(id.raw())?, Some(alex.clone()));
    let rev = authors.insert(u64::MAX, 0, &alex)?;
    assert!(authors.create(0, &alex).is_err());
    assert_eq!(db.peer(0)?.snapshot().revision(), rev);
    Ok(())
}

#[test]
fn concurrent_posts_keep_their_ids_across_restart() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("board");
    let db = Discussions::open(&path)?;
    let author = db.add_author("Alex", AuthorKind::Human)?;
    let thread = db.start("Design", author)?;
    let mut posted = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let db = &db;
                scope.spawn(move || {
                    let text = format!("post {i}");
                    db.post(thread, author, None, &text)
                        .map(|id| (id.raw(), text))
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect::<Result<Vec<_>>>()
    })?;
    posted.sort();
    drop(db);
    let db = Discussions::open(path)?;
    let next = db.post(thread, author, None, "next")?;
    assert!(next.raw() > posted.last().unwrap().0);
    let rows = db.view().messages(thread, None, 8)?;
    assert_eq!(
        rows.into_iter()
            .map(|(id, m)| (id.raw(), m.text))
            .collect::<Vec<_>>(),
        posted
    );
    Ok(())
}
