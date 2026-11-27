//! Per-kind queues of jobs waiting for a worker, ordered by priority with aging.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::time::Duration;

use awm_core::{JobId, JobKind, WorkerId};
use tokio::time::Instant;

/// Extra priority of the second pass of a Best-mode review: its caller is
/// waiting, and the worker that ran the first pass still holds its prompt.
pub(super) const FOLLOW_UP_BOOST: u64 = 2;

/// Extra priority of a job that ran before and lost its worker.
pub(super) const RETRY_BOOST: u64 = 1;

/// A job waiting for a worker.
#[derive(Debug, Clone)]
pub(super) struct QueuedJob {
    pub id: JobId,
    pub kind: JobKind,
    pub since: Instant,
    /// Ties between equal priorities go to the job queued first.
    pub seq: u64,
    pub boost: u64,
    /// The worker to prefer, for example the one that holds the prompt cache
    /// of an earlier revision.
    pub affinity: Option<WorkerId>,
}

impl QueuedJob {
    /// The boost plus one level per `aging` waited; `aging` of zero disables
    /// aging.
    pub fn priority(&self, now: Instant, aging: Duration) -> u64 {
        let waited = now.saturating_duration_since(self.since);
        let levels = match aging.as_millis() {
            0 => 0,
            step => (waited.as_millis() / step) as u64,
        };
        self.boost.saturating_add(levels)
    }
}

#[derive(Debug, Default)]
pub(super) struct JobQueues {
    by_kind: BTreeMap<JobKind, Vec<QueuedJob>>,
    next_seq: u64,
}

impl JobQueues {
    /// Adds a job; `seq` is assigned here.
    pub fn push(&mut self, mut job: QueuedJob) {
        job.seq = self.next_seq;
        self.next_seq += 1;
        self.by_kind.entry(job.kind).or_default().push(job);
    }

    pub fn contains(&self, id: JobId) -> bool {
        self.iter().any(|job| job.id == id)
    }

    pub fn remove(&mut self, id: JobId) -> Option<QueuedJob> {
        self.by_kind.values_mut().find_map(|jobs| {
            let index = jobs.iter().position(|job| job.id == id)?;
            Some(jobs.remove(index))
        })
    }

    pub fn len(&self, kind: JobKind) -> usize {
        self.by_kind.get(&kind).map_or(0, Vec::len)
    }

    pub fn iter(&self) -> impl Iterator<Item = &QueuedJob> {
        self.by_kind.values().flatten()
    }

    /// The jobs of `kind`, highest priority first.
    pub fn ordered(&self, kind: JobKind, now: Instant, aging: Duration) -> Vec<QueuedJob> {
        let mut jobs = self.by_kind.get(&kind).cloned().unwrap_or_default();
        jobs.sort_by_cached_key(|job| (Reverse(job.priority(now, aging)), job.seq));
        jobs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(since: Instant, boost: u64) -> QueuedJob {
        QueuedJob {
            id: JobId::new(),
            kind: JobKind::Ste,
            since,
            seq: 0,
            boost,
            affinity: None,
        }
    }

    #[test]
    fn boost_leads_until_older_jobs_age() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let mut queues = JobQueues::default();
        let old = job(start, 0);
        let boosted = job(at(30), RETRY_BOOST);
        queues.push(old.clone());
        queues.push(boosted.clone());

        let order = |now| -> Vec<JobId> {
            let ordered = queues.ordered(JobKind::Ste, now, Duration::from_secs(60));
            ordered.iter().map(|job| job.id).collect()
        };
        assert_eq!(order(at(30)), [boosted.id, old.id]);
        // Two levels each; the tie goes to the job queued first.
        assert_eq!(order(at(120)), [old.id, boosted.id]);

        assert!(queues.remove(old.id).is_some());
        assert!(!queues.contains(old.id));
        assert_eq!(queues.len(JobKind::Ste), 1);
    }
}
