//! Tracks background workspace indexing for the current Run.

use std::{
    collections::{hash_map::Entry, HashMap},
    path::{Path, PathBuf},
    sync::Arc,
};

use parking_lot::Mutex;

#[derive(Clone, Default)]
pub(crate) struct IndexWarmups(Arc<Mutex<HashMap<PathBuf, State>>>);

enum State {
    Preparing,
    Ready,
    Unavailable,
}

impl IndexWarmups {
    pub(super) fn begin(&self, root: &str) -> Option<Warmup> {
        let root = Path::new(root);
        let mut states = self.0.lock();
        match states.entry(root.into()) {
            Entry::Occupied(_) => None,
            Entry::Vacant(entry) => {
                entry.insert(State::Preparing);
                Some(Warmup {
                    states: self.clone(),
                    root: root.to_owned(),
                })
            }
        }
    }

    pub(super) fn fallback(&self, root: &str) -> Option<&'static str> {
        match self.0.lock().get(Path::new(root)) {
            Some(State::Preparing) => Some("This workspace's semantic index is being prepared. Use native Grep or Glob now."),
            Some(State::Unavailable) => Some("This workspace's semantic index could not be prepared. Use native Grep or Glob for this turn."),
            Some(State::Ready) | None => None,
        }
    }
}

pub(super) struct Warmup {
    states: IndexWarmups,
    root: PathBuf,
}

impl Warmup {
    pub(super) fn root(&self) -> &Path {
        &self.root
    }

    pub(super) fn ready(&self) {
        self.states.0.lock().insert(self.root.clone(), State::Ready);
    }
}

impl Drop for Warmup {
    fn drop(&mut self) {
        // Cancellation and a closed Exec stream both release the pending command.
        if let Some(state) = self.states.0.lock().get_mut(&self.root) {
            if matches!(state, State::Preparing) {
                *state = State::Unavailable;
            }
        }
    }
}
