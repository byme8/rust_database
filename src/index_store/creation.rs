use crate::Result;
use redb::Database;
use std::{
    fs::{self, File},
    io::ErrorKind,
    path::Path,
};

pub(super) fn create_atomically(path: &Path) -> Result<()> {
    let mut name = path.file_name().ok_or("invalid database path")?.to_owned();
    name.push(".creating");
    let partial = path.with_file_name(name);
    match fs::remove_file(&partial) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    drop(Database::create(&partial)?);
    File::open(&partial)?.sync_all()?;
    fs::rename(&partial, path)?;
    #[cfg(unix)]
    {
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
        File::open(parent.unwrap_or(Path::new(".")))?.sync_all()?;
    }
    Ok(())
}
