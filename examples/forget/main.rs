mod bulk;
mod erase;
mod history;
mod stop;

use rust_database::Result;
use std::{fs, path::Path};

fn run(dir: &Path) -> Result<()> {
    println!("== history ==");
    history::run(dir)?;
    println!("\n== forgotten bytes ==");
    erase::run(&dir.join("papers.redb"))?;
    println!("\n== 100 MB written, deleted and forgotten ==");
    bulk::run(&dir.join("bulk.redb"))?;
    println!("\n== a shrink stopped in the middle ==");
    stop::run(&dir.join("stop.redb"))
}

fn main() -> Result<()> {
    let dir = std::env::temp_dir().join(format!("forget-example-{}", std::process::id()));
    fs::create_dir(&dir)?;
    let result = run(&dir);
    fs::remove_dir_all(&dir)?;
    result
}
