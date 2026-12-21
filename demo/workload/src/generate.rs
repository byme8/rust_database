use super::*;
use std::{
    fmt::Write,
    time::{SystemTime, UNIX_EPOCH},
};
const PEOPLE: [&str; 6] = [
    "Maya Patel",
    "Alex Chen",
    "Sam Wilson",
    "Priya Das",
    "Kai Morgan",
    "Robin Lee",
];
const AREAS: [&str; 12] = [
    "checkout",
    "mobile sync",
    "email delivery",
    "search",
    "inventory",
    "authentication",
    "billing",
    "CSV export",
    "image processing",
    "notifications",
    "webhooks",
    "analytics",
];
const ISSUES: [&str; 8] = [
    "Retry storm in",
    "Slow responses from",
    "Duplicate events in",
    "Timeouts during",
    "Queue backlog in",
    "Cache misses in",
    "Rate limits on",
    "Failed deploy for",
];

fn conversation(id: u64, latest: u64, settled: bool) -> Vec<Post> {
    let area = AREAS[id as usize % 12];
    let owner = PEOPLE[id as usize % 6];
    let reviewer = PEOPLE[(id as usize + 1) % 6];
    let mut posts = Vec::new();
    let rounds = 2 + id as usize % 7;
    for round in 0..rounds {
        let build = 1000 + id * 10 + round as u64;
        let texts = [
            (
                owner,
                if round == 0 {
                    format!("Can you check {area}? We started seeing failures after build {build}.")
                } else {
                    format!(
                        "Build {build} is on staging. Please repeat the test with {} workers.",
                        8 << round
                    )
                },
            ),
            (
                "Atlas · Agent",
                format!(
                    "I replayed {} requests against {area}. The slowest path is waiting on the connection pool. I've attached the sample below.",
                    400 * (round + 1)
                ),
            ),
            (
                "Runner · System",
                format!(
                    "Run {build} completed in {} seconds. {} retries, no dropped events.",
                    42 + round,
                    rounds - round - 1
                ),
            ),
            (
                reviewer,
                if round + 1 == rounds && settled {
                    "Confirmed on staging. Error rate is back to baseline. Closing this thread."
                        .into()
                } else {
                    format!(
                        "The median looks good. Can we verify the tail latency above {} requests per second?",
                        250 * (round + 1)
                    )
                },
            ),
        ];
        for (author, text) in texts {
            posts.push(Post {
                author: author.into(),
                text,
                time: 0,
                trace: String::new(),
            });
        }
    }
    let n = posts.len();
    for (i, post) in posts.iter_mut().enumerate() {
        post.time = latest - (n - i - 1) as u64 * (75 + id % 200);
        if i % 4 == 1 {
            // Real bytes in the transcript, separate from the list projection.
            let target = (32768 + (id * 7919 % 65536) as usize) / rounds;
            while post.trace.len() < target {
                let seq = post.trace.len() as u64;
                writeln!(post.trace,"req={id:06}-{i:02}-{seq:05} service={area} region=eu-{} worker={} status={} duration={}ms queue={}ms",1+id%3,seq%32,if seq.is_multiple_of(17){503}else{200},(seq*13+id)%950,(seq+id)%210).unwrap();
            }
        }
    }
    posts.reverse();
    posts
}

pub fn seed(path: &Path, threads: u64) -> Result<Stats> {
    if threads == 0 || threads > 1_000_000 {
        return Err("expected 1..=1000000 threads".into());
    }
    let temp = path.with_extension("partial.redb");
    if path.exists() || temp.exists() {
        return Err("choose a fresh fixture path".into());
    }
    let db = database(&temp)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let mut stats = Stats {
        threads,
        active: 0,
        messages: 0,
        bytes: 0,
        now,
    };
    for start in (0..threads).step_by(64) {
        db.transaction(|tx| {
            for i in start..(start + 64).min(threads) {
                let id = i + 1;
                // Permute creation order. Timestamp ties use thread ID.
                let age = (i * 104729 % threads) / 2 * 900;
                let latest = now - age;
                let settled = (i * 37 % 100) >= 3;
                let posts = conversation(id, latest, settled);
                let title = format!(
                    "{} {} · #{}",
                    ISSUES[(i / 12 % 8) as usize],
                    AREAS[id as usize % 12],
                    id
                );
                let row = Summary {
                    thread: id,
                    title,
                    latest,
                    settled,
                    count: posts.len(),
                    preview: posts[0].text.clone(),
                    author: posts[0].author.clone(),
                };
                let sort_key = ((u32::MAX as u64 - latest) << 32) | id;
                tx.collection::<Summary>()?
                    .insert(sort_key, settled as u64, &row)?;
                stats.active += u64::from(!settled);
                stats.messages += posts.len() as u64;
                stats.bytes += posts
                    .iter()
                    .map(|p| (p.text.len() + p.trace.len()) as u64)
                    .sum::<u64>();
                for (page, chunk) in posts.chunks(CHUNK).enumerate() {
                    tx.collection::<Transcript>()?.insert(
                        id * 256 + page as u64,
                        id,
                        &Transcript(chunk.to_vec()),
                    )?;
                }
            }
            Ok(())
        })?;
        if start % 2048 == 0 {
            eprintln!("Imported {start}/{threads}");
        }
    }
    db.collection::<Stats>()?.insert(1, 0, &stats)?;
    drop(db);
    std::fs::rename(temp, path)?;
    Ok(stats)
}
