use super::{export::LINKS, fields, relations};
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
        let shadow = format!("migration_shadow_{live}");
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
    for live in [
        fields::VALUES.name(),
        fields::UNIQUE.name(),
        fields::EDGES.name(),
    ] {
        tables.swap(live, phase)?;
    }
    if relations {
        for live in [
            relations::INCOMING.name(),
            relations::REVERSE.name(),
            LINKS.name(),
        ] {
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
