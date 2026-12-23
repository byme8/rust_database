use super::*;
impl State {
    pub(super) fn read(&mut self, key: Key, snapshot: u64) -> Result<Value> {
        if let Some(value) = self.cache.get(&key) {
            return Ok(value);
        }
        if !self.online {
            return Err("missing segment while offline".into());
        }
        let extra = if let Key::Field(_, ref prefix, ..) = key {
            prefix.len()
        } else if let Key::Ordered(ref b, ..) = key {
            b.0.len() + b.1.len()
        } else {
            0
        };
        let value = match key {
            Key::Ordered(ref bounds, at) => {
                self.stats.index_reads += 1;
                Value::Ordered(
                    self.source
                        .ordered_page(&bounds.0, &bounds.1, at, PAGE_SIZE)?
                        .into(),
                )
            }
            Key::Field(_, ref prefix, at, after) => {
                self.stats.index_reads += 1;
                Value::Page(self.source.field_page(prefix, at, after, PAGE_SIZE)?.into())
            }
            Key::Location(name, id, at) => {
                self.stats.index_reads += 1;
                Value::Location(self.source.locate(name, id, at)?)
            }
            Key::Related(name, link, at, after) => {
                self.stats.index_reads += 1;
                Value::Page(
                    self.source
                        .related(name, link, at, after, PAGE_SIZE)?
                        .into(),
                )
            }
            Key::Page(name, group, at, after) => {
                self.stats.index_reads += 1;
                Value::Page(self.source.page(name, group, at, after, PAGE_SIZE)?.into())
            }
            Key::Body(name, id, version) => {
                self.stats.body_reads += 1;
                Value::Body(self.source.body(name, id, version, snapshot)?.into())
            }
        };
        let payload = match &value {
            Value::Location(_) => 0,
            Value::Ordered(rows) => rows
                .iter()
                .map(|r| r.len() + size_of::<Vec<u8>>())
                .sum::<usize>(),
            Value::Page(ids) => std::mem::size_of_val(ids.as_ref()),
            Value::Body(bytes) => bytes.len(),
        };
        self.cache.insert(
            key,
            value.clone(),
            size_of::<(Key, Value)>() + payload + extra,
        );
        Ok(value)
    }
}
