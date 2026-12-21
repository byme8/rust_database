use super::*;
impl IndexStore {
    pub(crate) fn page(
        &self,
        name: &str,
        group: u64,
        at: u64,
        after: Option<u64>,
        limit: usize,
    ) -> Result<Vec<u64>> {
        let tx = self.read_at(at)?;
        let edges = tx.open_table(Tables::new(name).edges())?;
        let mut ids = Vec::new();
        let mut cursor = after;
        while ids.len() < limit {
            // Seek past all versions of the previous ID, including future changes.
            let start = match cursor {
                None => 0,
                Some(u64::MAX) => break,
                Some(id) => id + 1,
            };
            let mut candidates = edges.range((group, start, 0)..=(group, u64::MAX, u64::MAX))?;
            let Some((key, _)) = candidates.next().transpose()? else {
                break;
            };
            let id = key.value().1;
            cursor = Some(id);
            let mut versions = edges.range((group, id, 0)..=(group, id, at))?;
            if versions
                .next_back()
                .transpose()?
                .is_some_and(|(_, active)| active.value())
            {
                ids.push(id);
            }
        }
        Ok(ids)
    }
}
