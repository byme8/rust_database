//! A local writer and a read-only peer sharing only the loopback protocol.
use rust_database::{
    RemotePeer, Result, SegmentServer,
    discussion::{AuthorKind, BoardView, Discussions},
};
use std::{path::Path, time::Duration};

fn main() -> Result<()> {
    let root = std::env::temp_dir().join(format!("live-board-{}", std::process::id()));
    std::fs::create_dir(&root)?;
    let result = run(&root);
    std::fs::remove_dir_all(root)?;
    result
}

fn run(root: &Path) -> Result<()> {
    let published = root.join("segments");
    let cache = root.join("desktop");
    let interval = Duration::from_millis(50);
    let topic;
    {
        let writer = Discussions::open(root.join("board.redb"))?;
        let alex = writer.add_author("Alex", AuthorKind::Human)?;
        let reviewer = writer.add_author("Reviewer", AuthorKind::Agent)?;
        topic = writer.start("Release plan", alex)?;
        let question = writer.post(topic, alex, None, "Ready to ship?")?;

        let _publisher = writer.publish_in_background(&published, interval)?;
        let server = SegmentServer::start(&published)?;
        let peer = RemotePeer::connect(server.addr(), &cache, 1024 * 1024)?;
        let follower = peer.follow(interval)?;
        let before = BoardView::from(peer.snapshot());

        writer.post(topic, reviewer, Some(question), "Tests passed.")?;
        follower.wait_until(writer.view().revision(), Duration::from_secs(5))?;
        let latest = BoardView::from(peer.snapshot());
        assert!(before.replies(question, None, 5)?.is_empty());
        println!(
            "Observed revision {} → {}",
            before.revision(),
            latest.revision()
        );
        for (_, message) in latest.messages(topic, None, 25)? {
            let author = latest.author(message.author)?.ok_or("missing author")?;
            println!("{}: {}", author.name, message.text);
        }
        println!("Downloaded {} blocks", peer.fetches());
    }
    let offline = RemotePeer::offline(&cache, 0)?;
    let view = BoardView::from(offline.snapshot());
    println!(
        "Offline messages: {}",
        view.messages(topic, None, 25)?.len()
    );
    Ok(())
}
