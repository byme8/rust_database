mod common;
use common::Fixture;
use rust_database::{MAX_RECORD, Result, Store};

#[test]
fn rejected_write_leaves_no_revision_or_partial_value() -> Result<()> {
    let files = Fixture::new()?;
    let writer = files.open("primary", true)?;
    assert_eq!(writer.get_at(0, 0)?, None);
    assert_eq!(writer.put(0, b"")?, 1);
    assert!(writer.put(0, &vec![1; MAX_RECORD + 1]).is_err());
    assert_eq!(writer.revision()?, 1);
    assert_eq!(writer.get_at(0, 1)?, Some(vec![]));
    let payload = vec![2; MAX_RECORD];
    assert_eq!(writer.put(u64::MAX, &payload)?, 2);
    drop(writer);
    let writer = files.open("primary", true)?;
    assert_eq!(writer.get_at(u64::MAX, 1)?, None);
    assert_eq!(writer.get_at(u64::MAX, 2)?, Some(payload));
    assert_eq!(writer.get_at(0, 2)?, Some(vec![]));
    Ok(())
}

#[test]
fn committed_prefix_survives_process_exit_without_drop() -> Result<()> {
    const CHILD: &str = "RUST_DATABASE_TEST_CHILD_DIR";
    if let Some(path) = std::env::var_os(CHILD) {
        let dir = std::path::PathBuf::from(path);
        let writer = Store::open(dir.join("primary"), 1, true, 256 * 1024)?;
        let peer = Store::open(dir.join("peer"), 1, false, 256 * 1024)?;
        writer.put(7, b"before")?;
        writer.put(7, b"after")?;
        assert_eq!(peer.pull(&writer, 1)?, 1);
        // Bypass Rust destructors after the first acknowledged replica commit.
        std::process::exit(42);
    }
    let files = Fixture::new()?;
    let status = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "committed_prefix_survives_process_exit_without_drop",
        ])
        .env(CHILD, &files.0)
        .status()?;
    assert_eq!(status.code(), Some(42));
    let peer = files.open("peer", false)?;
    assert_eq!(peer.revision()?, 1);
    assert_eq!(peer.get_at(7, 1)?, Some(b"before".to_vec()));
    let writer = files.open("primary", true)?;
    assert_eq!(peer.pull(&writer, 10)?, 1);
    assert_eq!(peer.get_at(7, 2)?, Some(b"after".to_vec()));
    Ok(())
}

#[test]
fn concurrent_commits_have_one_contiguous_order() -> Result<()> {
    let files = Fixture::new()?;
    let writer = files.open("primary", true)?;
    let ready = std::sync::Barrier::new(4);
    let mut commits = std::thread::scope(|scope| {
        let workers: Vec<_> = (0u8..4)
            .map(|value| {
                let writer = &writer;
                let ready = &ready;
                scope.spawn(move || {
                    ready.wait();
                    writer.put(7, &[value]).map(|revision| (revision, value))
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect::<Result<Vec<_>>>()
    })?;
    commits.sort_unstable();
    let peer = files.open("peer", false)?;
    assert_eq!(peer.pull(&writer, 10)?, 4);
    for (index, (revision, value)) in commits.into_iter().enumerate() {
        assert_eq!(revision, index as u64 + 1);
        assert_eq!(peer.get_at(7, revision)?, Some(vec![value]));
    }
    Ok(())
}
