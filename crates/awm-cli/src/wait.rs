//! Waiting for jobs.

use std::io::{IsTerminal, Write};
use std::time::Duration;

use awm_client::{Client, ClientError};
use awm_core::{Job, JobId, JobState};
use futures::StreamExt;

/// Whether waiting for the job can stop: it finished or awaits answers.
pub fn settled(state: &JobState) -> bool {
    state.is_terminal() || matches!(state, JobState::AwaitingInput { .. })
}

/// Waits until the job finishes or awaits answers, calling `on_update` with
/// every state seen. Returns the job with its result.
///
/// The watch is opened again when the server restarts or the connection
/// drops; only errors about the job itself end the wait.
pub async fn wait_for_job(
    client: &Client,
    id: JobId,
    mut on_update: impl FnMut(&Job),
) -> anyhow::Result<Job> {
    loop {
        match watch_until_settled(client, id, &mut on_update).await {
            Ok(Some(job)) => return with_result(client, job).await,
            // The stream ended before the job settled.
            Ok(None) => {}
            Err(ClientError::Job(error)) if error.is_retryable() => {
                tracing::debug!(%error, "watch interrupted; retrying");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            Err(error) => return Err(error.into()),
        }
    }
}

async fn watch_until_settled(
    client: &Client,
    id: JobId,
    on_update: &mut impl FnMut(&Job),
) -> Result<Option<Job>, ClientError> {
    let mut stream = client.watch_job(id).await?;
    while let Some(job) = stream.next().await {
        let job = job?;
        on_update(&job);
        if settled(&job.state) {
            return Ok(Some(job));
        }
    }
    Ok(None)
}

/// The job with its result, fetched again if the watch left it out.
pub async fn with_result(client: &Client, job: Job) -> anyhow::Result<Job> {
    let has_result = matches!(
        job.state,
        JobState::Completed { .. } | JobState::AwaitingInput { .. }
    );
    if has_result && job.result.is_none() {
        Ok(client.get_job(job.id, Duration::ZERO).await?)
    } else {
        Ok(job)
    }
}

/// Shows a job's state on standard error while waiting: one line rewritten
/// in place on a terminal, otherwise one line per change.
pub struct ProgressLine {
    terminal: bool,
    last: String,
}

impl ProgressLine {
    pub fn new() -> Self {
        Self {
            terminal: std::io::stderr().is_terminal(),
            last: String::new(),
        }
    }

    pub fn update(&mut self, job: &Job) {
        let line = format!(
            "{} {}: {}",
            job.kind,
            job.id,
            crate::render::state_summary(&job.state)
        );
        if line == self.last {
            return;
        }
        let mut stderr = std::io::stderr().lock();
        let _ = if self.terminal {
            write!(stderr, "\r\x1b[2K{line}")
        } else {
            writeln!(stderr, "{line}")
        };
        let _ = stderr.flush();
        self.last = line;
    }

    /// Ends the rewritten line, so later output starts on a new line.
    pub fn finish(&mut self) {
        if self.terminal && !self.last.is_empty() {
            eprintln!();
            self.last.clear();
        }
    }
}
