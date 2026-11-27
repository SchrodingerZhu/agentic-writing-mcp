//! Deletion of finished jobs after the retention period.

use std::sync::Arc;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;

use super::JobStore;

/// How often finished jobs are purged.
const PURGE_INTERVAL: Duration = Duration::from_secs(3600);

/// Deletes jobs that finished more than `retention_days` ago, at once and
/// then every hour, until `shutdown` is cancelled.
pub async fn purge_periodically(
    store: Arc<dyn JobStore>,
    retention_days: u32,
    shutdown: CancellationToken,
) {
    let retention = SignedDuration::from_hours(i64::from(retention_days) * 24);
    let mut interval = tokio::time::interval(PURGE_INTERVAL);
    interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = interval.tick() => {}
        }
        // A retention period beyond the time range keeps every job.
        let Ok(before) = Timestamp::now().checked_sub(retention) else {
            continue;
        };
        let store = store.clone();
        match tokio::task::spawn_blocking(move || store.purge_finished(before)).await {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => tracing::warn!(%error, "cannot purge finished jobs"),
            Err(error) => tracing::error!(%error, "purging finished jobs panicked"),
        }
    }
}

#[cfg(test)]
mod tests {
    use awm_core::{JobSpec, JobState, SlopSpec, TextFormat};

    use super::*;
    use crate::store::{JobRecord, RedbJobStore};

    #[tokio::test]
    async fn purges_at_start_until_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(RedbJobStore::open(&dir.path().join("jobs.redb")).unwrap());
        let spec = JobSpec::Slop(SlopSpec {
            text: "x".into(),
            format: TextFormat::Plain,
            token_level: false,
        });
        let mut job = JobRecord::new(
            "alice@h1".parse().unwrap(),
            spec,
            None,
            None,
            Timestamp::now(),
        );
        job.state = JobState::Cancelled;
        job.updated_at = Timestamp::now() - SignedDuration::from_hours(15 * 24);
        store.insert(&job).unwrap();

        let shutdown = CancellationToken::new();
        let task = tokio::spawn(purge_periodically(store.clone(), 14, shutdown.clone()));
        for _ in 0..200 {
            if store.get(job.id).unwrap().is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(store.get(job.id).unwrap(), None);
        shutdown.cancel();
        task.await.unwrap();
    }
}
