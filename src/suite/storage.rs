use super::Faults;
use redb::StorageBackend;
use std::{
    io,
    sync::{Arc, Mutex, MutexGuard},
};

const SECTOR: usize = 512;

#[derive(Debug, Clone)]
enum Pending {
    Len(usize),
    Write(usize, Vec<u8>),
}

fn apply(image: &mut Vec<u8>, change: &Pending) {
    match change {
        Pending::Len(len) => image.resize(*len, 0),
        Pending::Write(at, data) => {
            let end = at + data.len();
            if image.len() < end {
                image.resize(end, 0);
            }
            image[*at..end].copy_from_slice(data);
        }
    }
}

#[derive(Debug, Default)]
struct Inner {
    durable: Vec<u8>,
    live: Vec<u8>,
    pending: Vec<Pending>,
    faults: Faults,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Storage(Arc<Mutex<Inner>>);

impl Storage {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap()
    }

    fn from_image(image: Vec<u8>) -> Self {
        Self(Arc::new(Mutex::new(Inner {
            live: image.clone(),
            durable: image,
            ..Inner::default()
        })))
    }

    pub fn fork(&self) -> Self {
        Self::from_image(self.inner().live.clone())
    }

    pub fn fail(&self, at: u64, sticky: bool) {
        self.inner().faults = Faults::at(at, sticky);
    }

    pub fn hit(&self) -> bool {
        self.inner().faults.hit
    }

    pub fn image(&self) -> Vec<u8> {
        self.inner().live.clone()
    }

    pub fn after_power_loss(&self, seed: u64) -> Self {
        let inner = self.inner();
        let mut image = inner.durable.clone();
        let mut random = super::Random(seed);
        for change in &inner.pending {
            match (random.next() % 3, change) {
                (0, _) => {}
                (1, Pending::Write(at, data)) => {
                    let sectors = data.len().div_ceil(SECTOR);
                    let kept = random.next() as usize % sectors.max(1) * SECTOR;
                    apply(&mut image, &Pending::Write(*at, data[..kept].to_vec()));
                }
                _ => apply(&mut image, change),
            }
        }
        Self::from_image(image)
    }
}

impl StorageBackend for Storage {
    fn len(&self) -> io::Result<u64> {
        let mut inner = self.inner();
        inner.faults.check()?;
        Ok(inner.live.len() as u64)
    }

    fn read(&self, offset: u64, out: &mut [u8]) -> io::Result<()> {
        let mut inner = self.inner();
        inner.faults.check()?;
        let start = offset as usize;
        let data = inner
            .live
            .get(start..start + out.len())
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        out.copy_from_slice(data);
        Ok(())
    }

    fn set_len(&self, len: u64) -> io::Result<()> {
        self.change(Pending::Len(len as usize))
    }

    fn sync_data(&self) -> io::Result<()> {
        let mut guard = self.inner();
        guard.faults.check()?;
        let inner = &mut *guard;
        for change in inner.pending.drain(..) {
            apply(&mut inner.durable, &change);
        }
        Ok(())
    }

    fn write(&self, offset: u64, data: &[u8]) -> io::Result<()> {
        self.change(Pending::Write(offset as usize, data.to_vec()))
    }
}

impl Storage {
    fn change(&self, change: Pending) -> io::Result<()> {
        let mut inner = self.inner();
        inner.faults.check()?;
        apply(&mut inner.live, &change);
        inner.pending.push(change);
        Ok(())
    }
}
