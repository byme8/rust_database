use super::{NODE, RAW, TAG, model::Write};
use proptest::{prelude::*, sample::select};

pub(super) const IDS: [u64; 8] = [0, 1, 2, 3, 4, 5, 6, u64::MAX];
pub(super) const GROUPS: u64 = 3;

#[derive(Debug, Clone, Copy)]
pub(super) enum Expect {
    Current,
    Missing,
    Wrong,
}

#[derive(Debug, Clone)]
pub(super) enum Op {
    Commit(Vec<(Write, Expect)>),
    CreateTag(u64, Vec<u8>),
    Publish,
    Checkpoint,
    Sync,
    Hold,
    Trim(u64),
    ReopenWriter,
    ReopenPeer,
    Forget(u64),
}

pub(super) fn write(collections: Vec<usize>) -> impl Strategy<Value = (Write, Expect)> {
    let link = || proptest::option::weighted(0.4, select(&IDS[..]));
    let expect = prop_oneof![
        12 => Just(Expect::Current),
        1 => Just(Expect::Missing),
        1 => Just(Expect::Wrong),
    ];
    let text = proptest::collection::vec(any::<u8>(), 0..24);
    (
        select(collections),
        select(&IDS[..]),
        0..GROUPS,
        link(),
        link(),
        text,
        expect,
    )
        .prop_map(|(collection, id, group, parent, tag, text, expect)| {
            let write = Write {
                collection,
                id,
                group,
                expected: None,
                parent,
                tag,
                text,
            };
            (write, expect)
        })
}

pub(super) fn operation() -> impl Strategy<Value = Op> {
    let batch = proptest::collection::vec(write(vec![NODE, NODE, TAG]), 0..5);
    prop_oneof![
        10 => batch.prop_map(Op::Commit),
        4 => write(vec![RAW, NODE, TAG]).prop_map(|w| Op::Commit(vec![w])),
        2 => (0..GROUPS, proptest::collection::vec(any::<u8>(), 0..9))
            .prop_map(|(group, text)| Op::CreateTag(group, text)),
        4 => Just(Op::Publish),
        1 => Just(Op::Checkpoint),
        3 => Just(Op::Sync),
        2 => Just(Op::Hold),
        1 => (0_u64..2000).prop_map(Op::Trim),
        1 => Just(Op::ReopenWriter),
        1 => Just(Op::ReopenPeer),
        3 => any::<u64>().prop_map(Op::Forget),
    ]
}
