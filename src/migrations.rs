use crate::{
    Builder, Database, Entity, Result, Snapshot, Transaction,
    index_store::{IndexStore, MIGRATION_REQUIRED},
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
    sync::Arc,
};

const REVISIONS_PER_STEP: u64 = 1000;
const RETIREMENT: &str = "retire:";

pub type DataMigration = fn(&Snapshot, &mut Transaction<'_>) -> Result<()>;

#[derive(Clone, Copy)]
pub(crate) struct NamedMigration {
    pub name: &'static str,
    pub run: DataMigration,
}

#[derive(Debug, PartialEq, Eq)]
pub enum MigrationProgress {
    Schema {
        revision: u64,
        latest: u64,
    },
    Data {
        name: &'static str,
        position: usize,
        count: usize,
    },
    Retire {
        collection: &'static str,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub struct AppliedMigration {
    pub name: String,
    pub revision: u64,
    pub applied_micros: u64,
}

pub(crate) fn retirement(collection: &str) -> String {
    format!("{RETIREMENT}{collection}")
}

struct Pending {
    data: Vec<NamedMigration>,
    retirements: Vec<&'static str>,
}

impl Builder {
    pub fn migration(mut self, name: &'static str, run: DataMigration) -> Self {
        self.migrations.push(NamedMigration { name, run });
        self
    }

    pub fn retire<T: Entity>(mut self) -> Self {
        self.retired.push(T::NAME);
        self.collection::<T>()
    }

    pub fn open(self, path: impl AsRef<Path>) -> Result<Database> {
        let db = self.start(path.as_ref())?;
        let pending = self.pending(&db)?;
        let count = pending.data.len() + pending.retirements.len();
        if count > 0 {
            return Err(format!("{count} pending migrations: use open_or_migrate").into());
        }
        Ok(self.without_retired(db))
    }

    pub fn open_or_migrate(
        self,
        path: impl AsRef<Path>,
        mut progress: impl FnMut(MigrationProgress),
    ) -> Result<Database> {
        let path = path.as_ref();
        let db = match self.start(path) {
            Err(error) if error.to_string() == MIGRATION_REQUIRED => {
                loop {
                    let (revision, latest) = self.migrate_step(path, REVISIONS_PER_STEP)?;
                    progress(MigrationProgress::Schema { revision, latest });
                    if revision == latest {
                        break;
                    }
                }
                self.start(path)?
            }
            opened => opened?,
        };
        let pending = self.pending(&db)?;
        for (index, migration) in pending.data.iter().enumerate() {
            progress(MigrationProgress::Data {
                name: migration.name,
                position: index + 1,
                count: pending.data.len(),
            });
            db.apply(migration)
                .map_err(|error| format!("migration {}: {error}", migration.name))?;
        }
        for collection in pending.retirements {
            progress(MigrationProgress::Retire { collection });
            db.retire(collection)
                .map_err(|error| format!("retiring {collection}: {error}"))?;
        }
        Ok(self.without_retired(db))
    }

    fn start(&self, path: &Path) -> Result<Database> {
        let mut names = HashSet::new();
        for NamedMigration { name, .. } in &self.migrations {
            if name.trim().is_empty() || name.starts_with(RETIREMENT) || !names.insert(name) {
                return Err("invalid or duplicate migration name".into());
            }
        }
        let mut registry = HashMap::new();
        let mut schema = BTreeMap::new();
        for entry in &self.types {
            schema.insert(entry.name.to_owned(), (entry.codec)()?);
            if entry.name.trim().is_empty() || registry.insert(entry.name, entry.ty).is_some() {
                return Err("empty codec or invalid collection name".into());
            }
        }
        let store = IndexStore::open(path, self.cache, schema, self.declared())?;
        Ok(Database(Arc::new(store), Arc::new(registry)))
    }

    pub(crate) fn declared(&self) -> HashSet<String> {
        let data = self.migrations.iter().map(|m| m.name.to_owned());
        data.chain(self.retired.iter().map(|name| retirement(name)))
            .collect()
    }

    fn without_retired(&self, db: Database) -> Database {
        let mut registry = HashMap::clone(&db.1);
        registry.retain(|name, _| !self.retired.contains(name));
        Database(db.0, Arc::new(registry))
    }

    fn pending(&self, db: &Database) -> Result<Pending> {
        let applied: HashSet<_> = db.migrations()?.into_iter().map(|m| m.name).collect();
        let mut data: Vec<NamedMigration> = Vec::new();
        for migration in &self.migrations {
            if !applied.contains(migration.name) {
                data.push(*migration);
            } else if let Some(skipped) = data.first() {
                return Err(format!(
                    "migration {} is declared before {}, which already ran: declare new migrations last",
                    skipped.name, migration.name
                )
                .into());
            }
        }
        let mut retirements = self.retired.clone();
        retirements.retain(|collection| !applied.contains(&retirement(collection)));
        Ok(Pending { data, retirements })
    }
}
