//! Durable job records and the job state machine.
//!
//! The server keeps every job in a [`JobStore`]. A record holds what the
//! public [`Job`] view shows plus what the server needs to run the job again
//! after a restart: the spec, the cache key, attempts and worker affinity.

mod database;
mod retention;

use std::sync::Arc;

use awm_core::{
    Answer, CacheKey, FollowUp, Job, JobError, JobId, JobKind, JobResult, JobSpec, JobState,
    Principal, Progress, WorkerId,
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

pub use self::database::RedbJobStore;
pub use self::retention::purge_periodically;
use crate::Result;

/// Everything the server stores about a job.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobRecord {
    pub id: JobId,
    pub owner: Principal,
    /// The normalized spec.
    pub spec: JobSpec,
    /// Unset while no worker has reported the models that results of this
    /// kind depend on; computed at the first assignment then.
    pub key: Option<CacheKey>,
    /// An earlier job on a previous revision of the same document.
    pub revision_of: Option<JobId>,
    pub state: JobState,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Attempts started so far; the next assignment uses `attempts + 1`.
    pub attempts: u32,
    /// The worker of the latest attempt. The scheduler prefers it for the
    /// second pass of a Best-mode review and for later revisions.
    pub worker: Option<WorkerId>,
    /// Input of the second pass of a Best-mode review.
    pub follow_up: Option<FollowUp>,
    /// Set when completed, and for the first pass while awaiting input.
    pub result: Option<JobResult>,
}

impl JobRecord {
    /// A new queued job.
    pub fn new(
        owner: Principal,
        spec: JobSpec,
        key: Option<CacheKey>,
        revision_of: Option<JobId>,
        now: Timestamp,
    ) -> Self {
        Self {
            id: JobId::new(),
            owner,
            spec,
            key,
            revision_of,
            state: JobState::Queued,
            created_at: now,
            updated_at: now,
            attempts: 0,
            worker: None,
            follow_up: None,
            result: None,
        }
    }

    pub fn kind(&self) -> JobKind {
        self.spec.kind()
    }

    /// The job as clients see it; the result is left out unless asked for.
    pub fn view(&self, with_result: bool) -> Job {
        Job {
            id: self.id,
            kind: self.kind(),
            owner: self.owner.clone(),
            created_at: self.created_at,
            updated_at: self.updated_at,
            state: self.state.clone(),
            result: if with_result {
                self.result.clone()
            } else {
                None
            },
        }
    }

    /// Applies `transition` at `now`, or fails with
    /// [`ErrorCode::InvalidInput`](awm_core::ErrorCode::InvalidInput) when the
    /// job's state does not allow it. A requeue past `max_attempts` fails the
    /// job instead, and so does a requeue with an error that is not retryable.
    ///
    /// The legal transitions are:
    ///
    /// - queued to running when assigned;
    /// - running to running on progress;
    /// - running to awaiting input, to completed, or back to queued;
    /// - awaiting input to queued when answered, or to completed on timeout;
    /// - queued to completed with a cached result;
    /// - any active state to failed or cancelled.
    ///
    /// A failed transition leaves the record unchanged.
    pub fn apply(
        &mut self,
        transition: Transition,
        now: Timestamp,
        max_attempts: u32,
    ) -> Result<()> {
        let verb = transition.verb();
        let next = match (&self.state, transition) {
            (JobState::Queued, Transition::Assigned { worker, attempt }) => {
                if attempt != self.attempts + 1 {
                    return Err(JobError::invalid_input(format!(
                        "attempt {attempt} of job {} does not follow attempt {}",
                        self.id, self.attempts
                    )));
                }
                self.attempts = attempt;
                let node = worker.node.clone();
                self.worker = Some(worker);
                JobState::Running {
                    node,
                    progress: Progress::default(),
                }
            }
            (JobState::Running { node, .. }, Transition::Progress(progress)) => JobState::Running {
                node: node.clone(),
                progress,
            },
            (JobState::Running { .. }, Transition::AwaitingInput { result }) => {
                self.check_result(&result)?;
                let questions = result.pending_questions().to_vec();
                if questions.is_empty() {
                    return Err(JobError::invalid_input(format!(
                        "the result of job {} has no questions to answer",
                        self.id
                    )));
                }
                self.result = Some(result);
                JobState::AwaitingInput { questions }
            }
            (JobState::AwaitingInput { questions }, Transition::Answered(answers)) => {
                if let Some(answer) = answers
                    .iter()
                    .find(|answer| !questions.iter().any(|question| question.id == answer.id))
                {
                    return Err(JobError::invalid_input(format!(
                        "job {} has no question {:?}",
                        self.id, answer.id
                    )));
                }
                let first_pass = match self.result.take() {
                    Some(JobResult::Review(review)) => *review,
                    other => {
                        self.result = other;
                        return Err(JobError::internal(format!(
                            "job {} awaits input without a first-pass review",
                            self.id
                        )));
                    }
                };
                self.follow_up = Some(FollowUp {
                    first_pass,
                    answers,
                });
                JobState::Queued
            }
            (JobState::AwaitingInput { .. }, Transition::AnswerTimeout) => {
                JobState::Completed { cached: false }
            }
            (
                state @ (JobState::Queued | JobState::Running { .. }),
                Transition::Completed { result, cached },
            ) if cached || matches!(state, JobState::Running { .. }) => {
                self.check_result(&result)?;
                if !result.pending_questions().is_empty() {
                    return Err(JobError::invalid_input(format!(
                        "the result of job {} has unanswered questions",
                        self.id
                    )));
                }
                self.result = Some(result);
                JobState::Completed { cached }
            }
            (state, Transition::Failed(error)) if state.is_active() => JobState::Failed(error),
            (JobState::Running { .. }, Transition::Returned) => JobState::Queued,
            (JobState::Running { .. }, Transition::Requeued(error)) => {
                if !error.is_retryable() {
                    JobState::Failed(error)
                } else if self.attempts >= max_attempts {
                    JobState::Failed(JobError {
                        message: format!(
                            "{} (gave up after {} attempts)",
                            error.message, self.attempts
                        ),
                        ..error
                    })
                } else {
                    JobState::Queued
                }
            }
            (state, Transition::Cancelled) if state.is_active() => JobState::Cancelled,
            (state, _) => {
                return Err(JobError::invalid_input(format!(
                    "cannot {verb} job {}: it is {}",
                    self.id,
                    state.name()
                )));
            }
        };

        if next.is_terminal() {
            // The second-pass input is of no use any more, and only completed
            // jobs keep a result.
            self.follow_up = None;
            if !matches!(next, JobState::Completed { .. }) {
                self.result = None;
            }
        }
        self.state = next;
        self.updated_at = now;
        Ok(())
    }

    fn check_result(&self, result: &JobResult) -> Result<()> {
        if result.kind() == self.kind() {
            Ok(())
        } else {
            Err(JobError::invalid_input(format!(
                "a {} result does not fit {} job {}",
                result.kind(),
                self.kind(),
                self.id
            )))
        }
    }
}

/// A change of a job's state.
#[derive(Debug, Clone, PartialEq)]
pub enum Transition {
    /// A worker took the job; queued to running.
    Assigned {
        worker: WorkerId,
        attempt: u32,
    },
    /// The running job reported progress.
    Progress(Progress),
    /// The first pass of a Best-mode review finished with questions.
    AwaitingInput {
        result: JobResult,
    },
    /// The caller answered the questions; awaiting input to queued, with the
    /// follow-up set for the second pass.
    Answered(Vec<Answer>),
    /// No answers arrived in time; awaiting input to completed with the
    /// first-pass review.
    AnswerTimeout,
    Completed {
        result: JobResult,
        cached: bool,
    },
    /// A final error.
    Failed(JobError),
    /// The worker was lost or reported a retryable error; running to queued,
    /// or to failed once the attempts are used up.
    Requeued(JobError),
    /// The job was handed back for a reason unrelated to the job itself
    /// (its worker was paused at once); running to queued without counting
    /// towards the attempt limit.
    Returned,
    Cancelled,
}

impl Transition {
    /// What the transition does to a job, for error messages.
    fn verb(&self) -> &'static str {
        match self {
            Self::Assigned { .. } => "start",
            Self::Progress(_) => "report progress of",
            Self::AwaitingInput { .. } => "ask questions for",
            Self::Answered(_) => "answer the questions of",
            Self::AnswerTimeout => "end the question time of",
            Self::Completed { .. } => "complete",
            Self::Failed(_) => "fail",
            Self::Requeued(_) | Self::Returned => "requeue",
            Self::Cancelled => "cancel",
        }
    }
}

/// Which jobs to list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobFilter {
    /// Only jobs of this owner; `None` means all owners.
    pub owner: Option<Principal>,
    /// Only queued, running and awaiting-input jobs.
    pub active_only: bool,
    /// At most this many jobs; zero means no limit.
    pub limit: usize,
}

/// Durable storage of job records.
///
/// Methods block for at most one database transaction.
pub trait JobStore: Send + Sync + 'static {
    /// Stores a new record; fails if the id exists.
    fn insert(&self, record: &JobRecord) -> Result<()>;

    fn get(&self, id: JobId) -> Result<Option<JobRecord>>;

    /// Runs `change` on the record in one transaction and returns the stored
    /// result. Nothing is written when `change` fails. Fails with
    /// [`ErrorCode::NotFound`](awm_core::ErrorCode::NotFound) for an unknown id.
    fn update(
        &self,
        id: JobId,
        change: &mut dyn FnMut(&mut JobRecord) -> Result<()>,
    ) -> Result<JobRecord>;

    /// Matching records, newest first.
    fn list(&self, filter: &JobFilter) -> Result<Vec<JobRecord>>;

    /// All queued, running and awaiting-input records, oldest first; used to
    /// recover after a restart.
    fn active(&self) -> Result<Vec<JobRecord>>;

    /// The active record with this cache key, if any, so that equal requests
    /// share one execution.
    fn find_active(&self, key: &CacheKey) -> Result<Option<JobRecord>>;

    /// Deletes finished records last updated before `before`; returns how
    /// many were deleted.
    fn purge_finished(&self, before: Timestamp) -> Result<usize>;

    /// The model ids that workers last reported for `kind`, kept across
    /// restarts so that cache keys can be computed before a worker connects.
    fn model_ids(&self, kind: JobKind) -> Result<Option<Vec<String>>>;

    fn set_model_ids(&self, kind: JobKind, ids: &[String]) -> Result<()>;
}

/// Broadcasts every stored change of a job, for watchers and long polls.
#[derive(Debug, Clone)]
pub struct JobEvents {
    sender: broadcast::Sender<Arc<JobRecord>>,
}

impl JobEvents {
    /// Changes a slow receiver may lag behind before it misses some.
    const CAPACITY: usize = 1024;

    pub fn new() -> Self {
        Self {
            sender: broadcast::channel(Self::CAPACITY).0,
        }
    }

    pub fn publish(&self, record: JobRecord) {
        // Without receivers there is nobody to tell.
        let _ = self.sender.send(Arc::new(record));
    }

    /// Receives the changes published from now on. A receiver that lags
    /// should reread the jobs it watches from the store.
    pub fn subscribe(&self) -> broadcast::Receiver<Arc<JobRecord>> {
        self.sender.subscribe()
    }
}

impl Default for JobEvents {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use awm_core::node::WorkerRole;
    use awm_core::report::{ReviewPass, ReviewText};
    use awm_core::{
        ErrorCode, Question, REVIEW_LABEL, ReviewMode, ReviewResult, ReviewSpec, TextFormat,
    };
    use jiff::SignedDuration;

    use super::*;

    const MAX_ATTEMPTS: u32 = 3;

    fn review_job() -> JobRecord {
        let spec = JobSpec::Review(ReviewSpec {
            paper: "# Title\n\nBody.".into(),
            format: TextFormat::Markdown,
            mode: ReviewMode::Best,
            reviewer_num: 4,
            exclude_sections: vec![],
            replace_sections: Default::default(),
            strip_references: true,
        });
        JobRecord::new(
            "alice@h1".parse().unwrap(),
            spec,
            None,
            None,
            Timestamp::UNIX_EPOCH,
        )
    }

    fn review(pass: ReviewPass, questions: &[&str]) -> JobResult {
        JobResult::Review(Box::new(ReviewResult {
            label: REVIEW_LABEL.into(),
            mode: ReviewMode::Best,
            pass,
            meta_review: ReviewText::default(),
            reviews: vec![],
            decision: None,
            ratings: Default::default(),
            removed_sections: vec![],
            questions: questions
                .iter()
                .map(|id| Question {
                    id: (*id).into(),
                    text: format!("question {id}"),
                })
                .collect(),
            raw_text: None,
        }))
    }

    fn worker() -> WorkerId {
        WorkerId::new("gpu1", WorkerRole::Gpu)
    }

    /// Applies `transition` one second after the last update.
    fn apply(job: &mut JobRecord, transition: Transition) -> Result<()> {
        let now = job.updated_at + SignedDuration::from_secs(1);
        job.apply(transition, now, MAX_ATTEMPTS)
    }

    fn start(job: &mut JobRecord) {
        let attempt = job.attempts + 1;
        apply(
            job,
            Transition::Assigned {
                worker: worker(),
                attempt,
            },
        )
        .unwrap();
    }

    fn lost() -> JobError {
        JobError::new(ErrorCode::WorkerLost, "worker gone")
    }

    #[test]
    fn run_to_completion() {
        let mut job = review_job();
        start(&mut job);
        assert_eq!(job.attempts, 1);
        assert_eq!(job.worker, Some(worker()));
        let progress = Progress::new("reviewing", 10, 100);
        apply(&mut job, Transition::Progress(progress.clone())).unwrap();
        assert_eq!(
            job.state,
            JobState::Running {
                node: "gpu1".into(),
                progress
            }
        );

        let result = review(ReviewPass::Final, &[]);
        apply(
            &mut job,
            Transition::Completed {
                result: result.clone(),
                cached: false,
            },
        )
        .unwrap();
        assert_eq!(job.state, JobState::Completed { cached: false });
        assert_eq!(job.result, Some(result));
        assert_eq!(
            job.updated_at,
            Timestamp::UNIX_EPOCH + SignedDuration::from_secs(3)
        );
    }

    #[test]
    fn requeue_until_attempts_run_out() {
        let mut job = review_job();
        for attempt in 1..MAX_ATTEMPTS {
            start(&mut job);
            apply(&mut job, Transition::Requeued(lost())).unwrap();
            assert_eq!(job.state, JobState::Queued);
            assert_eq!(job.attempts, attempt);
        }
        start(&mut job);
        apply(&mut job, Transition::Requeued(lost())).unwrap();
        let JobState::Failed(error) = &job.state else {
            panic!("expected a failure, got {:?}", job.state);
        };
        assert_eq!(error.code, ErrorCode::WorkerLost);

        let mut job = review_job();
        start(&mut job);
        let error = JobError::invalid_input("bad paper");
        apply(&mut job, Transition::Requeued(error.clone())).unwrap();
        assert_eq!(job.state, JobState::Failed(error));
    }

    #[test]
    fn best_mode_answers_and_timeout() {
        let mut job = review_job();
        start(&mut job);
        let first = review(ReviewPass::First, &["q1", "q2"]);
        apply(
            &mut job,
            Transition::AwaitingInput {
                result: first.clone(),
            },
        )
        .unwrap();
        assert!(
            matches!(&job.state, JobState::AwaitingInput { questions } if questions.len() == 2)
        );
        assert_eq!(job.result, Some(first.clone()));

        let mut timed_out = job.clone();
        apply(&mut timed_out, Transition::AnswerTimeout).unwrap();
        assert_eq!(timed_out.state, JobState::Completed { cached: false });
        assert_eq!(timed_out.result, Some(first.clone()));

        let unknown = vec![Answer {
            id: "q9".into(),
            text: "?".into(),
        }];
        let before = job.clone();
        assert!(apply(&mut job, Transition::Answered(unknown)).is_err());
        assert_eq!(job, before);

        let answers = vec![Answer {
            id: "q1".into(),
            text: "Yes.".into(),
        }];
        apply(&mut job, Transition::Answered(answers.clone())).unwrap();
        assert_eq!(job.state, JobState::Queued);
        assert_eq!(job.result, None);
        let JobResult::Review(first_pass) = first else {
            unreachable!()
        };
        assert_eq!(
            job.follow_up,
            Some(FollowUp {
                first_pass: *first_pass,
                answers
            })
        );

        start(&mut job);
        assert_eq!(job.attempts, 2);
        apply(&mut job, Transition::Cancelled).unwrap();
        assert_eq!(job.follow_up, None);
    }

    #[test]
    fn illegal_transitions_leave_the_record_unchanged() {
        let mut job = review_job();
        let cases = [
            Transition::Progress(Progress::default()),
            Transition::Assigned {
                worker: worker(),
                attempt: 2,
            },
            Transition::Requeued(lost()),
            Transition::AnswerTimeout,
            Transition::Completed {
                result: review(ReviewPass::Final, &[]),
                cached: false,
            },
        ];
        for transition in cases {
            let before = job.clone();
            let error = apply(&mut job, transition).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert_eq!(job, before);
        }

        start(&mut job);
        let ste = JobResult::Ste(awm_core::SteReport {
            writing: Default::default(),
            issues: vec![],
            rule_counts: vec![],
            sentences: Default::default(),
            compliant_share: 1.0,
        });
        for transition in [
            Transition::Completed {
                result: ste,
                cached: false,
            },
            Transition::Completed {
                result: review(ReviewPass::First, &["q1"]),
                cached: false,
            },
            Transition::AwaitingInput {
                result: review(ReviewPass::Final, &[]),
            },
        ] {
            assert!(apply(&mut job, transition).is_err());
        }

        apply(&mut job, Transition::Cancelled).unwrap();
        let error = apply(&mut job, Transition::Cancelled).unwrap_err();
        assert_eq!(
            error.message,
            format!("cannot cancel job {}: it is cancelled", job.id)
        );
    }

    #[test]
    fn queued_job_completes_from_the_cache() {
        let mut job = review_job();
        let result = review(ReviewPass::Final, &[]);
        apply(
            &mut job,
            Transition::Completed {
                result,
                cached: true,
            },
        )
        .unwrap();
        assert_eq!(job.state, JobState::Completed { cached: true });
    }
}
