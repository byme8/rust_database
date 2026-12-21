//! Run with cargo run --example discussions.
use rust_database::{Result, discussion::*};

fn main() -> Result<()> {
    let dir = std::env::temp_dir().join(format!("discussion-demo-{}", std::process::id()));
    std::fs::create_dir(&dir)?;
    let result = run(dir.join("board.redb"));
    std::fs::remove_dir_all(dir)?;
    result
}

fn run(path: std::path::PathBuf) -> Result<()> {
    let db = Discussions::open(&path)?;
    let alex = db.add_author("Alex", AuthorKind::Human)?;
    let agent = db.add_author("Reviewer", AuthorKind::Agent)?;
    let system = db.add_author("CI", AuthorKind::System)?;

    let design = db.start("Release plan", alex)?;
    let checks = db.start("Release checks", agent)?;
    db.link(design, checks, LinkKind::DependsOn)?;
    let question = db.post(design, alex, None, "Which checks are left?")?;
    let before = db.view();
    db.post(design, agent, Some(question), "Waiting for CI.")?;
    db.post(checks, system, None, "All tests passed.")?;
    assert!(before.replies(question, None, 10)?.is_empty());
    drop(before);
    drop(db);

    let db = Discussions::open(path)?;
    let view = db.view();
    for thread in [design, checks] {
        let topic = view.thread(thread)?.ok_or("missing thread")?;
        println!("\n{}", topic.title);
        for (_, link) in view.outgoing(thread, None, 10)? {
            let target = view.thread(link.to)?.ok_or("missing target")?;
            println!("  {:?} → {}", link.kind, target.title);
        }
        for (id, message) in view.messages(thread, None, 10)? {
            let author = view.author(message.author)?.ok_or("missing author")?;
            let reply = message
                .reply_to
                .map(|parent| format!(" ↳ #{}", parent.raw()))
                .unwrap_or_default();
            println!(
                "  #{} {} ({:?}){}: {}",
                id.raw(),
                author.name,
                author.kind,
                reply,
                message.text
            );
        }
    }
    Ok(())
}
