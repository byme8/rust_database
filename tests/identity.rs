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

fn human() -> Author {
    Author {
        name: "Alex".into(),
        kind: AuthorKind::Human,
    }
}

#[test]
fn imports_and_generated_ids_share_one_high_water_mark() -> Result<()> {
    let files = Fixture::new()?;
    let db = Database::builder()
        .collection::<Author>()
        .open(files.0.join("db"))?;
    let (revision, ids) = db.transaction_with(|tx| {
        let mut authors = tx.collection::<Author>()?;
        authors.insert(42, 0, &human())?;
        let a = authors.create(0, &human())?;
        authors.insert(70, 0, &human())?;
        let b = authors.create(0, &human())?;
        let c = authors.create(0, &human())?;
        Ok([a.raw(), b.raw(), c.raw()])
    })?;
    assert_eq!((revision, ids), (1, [43, 71, 72]));
    assert_eq!(db.collection::<Author>()?.create(0, &human())?.raw(), 73);
    Ok(())
}

#[test]
fn failed_batches_release_the_writer_and_do_not_consume_ids() -> Result<()> {
    let files = Fixture::new()?;
    let db = Database::builder()
        .collection::<Author>()
        .collection::<Thread>()
        .open(files.0.join("db"))?;
    assert!(
        db.transaction(|tx| {
            tx.collection::<Author>()?.create(0, &human())?;
            assert!(db.insert(5, 0, b"nested").is_err());
            Err("cancel".into())
        })
        .is_err()
    );
    assert!(
        db.transaction(|tx| {
            tx.collection::<Author>()?.create(0, &human())?;
            tx.collection::<Thread>()?.create(
                0,
                &Thread {
                    title: "invalid".into(),
                    creator: rust_database::Id::new(77),
                },
            )?;
            Ok(())
        })
        .is_err()
    );
    assert!(
        db.transaction(|tx| {
            let mut authors = tx.collection::<Author>()?;
            authors.insert(u64::MAX, 0, &human())?;
            authors.create(0, &human())?;
            Ok(())
        })
        .is_err()
    );
    let view = db.peer(0)?.snapshot();
    assert_eq!(view.revision(), 0);
    assert!(view.collection::<Author>()?.ids(0, None, 5)?.is_empty());
    assert_eq!(db.collection::<Author>()?.create(0, &human())?.raw(), 1);
    Ok(())
}

#[test]
fn published_thread_and_first_reply_share_a_revision() -> Result<()> {
    use rust_database::{RemotePeer, SegmentServer};
    let files = Fixture::new()?;
    let db = Database::builder()
        .collection::<Author>()
        .collection::<Thread>()
        .collection::<Message>()
        .open(files.0.join("db"))?;
    let segments = files.0.join("segments");
    db.checkpoint(&segments)?;
    let server = SegmentServer::start(&segments)?;
    let peer = RemotePeer::connect(server.addr(), &files.0.join("cache"), 65536)?;
    let (revision, (author, thread, first, reply)) = db.transaction_with(|tx| {
        let author = tx.collection::<Author>()?.create(0, &human())?;
        let thread = tx.collection::<Thread>()?.create(
            0,
            &Thread {
                title: "topic".into(),
                creator: author,
            },
        )?;
        let mut messages = tx.collection::<Message>()?;
        let first = messages.create(
            0,
            &Message {
                thread,
                author,
                reply_to: None,
                text: "hello".into(),
            },
        )?;
        let reply = messages.create(
            0,
            &Message {
                thread,
                author,
                reply_to: Some(first),
                text: "hi".into(),
            },
        )?;
        Ok((author, thread, first, reply))
    })?;
    assert_eq!(revision, 1);
    db.publish(&segments)?;
    assert_eq!(peer.sync()?, revision);
    let old = BoardView::from(peer.snapshot_at(0)?);
    assert!(old.author(author)?.is_none());
    assert!(old.thread(thread)?.is_none());
    assert!(old.messages(thread, None, 10)?.is_empty());
    let view = BoardView::from(peer.snapshot());
    assert_eq!(view.started_by(author, None, 1)?[0].0, thread);
    assert_eq!(view.messages(thread, None, 1)?[0].0, first);
    assert_eq!(view.replies(first, None, 1)?[0].0, reply);
    Ok(())
}

#[test]
fn concurrent_thread_creation_never_splits_the_opening_message() -> Result<()> {
    let files = Fixture::new()?;
    let db = Discussions::open(files.0.join("board"))?;
    let author = db.add_author("Alex", AuthorKind::Human)?;
    let old = db.view();
    let pairs = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|_| scope.spawn(|| db.start_with_message("topic", author, "hello")))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect::<Result<Vec<_>>>()
    })?;
    let view = db.view();
    assert_eq!(view.revision(), old.revision() + 8);
    assert_eq!(view.started_by(author, None, 10)?.len(), 8);
    for (thread, first) in pairs {
        assert!(old.thread(thread)?.is_none());
        let rows = view.messages(thread, None, 10)?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, first);
    }
    Ok(())
}
