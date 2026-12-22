#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{Database, Entity, Id, Link, PublishedSnapshot, Result};

#[derive(Debug, PartialEq, Eq)]
struct Node {
    left: Option<Id<Node>>,
    right: Option<Id<Node>>,
}
impl Entity for Node {
    const NAME: &'static str = "nodes";
    fn links(&self) -> Vec<Link> {
        self.left
            .map(|v| Link::new("left", v))
            .into_iter()
            .chain(self.right.map(|v| Link::new("right", v)))
            .collect()
    }
    fn encode(&self) -> Result<Vec<u8>> {
        Ok(bincode::serialize(&(
            self.left.map(Id::raw),
            self.right.map(Id::raw),
        ))?)
    }
    fn decode(bytes: &[u8]) -> Result<Self> {
        let (a, b): (Option<u64>, Option<u64>) = bincode::deserialize(bytes)?;
        Ok(Self {
            left: a.map(Id::new),
            right: b.map(Id::new),
        })
    }
}
fn graph() -> Result<(Fixture, Database)> {
    let dir = Fixture::new()?;
    let db = Database::builder()
        .collection::<Node>()
        .open(dir.0.join("db"))?;
    db.transaction(|tx| {
        let mut nodes = tx.collection::<Node>()?;
        for (id, left, right) in [
            (1, Some(2), None),
            (2, Some(1), None),
            (3, None, Some(2)),
            (4, None, Some(1)),
        ] {
            nodes.insert(
                id,
                7,
                &Node {
                    left: left.map(Id::new),
                    right: right.map(Id::new),
                },
            )?;
        }
        Ok(())
    })?;
    Ok((dir, db))
}

#[test]
fn cascade_cycle_and_nullable_dependents_commit_atomically() -> Result<()> {
    let (dir, db) = graph()?;
    let path = dir.0.join("segments");
    db.checkpoint(&path)?;
    let root = Id::<Node>::new(1);
    let old = db.peer(0)?.snapshot();
    assert!(db.collection::<Node>()?.delete(root, 1).is_err());
    assert!(
        db.delete_plan()
            .cascade::<Node, Node>("left")
            .delete(root, 1)
            .is_err()
    );
    let plan = || {
        db.delete_plan()
            .cascade::<Node, Node>("left")
            .set_null::<Node, Node>("right", |n| &mut n.right)
    };
    assert!(plan().delete(root, 2).is_err());
    assert_eq!(plan().delete(root, 1)?, 2);
    let now = db.peer(0)?.snapshot();
    assert_eq!(now.collection::<Node>()?.ids(7, None, 10)?, [3, 4]);
    assert_eq!(old.collection::<Node>()?.ids(7, None, 10)?, [1, 2, 3, 4]);
    db.publish(&path)?;
    let published = PublishedSnapshot::open_local(&path, 0)?;
    for id in [3, 4] {
        let key = Id::<Node>::new(id);
        assert!(old.resolve(key)?.unwrap().right.is_some());
        assert_eq!(now.resolve(key)?.unwrap().right, None);
        assert_eq!(published.resolve(key)?, now.resolve(key)?);
        assert_eq!(published.snapshot_at(1)?.resolve(key)?, old.resolve(key)?);
    }
    Ok(())
}

#[test]
fn multiple_nulls_are_coalesced_and_invalid_accessors_roll_back() -> Result<()> {
    let (_dir, db) = graph()?;
    let root = Id::<Node>::new(1);
    db.collection::<Node>()?.update(
        2,
        1,
        7,
        &Node {
            left: Some(root),
            right: Some(root),
        },
    )?;
    assert!(
        db.delete_plan()
            .set_null::<Node, Node>("left", |n| &mut n.right)
            .set_null::<Node, Node>("right", |n| &mut n.left)
            .delete(root, 1)
            .is_err()
    );
    assert_eq!(db.peer(0)?.snapshot().revision(), 2);
    assert_eq!(
        db.delete_plan()
            .set_null::<Node, Node>("left", |n| &mut n.left)
            .set_null::<Node, Node>("right", |n| &mut n.right)
            .delete(root, 1)?,
        3
    );
    assert_eq!(
        db.collection::<Node>()?.get(2)?,
        Some(Node {
            left: None,
            right: None
        })
    );
    Ok(())
}
