use rust_database::{Database, Result};
use std::{fs, time::Instant};
fn main() -> Result<()> {
    let dir = std::env::temp_dir().join(format!("publication-{}", std::process::id()));
    fs::create_dir(&dir)?;
    let db = Database::open(dir.join("writer"), 16 << 20)?;
    let path = dir.join("segments");
    for (start, end) in [(0u64, 500), (500, 600)] {
        let t = Instant::now();
        for i in start..end {
            let mut record = [42; 100];
            record[..8].copy_from_slice(&i.to_le_bytes());
            db.insert(i, i % 5, &record)?;
        }
        let commits = t.elapsed();
        let t = Instant::now();
        db.publish(&path)?;
        let publish = t.elapsed();
        let mut bytes = 0;
        let mut files = 0;
        for file in fs::read_dir(path.join("blocks"))? {
            bytes += file?.metadata()?.len();
            files += 1;
        }
        println!(
            "{} records: commit {commits:?}, publish {publish:?}, cumulative {files} files, {bytes} bytes",
            end - start
        );
    }
    drop(db);
    fs::remove_dir_all(dir)?;
    Ok(())
}
