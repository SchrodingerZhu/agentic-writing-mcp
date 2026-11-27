//! Waiting for a job to settle.

use std::time::Duration;

use awm_core::{Job, JobError, JobId, JobState};
use tokio::time::Instant;

use crate::api::JobApi;

/// The intervals of a wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// How often a wait reports progress. Each report also keeps the agent's
    /// connection from looking idle.
    pub report_interval: Duration,
    /// Shortest time between two polls, in case the server answers a long
    /// poll early without a change.
    pub min_poll_interval: Duration,
    /// Pause after a transient error before polling again.
    pub retry_delay: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            report_interval: Duration::from_secs(15),
            min_poll_interval: Duration::from_secs(1),
            retry_delay: Duration::from_secs(2),
        }
    }
}

/// Whether the caller has to act before the job can change: it finished, or
/// it waits for answers.
pub fn is_settled(state: &JobState) -> bool {
    state.is_terminal() || matches!(state, JobState::AwaitingInput { .. })
}

/// Polls job `id` until it settles or `wait` elapses, and returns its last
/// state. `report` sees the job after every report interval that ends
/// without the job settling, and the wait goes on when its future is done.
///
/// Transient errors, such as a restarting server, are retried while time
/// remains. With `wait` zero the job is fetched once.
pub async fn wait_for_job<R>(
    api: &dyn JobApi,
    id: JobId,
    wait: Duration,
    timing: Timing,
    mut report: impl FnMut(&Job) -> R,
) -> Result<Job, JobError>
where
    R: Future<Output = ()>,
{
    let deadline = Instant::now() + wait;
    let mut last_report = Instant::now();
    loop {
        let started = Instant::now();
        let poll = deadline
            .saturating_duration_since(started)
            .min(timing.report_interval);
        match api.get_job(id, poll).await {
            Ok(job) if is_settled(&job.state) || Instant::now() >= deadline => return Ok(job),
            Ok(job) => {
                tokio::time::sleep_until((started + timing.min_poll_interval).min(deadline)).await;
                if last_report.elapsed() >= timing.report_interval {
                    last_report = Instant::now();
                    report(&job).await;
                }
            }
            Err(error)
                if error.is_retryable() && Instant::now() + timing.retry_delay < deadline =>
            {
                tracing::debug!(%id, %error, "retrying a failed poll");
                tokio::time::sleep(timing.retry_delay).await;
            }
            Err(error) => return Err(error),
        }
    }
}
