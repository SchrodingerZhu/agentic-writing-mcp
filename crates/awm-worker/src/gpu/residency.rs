//! Which backends stay loaded within the memory budget.
//!
//! Backends start on first use. When a start would exceed the budget, idle
//! backends stop, least recently used first. Backends unused for the idle
//! time stop on their own.

use std::sync::Arc;
use std::time::Duration;

use awm_core::JobError;

use super::Backend;

pub struct Residency {
    budget: u64,
    idle_unload: Duration,
}

/// Keeps a backend started while held.
pub struct ResidencyGuard {
    backend: Arc<dyn Backend>,
}

impl ResidencyGuard {
    pub fn backend(&self) -> &Arc<dyn Backend> {
        &self.backend
    }
}

impl Residency {
    pub fn new(budget: u64, idle_unload: Duration) -> Self {
        Self {
            budget,
            idle_unload,
        }
    }

    pub fn budget(&self) -> u64 {
        self.budget
    }

    pub fn idle_unload(&self) -> Duration {
        self.idle_unload
    }

    /// Registers a backend; it stays stopped until acquired.
    pub fn add(&self, backend: Arc<dyn Backend>) {
        let _ = backend;
    }

    /// Starts the backend called `name` if needed, stopping idle backends to
    /// make room, and keeps it started while the guard lives. Fails with
    /// [`ErrorCode::ResourceExhausted`](awm_core::ErrorCode::ResourceExhausted)
    /// when the backends in use leave no room.
    pub async fn acquire(&self, name: &str) -> Result<ResidencyGuard, JobError> {
        let _ = name;
        Err(unimplemented())
    }

    /// Stops backends that are not held and were unused for the idle time.
    pub async fn unload_idle(&self) -> Result<(), JobError> {
        Err(unimplemented())
    }

    /// Stops every backend, for a pause. Held backends stop when released.
    pub async fn unload_all(&self) -> Result<(), JobError> {
        Err(unimplemented())
    }

    /// Names of the started backends.
    pub fn loaded(&self) -> Vec<String> {
        Vec::new()
    }

    /// Device memory held by the started backends, in bytes.
    pub fn memory_used(&self) -> u64 {
        0
    }
}

fn unimplemented() -> JobError {
    JobError::unimplemented("model residency")
}
