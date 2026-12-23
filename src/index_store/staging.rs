use super::{export::LINKS, fields, migration::PROGRESS, relations};
use crate::Result;
use redb::{
    MultimapTableDefinition, MultimapTableHandle, TableDefinition, TableHandle, WriteTransaction,
};

#[derive(Clone, Copy)]
pub(super) enum Phase {
    Prepare { resume: bool },
    Save,
    Activate,
}

struct Renames<R, D> {
    rename: R,
    delete: D,
}

impl<R, D> Renames<R, D>
where
    R: Fn(&str, &str) -> Result<()>,
    D: Fn(&str) -> Result<()>,
{
    fn swap(&self, live: &str, phase: Phase) -> Result<()> {
        let saved = format!("migration_saved_{live}");
        let shadow = shadow(live);
        match phase {
            Phase::Prepare { resume } => {
                (self.rename)(live, &saved)?;
                if resume {
                    (self.rename)(&shadow, live)
                } else {
                    (self.delete)(&shadow)
                }
            }
            Phase::Activate => (self.delete)(&saved),
            Phase::Save => {
                (self.rename)(live, &shadow)?;
                (self.rename)(&saved, live)
            }
        }
    }
}

const SHADOW: &str = "migration_shadow_";

fn shadow(live: &str) -> String {
    format!("{SHADOW}{live}")
}

pub(super) fn live_name(table: &str) -> &str {
    table.strip_prefix(SHADOW).unwrap_or(table)
}

fn field_tables() -> [&'static str; 3] {
    [
        fields::VALUES.name(),
        fields::UNIQUE.name(),
        fields::EDGES.name(),
    ]
}

fn relation_tables() -> [&'static str; 3] {
    [
        relations::INCOMING.name(),
        relations::REVERSE.name(),
        LINKS.name(),
    ]
}

fn table(name: &str) -> TableDefinition<'_, u8, u8> {
    TableDefinition::new(name)
}

fn multimap(name: &str) -> MultimapTableDefinition<'_, u8, u8> {
    MultimapTableDefinition::new(name)
}

fn initialize(tx: &WriteTransaction) -> Result<()> {
    fields::initialize(tx)?;
    relations::initialize(tx)
}

pub(super) fn discard(tx: &WriteTransaction) -> Result<()> {
    for live in field_tables().into_iter().chain(relation_tables()) {
        tx.delete_table(table(&shadow(live)))?;
    }
    tx.delete_multimap_table(multimap(&shadow(relations::OUTGOING.name())))?;
    tx.open_table(PROGRESS)?.remove(0)?;
    Ok(())
}

pub(super) fn swap(tx: &WriteTransaction, phase: Phase, relations: bool) -> Result<()> {
    if let Phase::Prepare { .. } = phase {
        initialize(tx)?;
    }
    let tables = Renames {
        rename: |from: &str, to: &str| Ok(tx.rename_table(table(from), table(to))?),
        delete: |name: &str| {
            tx.delete_table(table(name))?;
            Ok(())
        },
    };
    for live in field_tables() {
        tables.swap(live, phase)?;
    }
    if relations {
        for live in relation_tables() {
            tables.swap(live, phase)?;
        }
        let multimaps = Renames {
            rename: |from: &str, to: &str| {
                Ok(tx.rename_multimap_table(multimap(from), multimap(to))?)
            },
            delete: |name: &str| {
                tx.delete_multimap_table(multimap(name))?;
                Ok(())
            },
        };
        multimaps.swap(relations::OUTGOING.name(), phase)?;
    }
    if let Phase::Prepare { .. } = phase {
        initialize(tx)?;
    }
    Ok(())
}
