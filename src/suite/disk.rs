use super::Faults;
use crate::{Result, segments::Step};
use std::{
    cell::RefCell,
    fs,
    path::{Path, PathBuf},
};

#[derive(Default)]
struct State {
    faults: Faults,
    unsynced: Vec<(PathBuf, Option<Vec<u8>>)>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

pub(crate) fn allow(step: Step, path: &Path) -> Result<bool> {
    STATE.with_borrow_mut(|state| {
        let Some(state) = state else { return Ok(true) };
        state.faults.check()?;
        match step {
            Step::Rename => state.unsynced.push((path.to_owned(), fs::read(path).ok())),
            Step::SyncDir => state.unsynced.retain(|(p, _)| p.parent() != path.parent()),
            _ => {}
        }
        Ok(!matches!(step, Step::Sync | Step::SyncDir))
    })
}

pub(super) struct SimulatedDisk(());

impl SimulatedDisk {
    pub fn install() -> Self {
        STATE.set(Some(State::default()));
        Self(())
    }

    pub fn fail(&self, at: u64, sticky: bool) {
        STATE.with_borrow_mut(|s| s.as_mut().unwrap().faults = Faults::at(at, sticky));
    }

    pub fn heal(&self) -> bool {
        STATE.with_borrow_mut(|s| std::mem::take(&mut s.as_mut().unwrap().faults).hit)
    }

    pub fn power_loss(&self) -> Result<()> {
        let lost = STATE.with_borrow_mut(|s| std::mem::take(&mut s.as_mut().unwrap().unsynced));
        for (path, old) in lost.into_iter().rev() {
            match old {
                Some(bytes) => fs::write(path, bytes)?,
                None => fs::remove_file(path)?,
            }
        }
        Ok(())
    }
}

impl Drop for SimulatedDisk {
    fn drop(&mut self) {
        STATE.set(None);
    }
}
