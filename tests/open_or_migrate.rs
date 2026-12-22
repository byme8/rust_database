#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{
    Builder, Database, Entity, Id, MigrationProgress, Query, Result, Snapshot, Transaction,
};
use serde::{Deserialize, Serialize};
use std::{path::Path, process::Command};

#[derive(Entity, Serialize, Deserialize, Debug, Clone, PartialEq)]
#[entity(name = "words", index(lookup = (text)))]
struct Word {
    text: String,
    language: String,
}

mod redefined {
    use super::*;
    #[derive(Entity, Serialize, Deserialize)]
    #[entity(name = "words", index(lookup = (language)))]
    pub struct Word {
        pub text: String,
        pub language: String,
    }
}

fn word(text: &str) -> Word {
    Word {
        text: text.into(),
        language: "en".into(),
    }
}

fn app() -> Builder {
    Database::builder().collection::<Word>()
}

fn texts(db: &Database) -> Result<Vec<String>> {
    let view = db.peer(0)?.snapshot();
    let page = Query::<Word>::group(0).page(&view, None, 1000)?;
    Ok(page.rows.into_iter().map(|row| row.value.text).collect())
}

fn append(text: &str, tx: &mut Transaction<'_>) -> Result<()> {
    tx.collection::<Word>()?.create(0, &word(text)).map(drop)
}

fn first(before: &Snapshot, tx: &mut Transaction<'_>) -> Result<()> {
    let seen = before.collection::<Word>()?.ids(0, None, 1000)?.len();
    append(&format!("first saw {seen}"), tx)
}

fn second(before: &Snapshot, tx: &mut Transaction<'_>) -> Result<()> {
    let seen = before.collection::<Word>()?.ids(0, None, 1000)?.len();
    append(&format!("second saw {seen}"), tx)
}

fn broken(_: &Snapshot, tx: &mut Transaction<'_>) -> Result<()> {
    append("half done", tx)?;
    Err("stopped halfway".into())
}

fn names(db: &Database) -> Result<Vec<String>> {
    Ok(db.migrations()?.into_iter().map(|m| m.name).collect())
}

#[test]
fn migrations_run_once_and_in_order_on_old_and_new_files() -> Result<()> {
    let files = Fixture::new()?;
    let both = || app().migration("one", first).migration("two", second);
    for (name, existing) in [("old", 1), ("new", 0)] {
        let path = files.0.join(name);
        if existing == 1 {
            app()
                .open(&path)?
                .collection::<Word>()?
                .create(0, &word("a"))?;
            let error = both().open(&path).err().ok_or("opened too early")?;
            let expected = "2 pending migrations: use open_or_migrate";
            assert_eq!(error.to_string(), expected);
        }
        let mut steps = Vec::new();
        let db = both().open_or_migrate(&path, |step| steps.push(step))?;
        let step = |name, position| MigrationProgress::Data {
            name,
            position,
            count: 2,
        };
        assert_eq!(steps, [step("one", 1), step("two", 2)]);
        let mut expected = vec![
            format!("first saw {existing}"),
            format!("second saw {}", existing + 1),
        ];
        if existing == 1 {
            expected.insert(0, "a".into());
        }
        assert_eq!(texts(&db)?, expected);
        assert_eq!(names(&db)?, ["one", "two"]);
        drop(db);
        let db = both().open_or_migrate(&path, |step| panic!("ran again: {step:?}"))?;
        assert_eq!(texts(&db)?, expected);
    }
    Ok(())
}

#[test]
fn a_failed_migration_leaves_nothing_and_runs_again() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("db");
    let error = app()
        .migration("one", first)
        .migration("two", broken)
        .open_or_migrate(&path, |_| {});
    let error = error.err().ok_or("a broken migration succeeded")?;
    assert_eq!(error.to_string(), "migration two: stopped halfway");
    let db = app().migration("one", first).open(&path)?;
    assert_eq!(texts(&db)?, ["first saw 0"]);
    assert_eq!(names(&db)?, ["one"]);
    drop(db);
    let db = app()
        .migration("one", first)
        .migration("two", second)
        .open_or_migrate(&path, |_| {})?;
    assert_eq!(texts(&db)?, ["first saw 0", "second saw 1"]);
    Ok(())
}

#[test]
fn a_new_migration_must_be_declared_last() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("db");
    drop(
        app()
            .migration("one", first)
            .open_or_migrate(&path, |_| {})?,
    );
    let error = app()
        .migration("late", second)
        .migration("one", first)
        .open_or_migrate(&path, |_| {});
    let error = error.err().ok_or("order was not checked")?.to_string();
    assert!(error.starts_with("migration late is declared before one"));
    assert_eq!(texts(&app().migration("one", first).open(&path)?)?.len(), 1);
    Ok(())
}

#[test]
fn an_index_redefined_under_its_name_is_rebuilt_and_resumes() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("db");
    {
        let db = app().open(&path)?;
        for text in ["a", "b", "c"] {
            db.collection::<Word>()?.create(0, &word(text))?;
        }
    }
    let new = || Database::builder().collection::<redefined::Word>();
    assert!(new().open(&path).is_err());
    assert!(!new().migrate_indexes(&path, 1)?);
    app()
        .open(&path)?
        .collection::<Word>()?
        .create(0, &word("d"))?;
    let mut steps = Vec::new();
    let db = new().open_or_migrate(&path, |step| steps.push(step))?;
    let done = MigrationProgress::Schema {
        revision: 4,
        latest: 4,
    };
    assert_eq!(steps, [done]);
    let view = db.peer(0)?.snapshot();
    let find = |value: &str| {
        let query = Query::<redefined::Word>::equal("lookup", value);
        query.ids(&view, None, 10).map(|page| page.rows)
    };
    assert_eq!(find("en")?, [1, 2, 3, 4].map(Id::new));
    assert_eq!(find("a")?, []);
    Ok(())
}

const CHILD: &str = "RUST_DB_MIGRATION_CHILD";

fn slow(before: &Snapshot, tx: &mut Transaction<'_>) -> Result<()> {
    append("claimed", tx)?;
    std::thread::sleep(std::time::Duration::from_millis(200));
    first(before, tx)
}

fn contended() -> Builder {
    app().migration("one", slow).migration("two", second)
}

#[test]
fn migrating_process() -> Result<()> {
    if let Some(path) = std::env::var_os(CHILD) {
        contended().open_or_migrate(Path::new(&path), |_| {})?;
    }
    Ok(())
}

#[test]
fn processes_starting_together_run_each_migration_once() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("db");
    let children: Vec<_> = (0..3)
        .map(|_| {
            Command::new(std::env::current_exe()?)
                .args(["--exact", "migrating_process"])
                .env(CHILD, &path)
                .output_in_background()
        })
        .collect::<Result<_>>()?;
    for child in children {
        let output = child.wait_with_output()?;
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(output.status.success(), "{text}");
    }
    let db = contended().open(&path)?;
    assert_eq!(texts(&db)?, ["claimed", "first saw 0", "second saw 2"]);
    assert_eq!(names(&db)?, ["one", "two"]);
    Ok(())
}

trait Background {
    fn output_in_background(&mut self) -> Result<std::process::Child>;
}

impl Background for Command {
    fn output_in_background(&mut self) -> Result<std::process::Child> {
        use std::process::Stdio;
        Ok(self.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?)
    }
}
