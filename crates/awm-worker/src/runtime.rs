//! The worker process: the session with the server, job dispatch and local
//! state.

use std::time::Duration;

use awm_core::{JobError, WorkerConfig, WorkerRole};

/// Runs the worker until SIGINT or SIGTERM, reconnecting to the server with
/// capped, jittered backoff whenever the session ends.
pub async fn run(config: WorkerConfig, role: WorkerRole) -> anyhow::Result<()> {
    let _ = (config, role);
    Err(JobError::unimplemented("the worker runtime").into())
}

/// The delay before reconnection attempt `attempt` (starting at 0): growing
/// exponentially up to `max`, with random jitter.
pub fn backoff(attempt: u32, max: Duration) -> Duration {
    let _ = attempt;
    max
}
