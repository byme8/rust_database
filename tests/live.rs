#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{
    Database, Id, RemotePeer, Result, SegmentServer,
    discussion::{Author, AuthorKind, Thread},
};
use std::{process::Command, time::Duration};
const POLL: Duration = Duration::from_millis(20);
const WAIT: Duration = Duration::from_secs(10);

#[test]
fn disconnected_follower_recovers_intermediate_commits_and_references() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("segments");
    let db = Database::builder()
        .collection::<Author>()
        .collection::<Thread>()
        .open(files.0.join("writer"))?;
    let authors = db.collection::<Author>()?;
    let a = authors.create(
        0,
        &Author {
            name: "Alex".into(),
            kind: AuthorKind::Human,
        },
    )?;
    let b = authors.create(
        0,
        &Author {
            name: "Bot".into(),
            kind: AuthorKind::Agent,
        },
    )?;
    let publisher = db.publish_in_background(&path, POLL)?;
    let server = SegmentServer::start(&path)?;
    let peer = RemotePeer::connect(server.addr(), &files.0.join("peer"), 4096)?;
    let before = peer.snapshot();
    peer.set_online(false);
    let follower = peer.follow(POLL)?;
    let threads = db.collection::<Thread>()?;
    let first = threads.insert(
        7,
        0,
        &Thread {
            title: "Draft".into(),
            creator: a,
        },
    )?;
    let second = threads.update(
        7,
        first,
        0,
        &Thread {
            title: "Approved".into(),
            creator: b,
        },
    )?;
    publisher.wait_until(second, WAIT)?;
    assert!(follower.wait_until(first, POLL).is_err());
    assert_eq!(peer.snapshot().revision(), before.revision());
    peer.set_online(true);
    follower.wait_until(second, WAIT)?;
    assert_eq!(peer.fetches(), 0);
    let middle = peer.snapshot_at(first)?;
    let id = Id::<Thread>::new(7);
    assert!(before.resolve(id)?.is_none());
    assert_eq!(middle.resolve(id)?.unwrap().title, "Draft");
    assert_eq!(middle.related::<Thread, _>("creator", a, None, 5)?, [id]);
    let latest = peer.snapshot();
    assert!(
        latest
            .related::<Thread, _>("creator", a, None, 5)?
            .is_empty()
    );
    assert_eq!(latest.related::<Thread, _>("creator", b, None, 5)?, [id]);
    assert_eq!(latest.resolve(id)?.unwrap().title, "Approved");
    drop(publisher);
    db.checkpoint(&path)?;
    peer.sync()?;
    assert_eq!(peer.snapshot().indexed_revision(), second);
    assert_eq!(peer.snapshot_at(first)?.resolve(id)?.unwrap().creator, a);
    Ok(())
}

#[test]
fn process_isolated_peer_reads_without_writer_access() -> Result<()> {
    const ENV: &str = "RUST_DB_CHILD_READER";
    if let Ok(addr) = std::env::var(ENV) {
        let peer = RemotePeer::connect(addr.parse()?, std::path::Path::new("client-cache"), 0)?;
        assert_eq!(peer.snapshot().get(7)?.unwrap().body, b"from parent");
        return Ok(());
    }
    let files = Fixture::new()?;
    let path = files.0.join("segments");
    let db = Database::open(files.0.join("db"), 1024 * 1024)?;
    db.insert(7, 5, b"from parent")?;
    db.checkpoint(&path)?;
    drop(db);
    let server = SegmentServer::start(&path)?;
    let status = Command::new(std::env::current_exe()?)
        .current_dir(&files.0)
        .args([
            "--exact",
            "process_isolated_peer_reads_without_writer_access",
        ])
        .env(ENV, server.addr().to_string())
        .status()?;
    assert!(status.success());
    drop(server);
    let offline = RemotePeer::offline(&files.0.join("client-cache"), 0)?;
    assert_eq!(offline.snapshot().get(7)?.unwrap().body, b"from parent");
    Ok(())
}

#[test]
fn discussion_view_reads_live_messages_and_reopens_offline() -> Result<()> {
    use rust_database::discussion::{BoardView, Discussions, LinkKind};
    let files = Fixture::new()?;
    let path = files.0.join("segments");
    let cache = files.0.join("reader");
    let (topic, author, root, reply);
    {
        let db = Discussions::open(files.0.join("writer"))?;
        author = db.add_author("Reviewer", AuthorKind::Agent)?;
        topic = db.start("Plan", author)?;
        root = db.post(topic, author, None, "Ready?")?;
        let _publisher = db.publish_in_background(&path, POLL)?;
        let server = SegmentServer::start(&path)?;
        let reader = RemotePeer::connect(server.addr(), &cache, 1024)?;
        let follower = reader.follow(POLL)?;
        let old = BoardView::from(reader.snapshot());
        let checks = db.start("Checks", author)?;
        db.link(topic, checks, LinkKind::DependsOn)?;
        reply = db.post(topic, author, Some(root), "Yes")?;
        follower.wait_until(db.view().revision(), WAIT)?;
        assert!(old.replies(root, None, 5)?.is_empty());
        let view = BoardView::from(reader.snapshot());
        assert_eq!(view.outgoing(topic, None, 5)?[0].1.to, checks);
        assert_eq!(
            view.by_author(author, None, 5)?,
            db.view().by_author(author, None, 5)?
        );
        assert_eq!(
            view.messages(topic, None, 5)?,
            db.view().messages(topic, None, 5)?
        );
        assert_eq!(view.replies(root, None, 5)?[0].0, reply);
    }
    let offline = BoardView::from(RemotePeer::offline(&cache, 1024)?.snapshot());
    assert_eq!(offline.messages(topic, None, 5)?.len(), 2);
    assert_eq!(offline.replies(root, None, 5)?[0].1.text, "Yes");
    Ok(())
}
