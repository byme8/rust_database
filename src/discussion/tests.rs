use super::*;

fn check<T: Entity + Eq + std::fmt::Debug>(value: T) -> Result<()> {
    let mut bytes = value.encode()?;
    assert_eq!(T::decode(&bytes)?, value);
    assert!(T::decode(&bytes[..2]).is_err());
    bytes[0] = 2;
    assert!(T::decode(&bytes).is_err());
    Ok(())
}

#[test]
fn round_trip_discussion_records() -> Result<()> {
    for kind in [AuthorKind::Human, AuthorKind::Agent, AuthorKind::System] {
        check(Author {
            kind,
            name: "Олена".into(),
        })?;
    }
    check(Thread {
        title: "Roadmap".into(),
        creator: Id::new(0),
    })?;
    for reply_to in [None, Some(Id::new(u64::MAX))] {
        check(Message {
            thread: Id::new(5),
            author: Id::new(7),
            reply_to,
            text: "One\nTwo\0Three".into(),
        })?;
    }
    for kind in [LinkKind::Fork, LinkKind::Related, LinkKind::DependsOn] {
        check(ThreadLink {
            from: Id::new(10),
            to: Id::new(11),
            kind,
        })?;
    }
    Ok(())
}

#[test]
fn malformed_and_invalid_values_fail() -> Result<()> {
    assert!(Author::decode(&[1, b'A', 0, b'a']).is_err());
    assert!(Author::decode(&[1, b'A', 1, 255]).is_err());
    assert!(
        Author {
            name: " ".into(),
            kind: AuthorKind::System
        }
        .encode()
        .is_err()
    );
    assert!(
        Thread {
            title: "".into(),
            creator: Id::new(0)
        }
        .encode()
        .is_err()
    );
    let mut message = Message {
        thread: Id::new(5),
        author: Id::new(7),
        reply_to: None,
        text: "  ".into(),
    };
    assert!(message.encode().is_err());
    message.text = "ok".into();
    let mut raw = message.encode()?;
    raw[2] = 1;
    assert!(Message::decode(&raw).is_err());
    raw[2] = 2;
    assert!(Message::decode(&raw).is_err());
    let mut link = ThreadLink {
        from: Id::new(5),
        to: Id::new(6),
        kind: LinkKind::Fork,
    };
    let mut raw = link.encode()?;
    raw.push(0);
    assert!(ThreadLink::decode(&raw).is_err());
    raw.pop();
    raw[11] = 5;
    assert!(ThreadLink::decode(&raw).is_err());
    link.to = link.from;
    assert!(link.encode().is_err());
    Ok(())
}
