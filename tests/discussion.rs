#[allow(dead_code)]
mod common;

use common::Fixture;
use rust_database::{Id, Result, discussion::*};

struct Board {
    db: Discussions,
    human: Id<Author>,
    reviewer: Id<Author>,
    ci: Id<Author>,
    design: Id<Thread>,
    tests: Id<Thread>,
}
fn board(files: &Fixture) -> Result<Board> {
    let db = Discussions::open(files.0.join("board"))?;
    let human = db.add_author("Alex", AuthorKind::Human)?;
    let reviewer = db.add_author("Reviewer", AuthorKind::Agent)?;
    let ci = db.add_author("CI", AuthorKind::System)?;
    let design = db.start("Design", human)?;
    let tests = db.start("Tests", reviewer)?;
    Ok(Board {
        db,
        human,
        reviewer,
        ci,
        design,
        tests,
    })
}

fn message_ids(rows: Vec<(Id<Message>, Message)>) -> Vec<u64> {
    rows.into_iter().map(|(id, _)| id.raw()).collect()
}

#[test]
fn author_history_crosses_threads_but_replies_stay_local() -> Result<()> {
    let files = Fixture::new()?;
    let Board {
        db,
        human,
        reviewer,
        ci,
        design,
        tests,
    } = board(&files)?;
    let root = db.post(design, human, None, "Design?")?;
    let held = db.view();
    let revision = held.revision();
    let passed = db.post(design, ci, Some(root), "Passed")?;
    db.post(tests, reviewer, None, "Run tests")?;
    db.post(design, reviewer, Some(passed), "Thanks")?;
    db.post(design, reviewer, Some(root), "Looks good")?;

    let latest = db.view();
    assert_eq!(message_ids(latest.messages(design, None, 2)?), [1, 2]);
    assert_eq!(message_ids(latest.messages(design, Some(2), 2)?), [4, 5]);
    assert!(latest.messages(design, None, 0)?.is_empty());
    assert_eq!(
        message_ids(latest.by_author(reviewer, None, 10)?),
        [3, 4, 5]
    );
    assert_eq!(message_ids(latest.by_author(reviewer, Some(3), 1)?), [4]);
    let replies = latest.replies(root, None, 10)?;
    assert_eq!(replies[0].1.author, ci);
    assert_eq!(replies[0].1.thread, design);
    assert_eq!(replies[0].1.reply_to, Some(root));
    assert_eq!(replies[0].1.text, "Passed");
    assert_eq!(message_ids(replies), [2, 5]);
    assert_eq!(message_ids(latest.replies(root, Some(2), 1)?), [5]);

    // First access to the original snapshot is after the other authors posted.
    assert_eq!(held.revision(), revision);
    assert_eq!(message_ids(held.messages(design, None, 10)?), [1]);
    assert!(held.replies(root, None, 10)?.is_empty());
    assert!(held.by_author(reviewer, None, 10)?.is_empty());
    Ok(())
}

#[test]
fn both_directions_and_message_history_survive_reopening() -> Result<()> {
    let files = Fixture::new()?;
    let Board {
        db,
        human,
        ci,
        design,
        tests,
        ..
    } = board(&files)?;
    let release = db.start("Release", human)?;
    let first = db.post(tests, human, None, "Status?")?;
    db.post(tests, ci, Some(first), "✓")?;
    let related = db.link(release, design, LinkKind::Related)?;
    let held = db.view();
    db.link(tests, design, LinkKind::Fork)?;
    db.link(release, tests, LinkKind::DependsOn)?;
    assert_eq!(held.incoming(design, None, 10)?.len(), 1);
    assert!(held.outgoing(tests, None, 10)?.is_empty());
    let revision = db.view().revision();
    drop(held);
    drop(db);
    let db = Discussions::open(files.0.join("board"))?;
    let view = db.view();
    assert_eq!(view.revision(), revision);
    let incoming = view.incoming(design, None, 10)?;
    assert_eq!(incoming.len(), 2);
    assert_eq!(incoming[0].0, related);
    assert_eq!(incoming[0].1.kind, LinkKind::Related);
    assert_eq!(incoming[1].1.from, tests);
    assert_eq!(incoming[1].1.to, design);
    assert_eq!(incoming[1].1.kind, LinkKind::Fork);
    assert_eq!(
        view.incoming(design, Some(related.raw()), 1)?,
        incoming[1..]
    );
    let outgoing = view.outgoing(release, Some(related.raw()), 1)?;
    assert_eq!(outgoing[0].1.kind, LinkKind::DependsOn);
    assert_eq!(outgoing, view.incoming(tests, None, 10)?);
    assert!(view.outgoing(design, None, 10)?.is_empty());
    let replies = view.replies(first, None, 10)?;
    assert_eq!(replies[0].1.text, "✓");
    assert_eq!(replies, view.by_author(ci, None, 10)?);
    assert_eq!(message_ids(view.messages(tests, None, 10)?), [1, 2]);
    Ok(())
}

#[test]
fn rejected_references_leave_no_revision_or_partial_membership() -> Result<()> {
    let files = Fixture::new()?;
    let Board {
        db,
        human,
        design,
        tests,
        ..
    } = board(&files)?;
    let root = db.post(design, human, None, "Question")?;
    let rev = db.view().revision();
    assert!(db.start("Missing creator", Id::new(99)).is_err());
    assert!(db.post(tests, human, Some(root), "Wrong thread").is_err());
    assert!(
        db.post(design, human, Some(Id::new(99)), "Missing parent")
            .is_err()
    );
    assert!(
        db.post(design, Id::new(99), None, "Missing author")
            .is_err()
    );
    assert!(db.post(Id::new(99), human, None, "Missing thread").is_err());
    assert!(db.link(design, design, LinkKind::Related).is_err());
    assert!(db.link(design, Id::new(99), LinkKind::Fork).is_err());
    assert!(db.link(Id::new(99), design, LinkKind::DependsOn).is_err());
    let view = db.view();
    assert_eq!(view.revision(), rev);
    assert!(view.messages(tests, None, 10)?.is_empty());
    assert!(view.replies(root, None, 10)?.is_empty());
    assert_eq!(message_ids(view.by_author(human, None, 10)?), [1]);
    assert!(view.incoming(design, None, 10)?.is_empty());
    assert!(view.outgoing(design, None, 10)?.is_empty());
    db.post(design, human, Some(root), "Valid reply")?;
    db.link(tests, design, LinkKind::Fork)?;
    Ok(())
}
