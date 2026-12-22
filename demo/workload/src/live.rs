use super::{Activity, CHUNK, Inbox, Post, Stats, Summary, Transcript};
use rust_database::{Entity, Id, Query, Reader, Result};
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

const AUTHOR: &str = "You";
const PREVIEW: usize = 160;

#[derive(Entity, Serialize, Deserialize)]
#[entity(name = "replies", descending(newest = (thread, position)))]
pub(crate) struct Reply {
    thread: Id<Activity>,
    position: u64,
    author: String,
    text: String,
    time: u64,
}

fn newest(thread: u64) -> Query<Reply> {
    Query::range("newest", Id::<Activity>::new(thread), ..=u64::MAX)
}

impl Inbox {
    pub fn refresh(&mut self) -> Result<bool> {
        let revision = self.peer.sync()?;
        if revision == self.view.revision() {
            return Ok(false);
        }
        self.view = self.peer.snapshot();
        self.stats = self
            .view
            .collection::<Stats>()?
            .get(1)?
            .ok_or("missing statistics")?;
        Ok(true)
    }

    fn change(
        &mut self,
        thread: u64,
        edit: impl FnOnce(&mut Summary, &mut Stats) -> Option<String>,
    ) -> Result<()> {
        self.refresh()?;
        let id = Id::<Activity>::new(thread);
        let (version, mut activity) = self.view.versioned(id)?.ok_or("missing summary")?;
        let (stats_version, mut stats) = self
            .view
            .versioned(Id::<Stats>::new(1))?
            .ok_or("missing statistics")?;
        let position = self.replies(thread)? as u64;
        let text = edit(&mut activity.0, &mut stats);
        self.db.transaction(|tx| {
            if let Some(text) = text {
                let reply = Reply {
                    thread: id,
                    position,
                    author: activity.0.author.clone(),
                    text,
                    time: activity.0.latest,
                };
                tx.collection::<Reply>()?.create(0, &reply)?;
            }
            tx.collection::<Activity>()?
                .update(thread, version, 0, &activity)?;
            tx.collection::<Stats>()?
                .update(1, stats_version, 0, &stats)
        })?;
        self.refresh()?;
        Ok(())
    }

    pub fn reply(&mut self, thread: u64, text: &str) -> Result<()> {
        let text = text.trim();
        if text.is_empty() {
            return Err("write a reply first".into());
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        self.change(thread, |row, stats| {
            row.latest = now.max(row.latest + 1);
            row.count += 1;
            row.author = AUTHOR.into();
            row.preview = text.chars().take(PREVIEW).collect();
            stats.active += u64::from(row.settled);
            row.settled = false;
            stats.messages += 1;
            stats.bytes += text.len() as u64;
            Some(text.to_owned())
        })
    }

    pub fn set_settled(&mut self, thread: u64, settled: bool) -> Result<()> {
        self.change(thread, |row, stats| {
            if row.settled != settled {
                row.settled = settled;
                stats.active = if settled {
                    stats.active - 1
                } else {
                    stats.active + 1
                };
            }
            None
        })
    }

    fn replies(&self, thread: u64) -> Result<usize> {
        let last = newest(thread).page(&self.view, None, 1)?.rows.pop();
        Ok(last.map_or(0, |row| row.value.position as usize + 1))
    }

    pub fn read(&self, row: &Summary, page: usize) -> Result<Vec<Post>> {
        if page >= row.count.div_ceil(CHUNK) {
            return Err("invalid transcript page".into());
        }
        let replies = self.replies(row.thread)?;
        let start = page * CHUNK;
        let end = (start + CHUNK).min(row.count);
        let mut posts = Vec::with_capacity(end - start);
        if start < replies {
            let highest = (replies - start - 1) as u64;
            let recent =
                Query::<Reply>::range("newest", Id::<Activity>::new(row.thread), ..=highest);
            for found in recent.page(&self.view, None, end - start)?.rows {
                posts.push(Post {
                    author: found.value.author,
                    text: found.value.text,
                    time: found.value.time,
                    trace: String::new(),
                });
            }
        }
        while start + posts.len() < end {
            let offset = start + posts.len() - replies;
            let chunk = self
                .view
                .collection::<Transcript>()?
                .get(row.thread * 256 + (offset / CHUNK) as u64)?
                .ok_or("missing transcript")?;
            let before = posts.len();
            posts.extend(
                chunk
                    .0
                    .into_iter()
                    .skip(offset % CHUNK)
                    .take(end - start - before),
            );
            if posts.len() == before {
                return Err("incomplete transcript".into());
            }
        }
        Ok(posts)
    }
}
