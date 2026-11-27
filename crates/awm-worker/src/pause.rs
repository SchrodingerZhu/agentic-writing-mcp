//! The pause state, kept across restarts.

use std::io;
use std::path::{Path, PathBuf};

use awm_core::{NodeState, WorkerRole};
use jiff::Timestamp;

use crate::artifacts::write_private;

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
        self.load_at(Timestamp::now())
    }

    fn load_at(&self, now: Timestamp) -> io::Result<NodeState> {
        let json = match std::fs::read(&self.path) {
            Ok(json) => json,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(NodeState::Online),
            Err(err) => return Err(err),
        };
        let state: NodeState = serde_json::from_slice(&json).map_err(|err| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid worker state in {}: {err}", self.path.display()),
            )
        })?;
        Ok(match state.at(now) {
            // Being offline is the server's view, never a state to restore.
            NodeState::Offline => NodeState::Online,
            state => state,
        })
    }

    /// Saves `state` atomically.
    pub fn save(&self, state: &NodeState) -> io::Result<()> {
        let json = serde_json::to_vec(state)?;
        write_private(&self.path, &json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_state_is_online() {
        let dir = tempfile::tempdir().unwrap();
        let store = PauseStore::new(dir.path(), WorkerRole::Gpu);
        assert_eq!(store.load().unwrap(), NodeState::Online);
    }

    #[test]
    fn round_trip_and_expiry() {
        let dir = tempfile::tempdir().unwrap();
        let store = PauseStore::new(&dir.path().join("state"), WorkerRole::Gpu);
        let until = Timestamp::from_second(2_000).unwrap();
        let paused = NodeState::Paused { until: Some(until) };
        store.save(&paused).unwrap();

        let before = Timestamp::from_second(1_000).unwrap();
        assert_eq!(store.load_at(before).unwrap(), paused);
        assert_eq!(store.load_at(until).unwrap(), NodeState::Online);

        store.save(&NodeState::Draining).unwrap();
        assert_eq!(store.load().unwrap(), NodeState::Draining);
    }

    #[test]
    fn corrupt_state_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let store = PauseStore::new(dir.path(), WorkerRole::Cpu);
        std::fs::write(store.path(), b"{").unwrap();
        assert_eq!(store.load().unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
}
