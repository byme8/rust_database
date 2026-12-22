#[path = "common/app.rs"]
mod app;
#[allow(dead_code)]
mod common;
use app::App;
use common::Fixture;
use rust_database::{Database, Result, discussion::Author, discussion::AuthorKind};
use std::{
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
};

#[test]
fn app_process() {
    app::run_if_child();
}

#[test]
fn two_readers_follow_different_threads_of_one_writer() -> Result<()> {
    let files = Fixture::new()?;
    let mut writer = App::writer(&files.0)?;
    let first = writer.ask("start First")?;
    let second = writer.ask("start Second")?;
    let addr = writer.ask("share")?;
    let mut a = App::reader(&files.0.join("a"), &addr)?;
    let mut b = App::reader(&files.0.join("b"), &addr)?;
    writer.post(&first, "one")?;
    writer.post(&second, "two")?;
    writer.post(&first, "three")?;
    a.wait_for(&first, &["one", "three"])?;
    b.wait_for(&second, &["two"])?;
    a.kill()?;
    writer.post(&second, "four")?;
    b.wait_for(&second, &["two", "four"])
}

#[test]
fn reader_keeps_its_thread_when_the_writer_is_killed() -> Result<()> {
    let files = Fixture::new()?;
    let mut writer = App::writer(&files.0)?;
    let topic = writer.ask("start Topic")?;
    writer.post(&topic, "kept")?;
    let addr = writer.ask("share")?;
    let mut reader = App::reader(&files.0.join("reader"), &addr)?;
    reader.wait_for(&topic, &["kept"])?;
    writer.kill()?;
    assert_eq!(reader.read(&topic)?, ["kept"]);
    Ok(())
}

#[test]
fn killed_writer_keeps_every_acknowledged_post_for_the_next_instance() -> Result<()> {
    let files = Fixture::new()?;
    let mut writer = App::writer(&files.0)?;
    let topic = writer.ask("start Topic")?;
    let mut posted = Vec::new();
    for n in 0..20 {
        let text = format!("post-{n}");
        writer.post(&topic, &text)?;
        posted.push(text);
    }
    writer.send(&format!("post {topic} in-flight"))?;
    writer.kill()?;
    let mut next = App::writer(&files.0)?;
    let mut survived = next.read(&topic)?;
    if survived.len() == 21 {
        assert_eq!(survived.pop().unwrap(), "in-flight");
    }
    assert_eq!(survived, posted);
    next.post(&topic, "after")?;
    Ok(())
}

#[test]
fn second_instance_opens_the_same_storage() -> Result<()> {
    let files = Fixture::new()?;
    let mut a = App::writer(&files.0)?;
    let topic = a.ask("start Topic")?;
    a.post(&topic, "hello")?;
    let mut b = App::writer(&files.0)?;
    assert_eq!(b.read(&topic)?, ["hello"]);
    Ok(())
}

#[test]
fn two_instances_write_to_different_threads() -> Result<()> {
    let files = Fixture::new()?;
    let mut a = App::writer(&files.0)?;
    let first = a.ask("start First")?;
    let second = a.ask("start Second")?;
    let mut b = App::writer(&files.0)?;
    for n in 0..10 {
        a.send(&format!("post {first} a{n}"))?;
        b.post(&second, &format!("b{n}"))?;
        a.receive()?;
    }
    drop((a, b));
    let mut next = App::writer(&files.0)?;
    let expected = |prefix: &str| (0..10).map(|n| format!("{prefix}{n}")).collect::<Vec<_>>();
    assert_eq!(next.read(&first)?, expected("a"));
    assert_eq!(next.read(&second)?, expected("b"));
    Ok(())
}

#[test]
fn two_instances_in_one_thread_see_the_same_order_live() -> Result<()> {
    let files = Fixture::new()?;
    let mut a = App::writer(&files.0)?;
    let topic = a.ask("start Topic")?;
    let mut b = App::writer(&files.0)?;
    let first = a.post(&topic, "from-a")?;
    b.wait_for(&topic, &["from-a"])?;
    let second = b.post(&topic, "from-b")?;
    assert!(second > first);
    a.wait_for(&topic, &["from-a", "from-b"])
}

#[test]
fn other_instance_reads_and_writes_during_a_large_first_publication() -> Result<()> {
    const RECORDS: u64 = 20_000;
    let files = Fixture::new()?;
    let open = || {
        Database::builder()
            .collection::<Author>()
            .open(files.0.join("database"))
    };
    let person = Author {
        name: "n".repeat(100),
        kind: AuthorKind::Human,
    };
    let (publisher, other) = (open()?, open()?);
    let before = publisher.transaction(|tx| {
        let mut people = tx.collection::<Author>()?;
        (1..=RECORDS).try_for_each(|id| people.insert(id, id % 50, &person))
    })?;
    let done = AtomicBool::new(false);
    let completed = thread::scope(|scope| -> Result<u32> {
        let publishing = scope.spawn(|| {
            let result = publisher.publish(files.0.join("published"));
            done.store(true, Ordering::Release);
            result
        });
        let mut completed = 0;
        let mut work = || -> Result<()> {
            while !done.load(Ordering::Acquire) {
                let people = other.collection::<Author>()?;
                let id = people.create(0, &person)?;
                assert!(people.get(id.raw())?.is_some());
                completed += u32::from(!done.load(Ordering::Acquire));
            }
            Ok(())
        };
        work()?;
        assert!(publishing.join().unwrap()? >= before);
        Ok(completed)
    })?;
    assert!(completed >= 3, "{completed} writes during the publication");
    Ok(())
}

const REOPENING: &str = "RUST_DB_REOPENING";
const REOPENINGS: usize = 40;

#[test]
fn reopening_process() -> Result<()> {
    let Some(path) = std::env::var_os(REOPENING) else {
        return Ok(());
    };
    let person = Author {
        name: "n".into(),
        kind: AuthorKind::Human,
    };
    for _ in 0..REOPENINGS {
        let db = Database::builder().collection::<Author>().open(&path)?;
        db.collection::<Author>()?.create(0, &person)?;
    }
    Ok(())
}

#[test]
fn instances_can_open_and_close_one_file_at_the_same_time() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("database");
    let children: Vec<_> = (0..3)
        .map(|_| {
            Command::new(std::env::current_exe()?)
                .args(["--exact", "reopening_process"])
                .env(REOPENING, &path)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
        })
        .collect::<std::io::Result<_>>()?;
    for child in children {
        let output = child.wait_with_output()?;
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(output.status.success(), "{text}");
    }
    let db = Database::builder().collection::<Author>().open(&path)?;
    let people = db
        .peer(0)?
        .snapshot()
        .collection::<Author>()?
        .ids(0, None, 1000)?;
    assert_eq!(people.len(), 3 * REOPENINGS);
    Ok(())
}

#[test]
fn remaining_instance_keeps_working_when_the_other_is_killed() -> Result<()> {
    let files = Fixture::new()?;
    let mut a = App::writer(&files.0)?;
    let topic = a.ask("start Topic")?;
    let mut b = App::writer(&files.0)?;
    a.post(&topic, "from-a")?;
    a.kill()?;
    b.post(&topic, "from-b")?;
    b.wait_for(&topic, &["from-a", "from-b"])
}
