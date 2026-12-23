use super::{
    IndexStore,
    creation::{discard_partial, sync_folder},
    duplicate::duplicate,
    shareable::SHRINKING,
};
use crate::{Database, Result};
use std::{
    fs::{self, File},
    path::Path,
};

impl Database {
    pub fn shrink(&self) -> Result<u64> {
        Ok(self.shrink_while(|| true)?.unwrap_or_default())
    }

    pub fn shrink_while(&self, go_on: impl Fn() -> bool) -> Result<Option<u64>> {
        self.0.shrink_while(&go_on)
    }

    pub fn free_bytes(&self) -> Result<u64> {
        self.0.free_bytes()
    }
}

impl IndexStore {
    fn free_bytes(&self) -> Result<u64> {
        let tx = self.begin_write()?;
        let stats = tx.stats()?;
        let length = fs::metadata(self.0.file()?.stored_at()?)?.len();
        let allocated = stats.allocated_pages() * stats.page_size() as u64;
        Ok(length.saturating_sub(allocated))
    }

    fn shrink_while(&self, go_on: &dyn Fn() -> bool) -> Result<Option<u64>> {
        let mut alone = self.alone()?;
        let file = alone.file()?;
        let (path, cache) = (file.stored_at()?, file.cache);
        let before = fs::metadata(&path)?.len();
        let partial = discard_partial(&path, SHRINKING)?;
        let original = alone.db.take().ok_or("closed database")?;
        let copied = write_copy(&original, &path, &partial, cache, go_on);
        if !matches!(copied, Ok(true)) {
            alone.db = Some(original);
            let _ = fs::remove_file(&partial);
            return copied.map(|_| None);
        }
        drop(original);
        if let Err(error) = fs::rename(&partial, &path) {
            let _ = fs::remove_file(&partial);
            return Err(error.into());
        }
        sync_folder(&path)?;
        Ok(Some(before.saturating_sub(fs::metadata(&path)?.len())))
    }
}

fn write_copy(
    original: &redb::Database,
    path: &Path,
    partial: &Path,
    cache: usize,
    go_on: &dyn Fn() -> bool,
) -> Result<bool> {
    let file = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(partial)?;
    file.set_permissions(fs::metadata(path)?.permissions())?;
    let copy = redb::Database::builder()
        .set_cache_size(cache)
        .create_file(file)?;
    if !duplicate(original, &copy, go_on)? {
        return Ok(false);
    }
    drop(copy);
    File::options().write(true).open(partial)?.sync_all()?;
    Ok(go_on())
}
