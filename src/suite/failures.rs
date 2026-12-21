use super::{
    NAMES, NODE, Storage, TAG,
    model::{self, State, Write},
    open,
};
use crate::{Database, Result};

const IDS: [u64; 4] = [1, 2, 3, 4];

fn node(id: u64, group: u64, parent: Option<u64>, tag: Option<u64>) -> Write {
    Write {
        collection: NODE,
        id,
        group,
        parent,
        tag,
        text: vec![id as u8; 200],
        ..Write::default()
    }
}

fn tag(id: u64) -> Write {
    Write {
        collection: TAG,
        id,
        text: b"tag".to_vec(),
        ..Write::default()
    }
}

struct Scenario {
    storage: Storage,
    before: State,
    after: State,
    batch: Vec<Write>,
}

fn scenario() -> Result<Scenario> {
    let storage = Storage::default();
    let db = open(&storage)?;
    let seed = [tag(1), node(1, 0, None, Some(1)), node(2, 0, Some(1), None)];
    model::commit(&db, &seed)?;
    let before = model::apply(&State::new(), &seed)?.unwrap();
    let batch = vec![
        tag(2),
        Write {
            expected: Some(1),
            text: vec![7; 100_000],
            ..node(1, 1, Some(3), Some(2))
        },
        node(3, 2, Some(2), Some(1)),
        Write {
            expected: Some(1),
            ..node(2, 1, None, None)
        },
    ];
    let after = model::apply(&before, &batch)?.unwrap();
    drop(db);
    Ok(Scenario {
        storage,
        before,
        after,
        batch,
    })
}

fn check(db: &Database, state: &State) -> Result<()> {
    db.0.verify(&NAMES)?;
    model::check(&db.peer(0)?.snapshot(), state, &IDS, 3)
}

impl Scenario {
    fn recover(&self, storage: &Storage, acknowledged: bool) -> Result<()> {
        let db = open(storage)?;
        match db.0.revision()? {
            1 => {
                assert!(!acknowledged, "acknowledged commit was lost");
                check(&db, &self.before)?;
                assert_eq!(model::commit(&db, &self.batch)?, 2);
            }
            2 => {}
            other => panic!("unexpected revision {other}"),
        }
        check(&db, &self.after)
    }
}

// TEST_POINT: SQLite ioerr.test fails each disk operation of a transaction in turn.
#[test]
fn every_failed_disk_operation_leaves_a_whole_commit_or_none() -> Result<()> {
    let case = scenario()?;
    for sticky in [false, true] {
        for n in 1.. {
            let storage = case.storage.fork();
            let db = open(&storage)?;
            storage.fail(n, sticky);
            let result = model::commit(&db, &case.batch);
            let hit = storage.hit();
            assert!(hit || result.is_ok(), "failed without a fault");
            storage.fail(u64::MAX, false);
            drop(db);
            case.recover(&storage, result.is_ok())?;
            if !hit {
                assert!(n > 3, "no disk operations were exercised");
                break;
            }
        }
    }
    Ok(())
}

// TEST_POINT: SQLite crash.test cuts power at every write and damages unsynced data.
#[test]
fn power_loss_during_commit_keeps_acknowledged_data() -> Result<()> {
    let case = scenario()?;
    for n in 1.. {
        let storage = case.storage.fork();
        let db = open(&storage)?;
        storage.fail(n, true);
        let acknowledged = model::commit(&db, &case.batch).is_ok();
        let hit = storage.hit();
        let survivors: Vec<_> = (0..12).map(|s| storage.after_power_loss(s)).collect();
        drop(db);
        for survivor in survivors {
            case.recover(&survivor, acknowledged)?;
        }
        if !hit {
            break;
        }
    }
    Ok(())
}

// TEST_POINT: SQLite compound failure tests break the recovery that follows a crash.
#[test]
fn power_loss_during_recovery_is_recoverable() -> Result<()> {
    let case = scenario()?;
    let storage = case.storage.fork();
    let db = open(&storage)?;
    model::commit(&db, &case.batch)?;
    let crashed = storage.after_power_loss(1);
    drop(db);
    for n in 1.. {
        let storage = crashed.fork();
        storage.fail(n, true);
        let opened = open(&storage);
        let hit = storage.hit();
        let survivor = storage.after_power_loss(n);
        drop(opened);
        case.recover(&survivor, true)?;
        if !hit {
            break;
        }
    }
    Ok(())
}

#[test]
#[ignore = "BROKEN: a crash during first creation leaves a file that never opens"]
fn power_loss_while_creating_the_database_does_not_block_the_next_start() -> Result<()> {
    let mut blocked = Vec::new();
    for n in 1.. {
        let storage = Storage::default();
        storage.fail(n, true);
        let opened = open(&storage);
        let hit = storage.hit();
        for seed in 0..12 {
            if let Err(error) = open(&storage.after_power_loss(seed)) {
                blocked.push(format!("operation {n}, seed {seed}: {error}"));
            }
        }
        drop(opened);
        if !hit {
            break;
        }
    }
    assert!(blocked.is_empty(), "{blocked:#?}");
    Ok(())
}
