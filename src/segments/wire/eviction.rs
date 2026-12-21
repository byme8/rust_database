use super::Client;
use crate::Result;
use std::fs;

impl Client {
    /// Keep directory enumeration off the normal startup and lookup paths.
    /// This is a best-effort quota when reads are concurrently downloading blocks.
    pub(crate) fn trim(&self, budget: u64) -> Result<u64> {
        let mut total = 0u64;
        let mut files = Vec::new();
        for entry in fs::read_dir(self.disk.root.join("blocks"))? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.len() != 64
                || !name.bytes().all(|b| b.is_ascii_hexdigit())
                || !entry.file_type()?.is_file()
            {
                continue;
            }
            let meta = entry.metadata()?;
            total += meta.len();
            files.push((meta.modified()?, entry.path(), meta.len()));
        }
        files.sort_unstable();
        for (_, path, len) in files {
            if total <= budget {
                break;
            }
            fs::remove_file(path)?;
            total -= len;
        }
        Ok(total)
    }
}
