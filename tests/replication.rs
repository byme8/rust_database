mod common;
use common::Fixture;
use rust_database::{Result, Store};

#[test]
fn replicas_resume_independently_and_preserve_every_revision() -> Result<()> {
    let files = Fixture::new()?;
    {
        let writer = files.open("primary", true)?;
        let a = files.open("a", false)?;
        let b = files.open("b", false)?;
        // 2 MiB of history with a 256 KiB page cache per instance.
        for n in 1..=32 {
            writer.put(42, &vec![n; 65536])?;
        }
        assert_eq!(a.pull(&writer, 0)?, 0);
        assert_eq!(a.pull(&writer, 3)?, 3);
        assert_eq!(b.pull(&writer, 100)?, 32);
        assert!(a.get_at(42, 4).is_err());
        assert_eq!(b.get_at(42, 1)?, Some(vec![1; 65536]));
    }
    let a = files.open("a", false)?;
    assert_eq!(a.revision()?, 3);
    assert_eq!(a.get_at(42, 3)?, Some(vec![3; 65536]));
    let writer = files.open("primary", true)?;
    let b = files.open("b", false)?;
    writer.put(43, b"next")?;
    assert_eq!(a.pull(&writer, 50)?, 30);
    assert_eq!(b.pull(&writer, 50)?, 1);
    for peer in [&a, &b] {
        assert_eq!(peer.pull(&writer, 50)?, 0);
        for revision in 1..=32 {
            assert_eq!(
                peer.get_at(42, revision)?,
                Some(vec![revision as u8; 65536])
            );
        }
        assert_eq!(peer.get_at(42, 33)?, Some(vec![32; 65536]));
        assert_eq!(peer.get_at(43, 32)?, None);
        assert_eq!(peer.get_at(43, 33)?, Some(b"next".to_vec()));
    }
    Ok(())
}

#[test]
fn invalid_sources_and_roles_cannot_change_local_history() -> Result<()> {
    let files = Fixture::new()?;
    let writer = files.open("primary", true)?;
    let foreign = Store::open(files.0.join("foreign"), 2, true, 256 * 1024)?;
    let peer = files.open("peer", false)?;
    writer.put(1, b"local")?;
    peer.pull(&writer, 1)?;
    foreign.put(1, b"foreign")?;
    foreign.put(2, b"unexpected")?;
    assert!(peer.pull(&foreign, 10).is_err());
    assert!(peer.pull(&files.open("other", false)?, 10).is_err());
    assert!(peer.pull(&files.open("stale", true)?, 10).is_err());
    assert!(writer.pull(&writer, 1).is_err());
    assert!(peer.put(1, b"illegal").is_err());
    drop(peer);
    assert!(files.open("peer", true).is_err());
    assert!(Store::open(files.0.join("peer"), 2, false, 256 * 1024).is_err());
    let reopened = files.open("peer", false)?;
    assert_eq!(reopened.revision()?, 1);
    assert_eq!(reopened.get_at(1, 1)?, Some(b"local".to_vec()));
    Ok(())
}
