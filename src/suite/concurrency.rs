use super::{
    NAMES, NODE, Random, Scratch, Storage, TAG,
    model::{self, State, View, Write},
    open,
};
use crate::{Database, Record, RemotePeer, Result, SegmentServer};
use std::{
    sync::{
        Barrier, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

const IDS: [u64; 5] = [1, 2, 3, 4, 5];
type History = Vec<(u64, Vec<Write>)>;

fn seed(db: &Database) -> Result<History> {
    let writes: Vec<_> = [NODE, TAG]
        .into_iter()
        .flat_map(|collection| {
            IDS.map(|id| Write {
                collection,
                id,
                ..Write::default()
            })
        })
        .collect();
    Ok(vec![(model::commit(db, &writes)?, writes)])
}

fn writer(db: &Database, seed: u64, commits: usize, log: &Mutex<History>) -> Result<()> {
    let mut random = Random(seed);
    let peer = db.peer(4096)?;
    let mut done = 0;
    while done < commits {
        peer.sync()?;
        let view = peer.snapshot();
        let first = random.next() % 5;
        let mut writes = Vec::new();
        for offset in 0..=random.next() % 3 {
            let collection = if random.next().is_multiple_of(3) {
                TAG
            } else {
                NODE
            };
            let id = IDS[((first + offset) % 5) as usize];
            let current = view.record(collection, id)?.ok_or("seed missing")?;
            writes.push(Write {
                collection,
                id,
                group: random.next() % 3,
                expected: Some(current.version),
                parent: Some(IDS[(random.next() % 5) as usize]),
                tag: Some(IDS[(random.next() % 5) as usize]),
                text: random.next().to_be_bytes().to_vec(),
            });
        }
        if let Ok(revision) = model::commit(db, &writes) {
            assert!(revision > view.at());
            assert!(peer.sync()? >= revision, "own commit is not visible");
            log.lock().unwrap().push((revision, writes));
            done += 1;
        }
    }
    Ok(())
}

fn read_all(view: &impl View) -> Result<Vec<Option<Record>>> {
    let mut records = Vec::new();
    for collection in [NODE, TAG] {
        for id in IDS {
            records.push(view.record(collection, id)?);
        }
    }
    Ok(records)
}

type Observed<V> = Vec<(V, Vec<Option<Record>>)>;

fn observe<V: View>(next: impl Fn() -> Result<V>, stop: &AtomicBool) -> Result<Observed<V>> {
    let mut seen: Observed<V> = Vec::new();
    loop {
        let finished = stop.load(Ordering::Acquire);
        let view = next()?;
        if let Some((last, _)) = seen.last() {
            assert!(view.at() >= last.at(), "revision went backwards");
        }
        if seen.last().is_none_or(|(last, _)| last.at() != view.at()) {
            let records = read_all(&view)?;
            seen.push((view, records));
        }
        if finished {
            return Ok(seen);
        }
    }
}

fn replay(mut log: History) -> Result<Vec<State>> {
    log.sort_by_key(|entry| entry.0);
    let mut states = vec![State::new()];
    for (revision, writes) in log {
        assert_eq!(revision as usize, states.len(), "revision gap or duplicate");
        let next = model::apply(states.last().unwrap(), &writes)?;
        states.push(next.expect("a stale write was accepted"));
    }
    Ok(states)
}

fn explain<V: View>(seen: Observed<V>, states: &[State]) -> Result<()> {
    assert!(!seen.is_empty());
    for (view, first_read) in seen {
        assert_eq!(read_all(&view)?, first_read, "snapshot changed");
        model::check(&view, &states[view.at() as usize], &IDS, 3)?;
    }
    Ok(())
}

// TEST_POINT: Jepsen checks that one serial order explains every write and every read.
#[test]
fn concurrent_reads_and_writes_have_one_serial_order() -> Result<()> {
    let db = open(&Storage::default())?;
    let log = Mutex::new(seed(&db)?);
    let stop = AtomicBool::new(false);
    let shared = db.peer(8192)?;
    let seen = thread::scope(|scope| -> Result<_> {
        let readers: Vec<_> = (0..3)
            .map(|_| {
                scope.spawn(|| {
                    let next = || {
                        shared.sync()?;
                        Ok(shared.snapshot())
                    };
                    observe(next, &stop)
                })
            })
            .collect();
        let (db, log) = (&db, &log);
        let writers: Vec<_> = (0..6)
            .map(|n| scope.spawn(move || writer(db, n, 60, log)))
            .collect();
        let results: Vec<_> = writers.into_iter().map(|w| w.join()).collect();
        stop.store(true, Ordering::Release);
        for result in results {
            result.unwrap()?;
        }
        readers
            .into_iter()
            .map(|r| r.join().unwrap())
            .collect::<Result<Vec<_>>>()
    })?;
    let states = replay(log.into_inner()?)?;
    assert_eq!(states.len(), 362);
    for observed in seen {
        explain(observed, &states)?;
    }
    db.0.verify(&NAMES)
}

#[test]
fn followers_observe_the_same_serial_order_as_the_writer() -> Result<()> {
    let files = Scratch::new()?;
    let path = files.0.join("segments");
    let interval = Duration::from_millis(5);
    let db = open(&Storage::default())?;
    let log = Mutex::new(seed(&db)?);
    let publisher = db.publish_in_background(&path, interval)?;
    let server = SegmentServer::start(&path)?;
    let peers =
        ["a", "b"].map(|name| RemotePeer::connect(server.addr(), &files.0.join(name), 1 << 20));
    let stop = AtomicBool::new(false);
    let seen = thread::scope(|scope| -> Result<_> {
        let mut readers = Vec::new();
        let mut followers = Vec::new();
        for peer in &peers {
            let peer = peer.as_ref().map_err(|e| e.to_string())?;
            followers.push(peer.follow(interval)?);
            let stop = &stop;
            readers.push(scope.spawn(move || observe(|| Ok(peer.snapshot()), stop)));
        }
        let (db, log) = (&db, &log);
        let writers: Vec<_> = (0..3)
            .map(|n| scope.spawn(move || writer(db, n, 6, log)))
            .collect();
        let results: Vec<_> = writers.into_iter().map(|w| w.join()).collect();
        let arrived: Result<Vec<_>> = followers
            .iter()
            .map(|f| f.wait_until(19, Duration::from_secs(20)))
            .collect();
        stop.store(true, Ordering::Release);
        for result in results {
            result.unwrap()?;
        }
        arrived?;
        readers
            .into_iter()
            .map(|r| r.join().unwrap())
            .collect::<Result<Vec<_>>>()
    })?;
    assert_eq!(publisher.last_error(), None);
    let states = replay(log.into_inner()?)?;
    for observed in seen {
        assert_eq!(observed.last().unwrap().0.at(), 19);
        explain(observed, &states)?;
    }
    Ok(())
}

#[test]
fn exactly_one_racing_update_of_a_version_wins() -> Result<()> {
    let db = open(&Storage::default())?;
    let mut version = db.insert(1, 0, b"start")?;
    let barrier = Barrier::new(8);
    for _ in 0..50 {
        let race = |n: u8| {
            barrier.wait();
            db.update(1, version, 0, &[n]).ok()
        };
        let race = &race;
        let results: Vec<_> = thread::scope(|scope| {
            let racers: Vec<_> = (0..8).map(|n| scope.spawn(move || race(n))).collect();
            racers.into_iter().map(|r| r.join().unwrap()).collect()
        });
        let won: Vec<_> = results.into_iter().flatten().collect();
        assert_eq!(won, [version + 1]);
        version = won[0];
    }
    Ok(())
}

// TEST_POINT: Jepsen's grant workload. Documents current behaviour, pending a decision.
#[test]
fn write_skew_between_different_records_is_not_prevented() -> Result<()> {
    let db = open(&Storage::default())?;
    let approved = db.insert(1, 0, b"no")?;
    let denied = db.insert(2, 0, b"no")?;
    let view = db.peer(0)?.snapshot();
    assert_eq!(view.get(1)?.unwrap().body, b"no");
    assert_eq!(view.get(2)?.unwrap().body, b"no");
    db.update(1, approved, 0, b"yes")?;
    db.update(2, denied, 0, b"yes")?;
    let view = db.peer(0)?.snapshot();
    assert_eq!(view.get(1)?.unwrap().body, b"yes");
    assert_eq!(view.get(2)?.unwrap().body, b"yes");
    Ok(())
}
