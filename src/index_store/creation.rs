use crate::Result;
use redb::Database;
use std::{
    fs::{self, File},
    io::ErrorKind,
    path::{Path, PathBuf},
};

pub(super) fn create_atomically(path: &Path) -> Result<()> {
    let partial = discard_partial(path, ".creating")?;
    drop(Database::create(&partial)?);
    File::open(&partial)?.sync_all()?;
    fs::rename(&partial, path)?;
    sync_folder(path)
}

pub(super) fn discard_partial(path: &Path, suffix: &str) -> Result<PathBuf> {
    let mut name = path.file_name().ok_or("invalid database path")?.to_owned();
    name.push(suffix);
    let partial = path.with_file_name(name);
    match fs::remove_file(&partial) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
        _ => Ok(partial),
    }
}

#[cfg(unix)]
pub(super) fn sync_folder(path: &Path) -> Result<()> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    Ok(File::open(parent.unwrap_or(Path::new(".")))?.sync_all()?)
}

#[cfg(not(unix))]
pub(super) fn sync_folder(_: &Path) -> Result<()> {
    Ok(())
}
