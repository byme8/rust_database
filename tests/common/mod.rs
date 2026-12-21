use rust_database::{Result, Store};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

pub struct Fixture(pub PathBuf);

impl Fixture {
    pub fn new() -> Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let name = format!(
                "rust-db-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            let path = std::env::temp_dir().join(name);
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        }
    }

    pub fn open(&self, name: &str, writer: bool) -> Result<Store> {
        Store::open(self.0.join(name), 1, writer, 256 * 1024)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
