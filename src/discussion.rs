//! Discussion records with typed references and stable on-disk tags.
pub use crate::board::{BoardView, Discussions};
use crate::{Entity, Id, Link, Result};
use std::io::Read;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum AuthorKind {
    Human = 1,
    Agent = 2,
    System = 3,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Author {
    pub name: String,
    pub kind: AuthorKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    pub title: String,
    pub creator: Id<Author>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub thread: Id<Thread>,
    pub author: Id<Author>,
    pub reply_to: Option<Id<Message>>,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum LinkKind {
    Fork = 1,
    Related = 2,
    DependsOn = 3,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadLink {
    pub from: Id<Thread>,
    pub to: Id<Thread>,
    pub kind: LinkKind,
}

// Version 1 uses fixed-width little-endian IDs and a trailing UTF-8 field.
// Check lengths before reading IDs, including the optional parent message.
fn id<T>(bytes: &mut &[u8]) -> Result<Id<T>> {
    let mut raw = [0; 8];
    bytes.read_exact(&mut raw)?;
    Ok(Id::new(u64::from_le_bytes(raw)))
}

fn text(bytes: &[u8]) -> Result<&str> {
    let value = std::str::from_utf8(bytes)?;
    if value.trim().is_empty() {
        return Err("discussion text cannot be blank".into());
    }
    Ok(value)
}

fn with_text(mut header: Vec<u8>, value: &str) -> Result<Vec<u8>> {
    header.extend_from_slice(text(value.as_bytes())?.as_bytes());
    Ok(header)
}

impl Entity for Author {
    const NAME: &'static str = "authors";
    fn encode(&self) -> Result<Vec<u8>> {
        with_text(vec![1, b'A', self.kind as u8], &self.name)
    }
    fn decode(bytes: &[u8]) -> Result<Self> {
        let [1, b'A', kind, name @ ..] = bytes else {
            return Err("invalid author header".into());
        };
        let kind = match kind {
            1 => AuthorKind::Human,
            2 => AuthorKind::Agent,
            3 => AuthorKind::System,
            _ => return Err("unknown author kind".into()),
        };
        Ok(Self {
            kind,
            name: text(name)?.into(),
        })
    }
}

impl Entity for Thread {
    const NAME: &'static str = "threads";
    fn encode(&self) -> Result<Vec<u8>> {
        let mut header = vec![1, b'T'];
        header.extend(self.creator.raw().to_le_bytes());
        with_text(header, &self.title)
    }
    fn decode(bytes: &[u8]) -> Result<Self> {
        let mut rest = bytes
            .strip_prefix(&[1, b'T'])
            .ok_or("invalid thread header")?;
        Ok(Self {
            creator: id(&mut rest)?,
            title: text(rest)?.into(),
        })
    }
    fn links(&self) -> Vec<Link> {
        vec![Link::new("creator", self.creator)]
    }
}

impl Entity for Message {
    const NAME: &'static str = "messages";
    fn encode(&self) -> Result<Vec<u8>> {
        let mut header = vec![1, b'M', self.reply_to.is_some() as u8];
        header.extend(self.thread.raw().to_le_bytes());
        header.extend(self.author.raw().to_le_bytes());
        if let Some(reply) = self.reply_to {
            header.extend(reply.raw().to_le_bytes());
        }
        with_text(header, &self.text)
    }
    fn decode(bytes: &[u8]) -> Result<Self> {
        let mut rest = bytes
            .strip_prefix(&[1, b'M'])
            .ok_or("invalid message header")?;
        let flag = rest.split_off_first().ok_or("missing reply flag")?;
        let thread = id(&mut rest)?;
        let author = id(&mut rest)?;
        let reply_to = match flag {
            0 => None,
            1 => Some(id(&mut rest)?),
            _ => return Err("unknown reply flag".into()),
        };
        Ok(Self {
            thread,
            author,
            reply_to,
            text: text(rest)?.into(),
        })
    }
    fn links(&self) -> Vec<Link> {
        let mut links = vec![
            Link::new("thread", self.thread),
            Link::new("author", self.author),
        ];
        if let Some(parent) = self.reply_to {
            links.push(Link::new("reply_to", parent));
        }
        links
    }
}

impl ThreadLink {
    fn validate(&self) -> Result<()> {
        if self.from == self.to {
            return Err("a thread cannot link to itself".into());
        }
        Ok(())
    }
}

impl Entity for ThreadLink {
    const NAME: &'static str = "thread_links";
    fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut bytes = vec![1, b'L', self.kind as u8];
        bytes.extend(self.from.raw().to_le_bytes());
        bytes.extend(self.to.raw().to_le_bytes());
        Ok(bytes)
    }
    fn decode(bytes: &[u8]) -> Result<Self> {
        let mut rest = bytes
            .strip_prefix(&[1, b'L'])
            .ok_or("invalid thread link header")?;
        let kind = match rest.split_off_first() {
            Some(1) => LinkKind::Fork,
            Some(2) => LinkKind::Related,
            Some(3) => LinkKind::DependsOn,
            _ => return Err("unknown thread link kind".into()),
        };
        let link = Self {
            kind,
            from: id(&mut rest)?,
            to: id(&mut rest)?,
        };
        if !rest.is_empty() {
            return Err("trailing bytes after thread link".into());
        }
        link.validate()?;
        Ok(link)
    }
    fn links(&self) -> Vec<Link> {
        vec![Link::new("from", self.from), Link::new("to", self.to)]
    }
}

#[cfg(test)]
mod tests;
