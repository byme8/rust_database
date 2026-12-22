#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{
    Builder, Cursor, Database, Entity, Id, PublishedSnapshot, Query, Reader, Result, SegmentServer,
};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;

#[derive(Entity, Serialize, Deserialize, Debug, Clone, PartialEq)]
#[entity(name = "teams")]
struct Team {
    name: String,
}

#[derive(Entity, Serialize, Deserialize, Debug, Clone, PartialEq)]
#[entity(
    name = "cards",
    index(place = (team, done)),
    ascending(by_due = (done, due)),
    descending(newest = (due)),
)]
struct Card {
    #[reference]
    team: Id<Team>,
    #[unique]
    code: u32,
    #[index]
    owner: Option<String>,
    done: bool,
    due: i64,
}

type Cards = Vec<(Id<Card>, u64, Card)>;

fn app() -> Builder {
    Database::builder()
        .collection::<Team>()
        .collection::<Card>()
}

fn card(n: u32, teams: &[Id<Team>]) -> Card {
    Card {
        team: teams[n as usize % teams.len()],
        code: n,
        owner: (!n.is_multiple_of(4)).then(|| format!("owner-{}", n % 3)),
        done: n.is_multiple_of(5),
        due: i64::from(n * 37 % 101) - 50,
    }
}

fn fill(db: &Database) -> Result<(Vec<Id<Team>>, Cards)> {
    let mut teams = Vec::new();
    for name in ["red", "green", "blue"] {
        let team = Team { name: name.into() };
        teams.push(db.collection::<Team>()?.create(0, &team)?);
    }
    let cards = db.collection::<Card>()?;
    for n in 0..200 {
        cards.create(u64::from(n % 2), &card(n, &teams))?;
    }
    let view = db.peer(0)?.snapshot();
    let read = |id: u64| view.versioned(Id::<Card>::new(id));
    for id in (1..=200).step_by(7) {
        let (version, mut value) = read(id)?.ok_or("missing card")?;
        value.done = !value.done;
        value.due -= 3;
        value.team = teams[0];
        cards.update(id, version, 0, &value)?;
    }
    for id in (2..=200).step_by(11) {
        let latest = db.peer(0)?.snapshot().versioned(Id::<Card>::new(id))?;
        cards.delete(Id::new(id), latest.ok_or("missing card")?.0)?;
    }
    let view = db.peer(0)?.snapshot();
    let mut all = Vec::new();
    for id in (1..=200).map(Id::<Card>::new) {
        if let Some((version, value)) = view.versioned(id)? {
            all.push((id, version, value));
        }
    }
    Ok((teams, all))
}

fn pages(
    query: &Query<Card>,
    view: &impl Reader,
    size: usize,
    mut visit: impl FnMut(usize),
) -> Result<Cards> {
    let (mut rows, mut cursor) = (Vec::new(), None);
    loop {
        let page = query.page(view, cursor, size)?;
        visit(page.rows.len());
        rows.extend(page.rows.into_iter().map(|r| (r.id, r.version, r.value)));
        cursor = page.next;
        if cursor.is_none() {
            return Ok(rows);
        }
    }
}

fn matches(view: &impl Reader, teams: &[Id<Team>], all: &Cards) -> Result<()> {
    let check = |query: Query<Card>, keep: &dyn Fn(&Card) -> bool, descending: Option<bool>| {
        let mut expected: Cards = all.iter().filter(|r| keep(&r.2)).cloned().collect();
        match descending {
            None => {}
            Some(false) => expected.sort_by_key(|r| (r.2.due, r.0.raw())),
            Some(true) => expected.sort_by_key(|r| (Reverse(r.2.due), r.0.raw())),
        }
        assert!(!expected.is_empty());
        for size in [1, 7, 500] {
            assert_eq!(pages(&query, view, size, |_| {})?, expected);
        }
        let ids: Vec<_> = expected.iter().map(|row| row.0).collect();
        assert_eq!(query.ids(view, None, 500)?.rows, ids);
        Result::Ok(())
    };
    check(Query::equal("code", 17u32), &|c| c.code == 17, None)?;
    let nobody = Query::equal("owner", None::<String>);
    check(nobody, &|c| c.owner.is_none(), None)?;
    let owned = Query::equal("owner", Some("owner-1"));
    check(owned, &|c| c.owner.as_deref() == Some("owner-1"), None)?;
    let place = Query::equal("place", (teams[1], false));
    check(place, &|c| c.team == teams[1] && !c.done, None)?;
    let related = Query::related("team", teams[0]);
    check(related, &|c| c.team == teams[0], None)?;

    let open = Query::range::<i64>("by_due", false, ..);
    check(open, &|c| !c.done, Some(false))?;
    let around_zero = Query::range::<i64>("by_due", false, -5..=5);
    let near = |c: &Card| !c.done && (-5..=5).contains(&c.due);
    check(around_zero, &near, Some(false))?;
    let negative = Query::range::<i64>("newest", (), ..0);
    check(negative, &|c| c.due < 0, Some(true))?;
    let filtered =
        Query::range::<i64>("newest", (), ..).filter(|c: &Card| c.code.is_multiple_of(9));
    let mut expected: Cards = all
        .iter()
        .filter(|r| r.2.code.is_multiple_of(9))
        .cloned()
        .collect();
    expected.sort_by_key(|r| (Reverse(r.2.due), r.0.raw()));
    assert_eq!(pages(&filtered, view, 4, |_| {})?, expected);
    Ok(())
}

#[test]
fn queries_match_a_full_scan_on_every_kind_of_snapshot() -> Result<()> {
    let files = Fixture::new()?;
    let segments = files.0.join("segments");
    let db = app().open(files.0.join("db"))?;
    let (teams, all) = fill(&db)?;
    let view = db.peer(1 << 20)?.snapshot();
    matches(&view, &teams, &all)?;
    db.publish(&segments)?;
    matches(
        &PublishedSnapshot::open_local(&segments, 1 << 20)?,
        &teams,
        &all,
    )?;
    let server = SegmentServer::start(&segments)?;
    let remote = app().connect(server.addr(), files.0.join("cache"))?;
    matches(&remote.snapshot(), &teams, &all)?;

    let mut grouped: Vec<_> = Query::<Card>::group(0).ids(&view, None, 500)?.rows;
    grouped.extend(Query::<Card>::group(1).ids(&view, None, 500)?.rows);
    grouped.sort_by_key(|id| id.raw());
    assert_eq!(grouped, all.iter().map(|row| row.0).collect::<Vec<_>>());
    Ok(())
}

#[test]
fn a_small_scan_budget_gives_short_pages_without_losing_rows() -> Result<()> {
    let files = Fixture::new()?;
    let db = app().open(files.0.join("db"))?;
    let (_, all) = fill(&db)?;
    let view = db.peer(0)?.snapshot();
    let query = Query::<Card>::range::<i64>("newest", (), ..)
        .filter(|card| card.code % 50 == 3)
        .scan_budget(5);
    let mut empty = 0;
    let mut found = pages(&query, &view, 10, |rows| empty += usize::from(rows == 0))?;
    assert!(empty > 10);
    found.sort_by_key(|row| row.0.raw());
    let expected: Cards = all.into_iter().filter(|r| r.2.code % 50 == 3).collect();
    assert_eq!(found, expected);
    Ok(())
}

#[test]
fn cursors_belong_to_one_query_and_one_snapshot() -> Result<()> {
    let files = Fixture::new()?;
    let db = app().open(files.0.join("db"))?;
    let (teams, _) = fill(&db)?;
    let peer = db.peer(0)?;
    let view = peer.snapshot();
    let open = || Query::<Card>::range::<i64>("by_due", false, ..);
    let cursor: Option<Cursor> = open().page(&view, None, 3)?.next;
    assert!(cursor.is_some());
    assert!(open().page(&view, cursor, 3).is_ok());

    let refused = "cursor belongs to another query or snapshot";
    let other = Query::<Card>::range::<i64>("by_due", true, ..);
    let error = other.page(&view, cursor, 3).unwrap_err();
    assert_eq!(error.to_string(), refused);
    db.collection::<Card>()?.create(0, &card(900, &teams))?;
    peer.sync()?;
    let error = open().page(&peer.snapshot(), cursor, 3).unwrap_err();
    assert_eq!(error.to_string(), refused);
    Ok(())
}
