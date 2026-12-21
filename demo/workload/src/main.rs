use rust_database::Result;
use std::{
    hint::black_box,
    path::Path,
    time::{Duration, Instant},
};
use thread_workload::*;

fn measured<T>(f: impl FnOnce() -> Result<T>) -> Result<(T, Duration)> {
    let t = Instant::now();
    let x = black_box(f()?);
    Ok((x, t.elapsed()))
}

fn report(name: &str, times: &mut [Duration]) {
    times.sort();
    println!(
        "{name:22} n={:3}  median {:8.1} µs   p95 {:8.1} µs",
        times.len(),
        times[times.len() / 2].as_secs_f64() * 1e6,
        times[(times.len() * 95).div_ceil(100) - 1].as_secs_f64() * 1e6
    );
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    let path = Path::new(
        args.get(1)
            .ok_or("provide fixture path and optional new thread count")?,
    );
    if let Some(n) = args.get(2) {
        seed(path, n.parse()?)?;
    }
    let (inbox, open) = measured(|| Inbox::open(path))?;
    let (active, list) = measured(|| inbox.list(false, None))?;
    let top = active.rows.first().ok_or("empty inbox")?;
    let (messages, read) = measured(|| inbox.read(top, 0))?;
    assert_eq!(messages[0].time, top.latest);
    let (_, toggle) = measured(|| inbox.list(true, None))?;
    println!("{:?}, file {} bytes", inbox.stats, path.metadata()?.len());
    println!(
        "First use: open {open:?}, active {list:?}, latest {read:?}, include settled {toggle:?}"
    );
    let mut actions: [Vec<Duration>; 5] = Default::default();
    let mut cursor = None;
    for _ in 0..100 {
        let (page, t) = measured(|| inbox.list(true, cursor))?;
        actions[0].push(t);
        cursor = page.next;
        let row = &page.rows[0];
        let (_, t) = measured(|| inbox.read(row, 0))?;
        actions[1].push(t);
        let (_, t) = measured(|| inbox.read(row, 1))?;
        actions[2].push(t);
        let (_, t) = measured(|| inbox.list(false, None))?;
        actions[3].push(t);
        let (_, t) = measured(|| inbox.list(true, None))?;
        actions[4].push(t);
    }
    for (label, samples) in [
        "All threads page",
        "Latest six messages",
        "Previous six messages",
        "Return to active",
        "Show settled",
    ]
    .into_iter()
    .zip(&mut actions)
    {
        report(label, samples);
    }
    println!("Peer {:?}", inbox.peer.stats());
    Ok(())
}
