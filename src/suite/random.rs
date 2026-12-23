use super::{
    NAMES, NODE, RAW, Scratch, Storage, TAG, Tag,
    disk::SimulatedDisk,
    model::{self, State, View, Write},
    open,
    operations::{Expect, GROUPS, IDS, Op, operation, write},
    published,
};
use crate::{Database, Peer, RemotePeer, RemoteSnapshot, Result, SegmentServer, Snapshot};
use proptest::{prelude::*, test_runner::TestCaseError};
use std::{net::SocketAddr, path::PathBuf};

struct World {
    states: Vec<State>,
    storage: Storage,
    db: Option<Database>,
    local: Option<Peer>,
    remote: Option<RemotePeer>,
    held: Vec<Snapshot>,
    held_remote: Vec<RemoteSnapshot>,
    addr: SocketAddr,
    segments: PathBuf,
    cache: PathBuf,
    first: usize,
}

impl World {
    fn verify(&self, view: &impl model::View) -> Result<()> {
        model::check(view, &self.states[view.at() as usize], &IDS, GROUPS)
    }

    fn commit(&mut self, writes: Vec<(Write, Expect)>) -> Result<()> {
        let state = self.states.last().unwrap();
        let writes: Vec<_> = writes
            .into_iter()
            .map(|(mut write, expect)| {
                let version = state.get(&(write.collection, write.id)).map(|r| r.version);
                write.expected = match expect {
                    Expect::Current => version,
                    Expect::Missing => None,
                    Expect::Wrong => Some(version.unwrap_or(0) + 1),
                };
                write
            })
            .collect();
        let result = model::commit(self.db.as_ref().unwrap(), &writes);
        match model::apply(state, &writes)? {
            Some(next) => {
                self.states.push(next);
                assert_eq!(result? as usize, self.states.len() - 1);
            }
            None => assert!(result.is_err(), "invalid commit accepted: {writes:?}"),
        }
        Ok(())
    }

    fn create(&mut self, group: u64, text: Vec<u8>) -> Result<()> {
        let state = self.states.last().unwrap();
        let last = state.keys().filter(|k| k.0 == TAG).map(|k| k.1).max();
        let tags = self.db.as_ref().unwrap().collection::<Tag>()?;
        let created = tags.create(group, &Tag(text.clone()));
        let Some(id) = last.unwrap_or(0).checked_add(1) else {
            assert!(created.is_err());
            return Ok(());
        };
        assert_eq!(created?.raw(), id);
        let write = Write {
            collection: TAG,
            id,
            group,
            text,
            ..Write::default()
        };
        self.states.push(model::apply(state, &[write])?.unwrap());
        Ok(())
    }

    fn step(&mut self, op: Op) -> Result<()> {
        let remote = self.remote.as_ref().unwrap();
        let db = self.db.as_ref().unwrap();
        match op {
            Op::Commit(writes) => self.commit(writes)?,
            Op::CreateTag(group, text) => self.create(group, text)?,
            Op::Publish => assert_eq!(db.publish(&self.segments)?, self.head()),
            Op::Checkpoint => assert_eq!(db.checkpoint(&self.segments)?, self.head()),
            Op::Sync => {
                remote.sync()?;
            }
            Op::Hold => {
                self.held.push(self.local.as_ref().unwrap().snapshot());
                self.held_remote.push(remote.snapshot());
            }
            Op::Trim(bytes) => assert!(remote.trim_disk_cache(bytes)? <= bytes),
            Op::ReopenWriter => {
                self.held.clear();
                self.local = None;
                self.db = None;
                self.db = Some(open(&self.storage)?);
                self.local = Some(self.db.as_ref().unwrap().peer(4096)?);
            }
            Op::ReopenPeer => {
                self.held_remote.clear();
                self.remote = None;
                self.remote = Some(RemotePeer::connect(self.addr, &self.cache, 4096)?);
            }
            Op::Forget(pick) => self.forget(pick)?,
        }
        let local = self.local.as_ref().unwrap();
        assert_eq!(local.sync()?, self.head());
        self.verify(&local.snapshot())
    }

    fn forget(&self, pick: u64) -> Result<()> {
        let db = self.db.as_ref().unwrap();
        db.publish(&self.segments)?;
        let floor = db.floor()?;
        let target = floor + pick % (self.head() - floor + 1);
        assert_eq!(db.forget_before(target)?, target);
        db.0.verify(&NAMES)?;
        let fresh = db.peer(0)?;
        for revision in target..=self.head() {
            self.verify(&fresh.snapshot_at(revision)?)?;
        }
        Ok(())
    }

    fn verify_held(&self, view: &Snapshot) -> Result<()> {
        if view.revision() >= self.db.as_ref().unwrap().floor()? {
            return self.verify(view);
        }
        let state = &self.states[view.revision() as usize];
        for collection in [RAW, NODE, TAG] {
            for id in IDS {
                match view.record(collection, id) {
                    Ok(record) => {
                        let expected = state.get(&(collection, id)).map(|r| r.version);
                        assert_eq!(record.map(|r| r.version), expected);
                    }
                    Err(error) => assert_eq!(error.to_string(), "revision forgotten"),
                }
            }
        }
        Ok(())
    }

    fn head(&self) -> u64 {
        self.states.len() as u64 - 1
    }

    fn finish(&self) -> Result<()> {
        let (db, remote) = (self.db.as_ref().unwrap(), self.remote.as_ref().unwrap());
        db.0.verify(&NAMES)?;
        for view in &self.held {
            self.verify_held(view)?;
        }
        for view in &self.held_remote {
            self.verify(view)?;
        }
        db.publish(&self.segments)?;
        assert_eq!(remote.sync()?, self.head());
        for revision in self.first..self.states.len() {
            self.verify(&remote.snapshot_at(revision as u64)?)?;
        }
        assert_eq!(published::verify(db, &self.segments)?.revision, self.head());
        Ok(())
    }
}

fn run(seeded: Vec<(Write, Expect)>, operations: Vec<Op>) -> Result<()> {
    let _disk = SimulatedDisk::install();
    let files = Scratch::new()?;
    let (segments, cache) = (files.0.join("segments"), files.0.join("peer"));
    let storage = Storage::default();
    let mut world = World {
        states: vec![State::new()],
        db: Some(open(&storage)?),
        storage,
        local: None,
        remote: None,
        held: vec![],
        held_remote: vec![],
        addr: ([127, 0, 0, 1], 0).into(),
        segments,
        cache,
        first: 0,
    };
    for write in seeded {
        world.commit(vec![write])?;
    }
    world.first = world.states.len() - 1;
    let db = world.db.as_ref().unwrap();
    db.checkpoint(&world.segments)?;
    world.local = Some(db.peer(4096)?);
    let server = SegmentServer::start(&world.segments)?;
    world.addr = server.addr();
    world.remote = Some(RemotePeer::connect(world.addr, &world.cache, 4096)?);
    for op in operations {
        world.step(op)?;
    }
    world.finish()
}

fn config() -> ProptestConfig {
    let mut config = ProptestConfig {
        failure_persistence: None,
        max_shrink_iters: 2000,
        ..ProptestConfig::default()
    };
    if std::env::var_os("PROPTEST_CASES").is_none() {
        config.cases = 48;
    }
    config
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn random_operations_match_the_model(
        seeded in proptest::collection::vec(write(vec![RAW, NODE, TAG]), 0..12),
        operations in proptest::collection::vec(operation(), 1..40),
    ) {
        run(seeded, operations).map_err(|e| TestCaseError::fail(e.to_string()))?;
    }
}
