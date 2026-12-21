#[path = "common/app.rs"]
mod app;
#[allow(dead_code)]
mod common;
use app::App;
use common::Fixture;
use rust_database::Result;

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
#[ignore = "BROKEN: one process locks the storage exclusively"]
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
#[ignore = "BROKEN: one process locks the storage exclusively"]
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
#[ignore = "BROKEN: one process locks the storage exclusively"]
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
#[ignore = "BROKEN: one process locks the storage exclusively"]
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
