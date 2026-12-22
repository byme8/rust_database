use crate::{
    Database, Entity, Id, Peer, RemoteSnapshot, ReplicationWorker, Result, Snapshot,
    discussion::{Author, AuthorKind, LinkKind, Message, Thread, ThreadLink},
};
use std::path::Path;

/// Append-only discussion history. The database allocates IDs in commit order per collection.
pub struct Discussions {
    db: Database,
    peer: Peer,
}

impl Discussions {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let db = Database::builder()
            .collection::<Author>()
            .collection::<Thread>()
            .collection::<Message>()
            .collection::<ThreadLink>()
            .open(path)?;
        let peer = db.peer(8 * 1024 * 1024)?;
        Ok(Self { db, peer })
    }

    pub fn view(&self) -> BoardView {
        let _ = self.peer.sync();
        BoardView(View::Local(self.peer.snapshot()))
    }

    pub fn publish_in_background(
        &self,
        path: impl AsRef<Path>,
        interval: std::time::Duration,
    ) -> Result<ReplicationWorker> {
        self.db.publish_in_background(path, interval)
    }

    fn add<T: Entity>(&self, value: T) -> Result<Id<T>> {
        let id = self.db.collection::<T>()?.create(0, &value)?;
        self.peer.sync()?;
        Ok(id)
    }

    pub fn add_author(&self, name: &str, kind: AuthorKind) -> Result<Id<Author>> {
        self.add(Author {
            name: name.into(),
            kind,
        })
    }

    pub fn start(&self, title: &str, creator: Id<Author>) -> Result<Id<Thread>> {
        self.add(Thread {
            title: title.into(),
            creator,
        })
    }

    /// Make the thread and its opening message visible at the same revision.
    pub fn start_with_message(
        &self,
        title: &str,
        creator: Id<Author>,
        text: &str,
    ) -> Result<(Id<Thread>, Id<Message>)> {
        let (_, ids) = self.db.transaction_with(|tx| {
            let thread = tx.collection::<Thread>()?.create(
                0,
                &Thread {
                    title: title.into(),
                    creator,
                },
            )?;
            let message = tx.collection::<Message>()?.create(
                0,
                &Message {
                    thread,
                    author: creator,
                    reply_to: None,
                    text: text.into(),
                },
            )?;
            Ok((thread, message))
        })?;
        self.peer.sync()?;
        Ok(ids)
    }

    pub fn post(
        &self,
        thread: Id<Thread>,
        author: Id<Author>,
        reply_to: Option<Id<Message>>,
        text: &str,
    ) -> Result<Id<Message>> {
        if let Some(parent) = reply_to {
            let message = self
                .view()
                .message(parent)?
                .ok_or("reply target does not exist")?;
            if message.thread != thread {
                return Err("reply belongs to another thread".into());
            }
        }
        self.add(Message {
            thread,
            author,
            reply_to,
            text: text.into(),
        })
    }

    pub fn link(&self, from: Id<Thread>, to: Id<Thread>, kind: LinkKind) -> Result<Id<ThreadLink>> {
        self.add(ThreadLink { from, to, kind })
    }
}

#[derive(Clone)]
pub struct BoardView(View);

#[derive(Clone)]
enum View {
    Local(Snapshot),
    Remote(RemoteSnapshot),
}

impl From<RemoteSnapshot> for BoardView {
    fn from(snapshot: RemoteSnapshot) -> Self {
        Self(View::Remote(snapshot))
    }
}

impl View {
    fn revision(&self) -> u64 {
        match self {
            Self::Local(v) => v.revision(),
            Self::Remote(v) => v.revision(),
        }
    }
    fn resolve<T: Entity>(&self, id: Id<T>) -> Result<Option<T>> {
        match self {
            Self::Local(v) => v.resolve(id),
            Self::Remote(v) => v.resolve(id),
        }
    }
    fn related<S: Entity, T: Entity>(
        &self,
        field: &'static str,
        target: Id<T>,
        after: Option<u64>,
        limit: usize,
    ) -> Result<Vec<Id<S>>> {
        match self {
            Self::Local(v) => v.related(field, target, after, limit),
            Self::Remote(v) => v.related(field, target, after, limit),
        }
    }
}

impl BoardView {
    pub fn revision(&self) -> u64 {
        self.0.revision()
    }
    pub fn author(&self, id: Id<Author>) -> Result<Option<Author>> {
        self.0.resolve(id)
    }
    pub fn thread(&self, id: Id<Thread>) -> Result<Option<Thread>> {
        self.0.resolve(id)
    }
    pub fn message(&self, id: Id<Message>) -> Result<Option<Message>> {
        self.0.resolve(id)
    }

    fn page<S: Entity, T: Entity>(
        &self,
        field: &'static str,
        target: Id<T>,
        after: Option<u64>,
        limit: usize,
    ) -> Result<Vec<(Id<S>, S)>> {
        self.0
            .related::<S, T>(field, target, after, limit)?
            .into_iter()
            .map(|id| {
                let record = self.0.resolve(id)?.ok_or("dangling reverse index entry")?;
                Ok((id, record))
            })
            .collect()
    }

    pub fn started_by(
        &self,
        author: Id<Author>,
        after: Option<u64>,
        limit: usize,
    ) -> Result<Vec<(Id<Thread>, Thread)>> {
        self.page("creator", author, after, limit)
    }
    pub fn messages(
        &self,
        thread: Id<Thread>,
        after: Option<u64>,
        limit: usize,
    ) -> Result<Vec<(Id<Message>, Message)>> {
        self.page("thread", thread, after, limit)
    }
    pub fn by_author(
        &self,
        author: Id<Author>,
        after: Option<u64>,
        limit: usize,
    ) -> Result<Vec<(Id<Message>, Message)>> {
        self.page("author", author, after, limit)
    }
    pub fn replies(
        &self,
        message: Id<Message>,
        after: Option<u64>,
        limit: usize,
    ) -> Result<Vec<(Id<Message>, Message)>> {
        self.page("reply_to", message, after, limit)
    }
    pub fn incoming(
        &self,
        thread: Id<Thread>,
        after: Option<u64>,
        limit: usize,
    ) -> Result<Vec<(Id<ThreadLink>, ThreadLink)>> {
        self.page("to", thread, after, limit)
    }
    pub fn outgoing(
        &self,
        thread: Id<Thread>,
        after: Option<u64>,
        limit: usize,
    ) -> Result<Vec<(Id<ThreadLink>, ThreadLink)>> {
        self.page("from", thread, after, limit)
    }
}
