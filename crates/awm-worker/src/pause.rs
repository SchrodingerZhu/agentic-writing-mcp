//! The pause state, kept across restarts.

use std::io;
use std::path::{Path, PathBuf};

use awm_core::{NodeState, WorkerRole};

/// The persisted state of one worker: online, paused with an optional end,
/// or draining.
#[derive(Debug, Clone)]
pub struct PauseStore {
    path: PathBuf,
}

impl PauseStore {
    /// The store of the `role` worker in `state_dir`.
    pub fn new(state_dir: &Path, role: WorkerRole) -> Self {
        Self {
            path: state_dir.join(format!("worker-{role}.state.json")),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The saved state; [`NodeState::Online`] when nothing was saved. An
    /// expired pause reads as online.
    pub fn load(&self) -> io::Result<NodeState> {
        Err(unimplemented())
    }

    /// Saves `state` atomically.
    pub fn save(&self, state: &NodeState) -> io::Result<()> {
        let _ = state;
        Err(unimplemented())
    }
}

fn unimplemented() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "the pause store is not implemented",
    )
}
