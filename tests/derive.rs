#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{Database, Entity, Id, Layout, Reader, Result, decode_previous};
use serde::{Deserialize, Serialize};
use std::path::Path;

macro_rules! note {
    ($module:ident, $entity:ident { $($(#[$meta:meta])* $field:ident: $ty:ty),* } $($extra:item)*) => {
        mod $module {
            #[allow(unused_imports)]
            use super::*;
            $($extra)*
            #[derive(Entity, Serialize, Deserialize)]
            #[entity(name = "notes")]
            pub struct $entity { $($(#[$meta])* pub $field: $ty),* }
        }
    };
}

#[derive(Layout, Serialize, Deserialize)]
struct Place {
    room: String,
}
mod later {
    use super::*;
    #[derive(Layout, Serialize, Deserialize)]
    pub struct Place {
        pub building: String,
    }
}

note!(original, Note { text: String, size: u32, place: Option<Place> });
note!(renamed_struct, Memo { text: String, size: u32, place: Option<Place> });
note!(renamed_field, Note { body: String, size: u32, place: Option<Place> });
note!(retyped_field, Note { text: String, size: i32, place: Option<Place> });
note!(reordered_fields, Note { size: u32, text: String, place: Option<Place> });
note!(nested_change, Note { text: String, size: u32, place: Option<later::Place> });

note!(two_variants, Note { state: State }
    #[derive(Layout, Serialize, Deserialize)]
    pub enum State { Open, Closed(u32) });
note!(new_first_variant, Note { state: State }
    #[derive(Layout, Serialize, Deserialize)]
    pub enum State { Draft, Open, Closed(u32) });

note!(
    opaque,
    Note {
        #[opaque]
        place: Place
    }
);
note!(
    opaque_change,
    Note {
        #[opaque]
        place: Place
    }
    use super::later::Place;
);
note!(
    opaque_other_type,
    Note {
        #[opaque]
        place: later::Place
    }
);

#[derive(Entity, Serialize, Deserialize)]
#[entity(name = "people")]
struct Person {
    name: String,
}

#[derive(Entity, Serialize, Deserialize)]
#[entity(name = "teams")]
struct Team {
    name: String,
}

note!(owned_by_person, Note { owner: Option<Id<Person>> });
note!(owned_by_team, Note { owner: Option<Id<Team>> });

fn create<T: Entity>(path: &Path, value: &T) -> Result<()> {
    let db = Database::builder().collection::<T>().open(path)?;
    db.collection::<T>()?.create(0, value)?;
    Ok(())
}

fn refusal<T: Entity>(path: &Path) -> Option<String> {
    let open = Database::builder()
        .collection::<T>()
        .open_or_migrate(path, |_| {});
    open.err().map(|error| error.to_string())
}

const FORGOTTEN: &str =
    "notes: fields changed without a new version: raise version and add upgrade";

#[test]
fn changed_fields_need_a_new_version() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("db");
    let note = original::Note {
        text: "a".into(),
        size: 1,
        place: None,
    };
    create(&path, &note)?;
    for error in [
        refusal::<renamed_field::Note>(&path),
        refusal::<retyped_field::Note>(&path),
        refusal::<reordered_fields::Note>(&path),
        refusal::<nested_change::Note>(&path),
    ] {
        assert_eq!(error.as_deref(), Some(FORGOTTEN));
    }
    assert_eq!(refusal::<renamed_struct::Memo>(&path), None);
    assert_eq!(refusal::<original::Note>(&path), None);
    Ok(())
}

#[test]
fn changed_enum_variants_need_a_new_version() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("db");
    let state = two_variants::State::Open;
    create(&path, &two_variants::Note { state })?;
    let error = refusal::<new_first_variant::Note>(&path);
    assert_eq!(error.as_deref(), Some(FORGOTTEN));
    assert_eq!(refusal::<two_variants::Note>(&path), None);
    Ok(())
}

#[test]
fn an_id_of_another_collection_needs_a_new_version() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("db");
    let owner = Some(Id::new(1));
    create(&path, &owned_by_person::Note { owner })?;
    let error = refusal::<owned_by_team::Note>(&path);
    assert_eq!(error.as_deref(), Some(FORGOTTEN));
    assert_eq!(refusal::<owned_by_person::Note>(&path), None);
    Ok(())
}

#[test]
fn opaque_fields_are_checked_by_type_name_only() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("db");
    let place = Place { room: "a".into() };
    create(&path, &opaque::Note { place })?;
    assert_eq!(refusal::<opaque_change::Note>(&path), None);
    let error = refusal::<opaque_other_type::Note>(&path);
    assert_eq!(error.as_deref(), Some(FORGOTTEN));
    Ok(())
}

#[derive(Entity, Serialize, Deserialize, Debug, PartialEq)]
#[entity(name = "notes", version = 2, upgrade = upgrade)]
struct Current {
    title: String,
    size: u64,
}

fn upgrade(version: u32, body: &[u8]) -> Result<Current> {
    assert_eq!(version, 1);
    let old: original::Note = decode_previous(body)?;
    Ok(Current {
        title: old.text,
        size: old.size.into(),
    })
}

#[test]
fn old_records_are_upgraded_when_read_and_saved_when_updated() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("db");
    let note = original::Note {
        text: "kept".into(),
        size: 7,
        place: None,
    };
    create(&path, &note)?;
    let db = Database::builder()
        .collection::<Current>()
        .open_or_migrate(&path, |_| {})?;
    let peer = db.peer(0)?;
    let before = peer.snapshot();
    let raw = |view: &rust_database::Snapshot| -> Result<Vec<u8>> {
        let record = view.collection_by_name("notes")?.get_raw(1)?;
        Ok(record.ok_or("missing note")?.body)
    };
    let written_by_v1 = raw(&before)?;
    let id = Id::<Current>::new(1);
    let (version, value) = before.versioned(id)?.ok_or("missing note")?;
    let expected = Current {
        title: "kept".into(),
        size: 7,
    };
    assert_eq!(value, expected);

    db.collection::<Current>()?.update(1, version, 0, &value)?;
    peer.sync()?;
    let after = peer.snapshot();
    assert_eq!(after.resolve(id)?, Some(expected));
    assert_eq!(raw(&before)?, written_by_v1);
    assert_eq!(raw(&after)?[..4], 2u32.to_le_bytes());
    assert_eq!(written_by_v1[..4], 1u32.to_le_bytes());
    Ok(())
}
