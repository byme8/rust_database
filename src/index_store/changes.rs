use super::{
    CHANGES, IndexStore, Tables,
    forget::{FLOOR, floor},
    location,
};
use crate::Result;
use std::collections::HashMap;
type Changes = HashMap<(String, u64), Vec<u64>>;
impl IndexStore {
    pub(crate) fn changed_since(&self, old: u64, next: u64) -> Result<Option<Changes>> {
        let tx = self.read_remaining(next)?;
        if old < floor(&tx.open_table(FLOOR)?)? {
            return Ok(None);
        }
        let mut touched = Changes::new();
        for (n, row) in tx
            .open_table(CHANGES)?
            .range((old + 1, "", 0)..)?
            .enumerate()
        {
            if n >= 1024 {
                return Ok(None);
            }
            let (key, _) = row?;
            let (r, name, id) = key.value();
            if r > next {
                break;
            }
            let locations = tx.open_table(Tables::new(name).locations())?;
            let groups = touched.entry((name.into(), id)).or_default();
            for at in [r - 1, r] {
                if let Some((g, _)) = location(&locations, id, at)? {
                    groups.push(g);
                }
            }
        }
        Ok(Some(touched))
    }
}
