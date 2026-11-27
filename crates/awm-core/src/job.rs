//! Jobs: kinds, specifications, results and states.

use std::fmt;
use std::str::FromStr;

use jiff::Timestamp;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::JobError;
use crate::node::WorkerRole;
use crate::principal::Principal;
use crate::report::{ReviewPass, ReviewResult, SlopReport, SteReport};
use crate::spec::{ReviewSpec, SlopSpec, SteSpec};

/// A job id: a UUIDv7, so ids sort by creation time.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct JobId(#[schemars(with = "String")] pub Uuid);

impl JobId {
    /// A new id for the current time.
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }
}

impl Default for JobId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for JobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.hyphenated().fmt(f)
    }
}

impl FromStr for JobId {
    type Err = uuid::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Uuid::parse_str(s).map(Self)
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    Ste,
    Slop,
    Review,
}

impl JobKind {
    pub const ALL: [JobKind; 3] = [Self::Ste, Self::Slop, Self::Review];

    /// Version of this kind's analyzer. Bump it whenever the result for the
    /// same input may change, so cached results are not reused.
    pub fn analyzer_version(self) -> u32 {
        match self {
            Self::Ste => 1,
            Self::Slop => 1,
            Self::Review => 1,
        }
    }

    /// The worker role that runs jobs of this kind.
    pub fn role(self) -> WorkerRole {
        match self {
            Self::Ste => WorkerRole::Cpu,
            Self::Slop | Self::Review => WorkerRole::Gpu,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ste => "ste",
            Self::Slop => "slop",
            Self::Review => "review",
        }
    }
}

impl fmt::Display for JobKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown job kind {0:?}")]
pub struct ParseJobKindError(String);

impl FromStr for JobKind {
    type Err = ParseJobKindError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str() == s)
            .ok_or_else(|| ParseJobKindError(s.to_owned()))
    }
}

/// What to run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JobSpec {
    Ste(SteSpec),
    Slop(SlopSpec),
    Review(ReviewSpec),
}

impl JobSpec {
    pub fn kind(&self) -> JobKind {
        match self {
            Self::Ste(_) => JobKind::Ste,
            Self::Slop(_) => JobKind::Slop,
            Self::Review(_) => JobKind::Review,
        }
    }

    /// Brings equivalent requests into one form before hashing.
    pub fn normalize(&mut self) {
        match self {
            Self::Ste(spec) => spec.normalize(),
            Self::Slop(_) => {}
            Self::Review(spec) => spec.normalize(),
        }
    }
}

/// The output of a finished job.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JobResult {
    Ste(SteReport),
    Slop(SlopReport),
    Review(Box<ReviewResult>),
}

impl JobResult {
    pub fn kind(&self) -> JobKind {
        match self {
            Self::Ste(_) => JobKind::Ste,
            Self::Slop(_) => JobKind::Slop,
            Self::Review(_) => JobKind::Review,
        }
    }

    /// Questions the caller must answer before the job can finish: those of
    /// the first pass of a Best-mode review. A result with questions moves the
    /// job to [`JobState::AwaitingInput`] instead of completing it.
    pub fn pending_questions(&self) -> &[Question] {
        match self {
            Self::Review(review) if review.pass == ReviewPass::First => &review.questions,
            _ => &[],
        }
    }
}

/// How far a running job has come.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Progress {
    /// What the job is doing, for example "loading model" or "scoring".
    pub stage: String,
    pub done: u64,
    /// Zero when the total is not known.
    pub total: u64,
}

impl Progress {
    pub fn new(stage: impl Into<String>, done: u64, total: u64) -> Self {
        Self {
            stage: stage.into(),
            done,
            total,
        }
    }

    /// `done / total`, if the total is known.
    pub fn fraction(&self) -> Option<f64> {
        (self.total > 0).then(|| self.done.min(self.total) as f64 / self.total as f64)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Question {
    pub id: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Answer {
    /// Id of the question this answers.
    pub id: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Running {
        /// The node running the job.
        node: String,
        progress: Progress,
    },
    /// The job waits for the caller to answer its questions.
    AwaitingInput {
        questions: Vec<Question>,
    },
    Completed {
        /// True when the result came from the cache instead of a new run.
        cached: bool,
    },
    Failed(JobError),
    Cancelled,
}

impl JobState {
    /// Whether the job can no longer change.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Completed { .. } | Self::Failed(_) | Self::Cancelled
        )
    }

    /// Whether the job is queued, running or awaiting input.
    pub fn is_active(&self) -> bool {
        !self.is_terminal()
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running { .. } => "running",
            Self::AwaitingInput { .. } => "awaiting_input",
            Self::Completed { .. } => "completed",
            Self::Failed(_) => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

/// A job as clients see it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Job {
    pub id: JobId,
    pub kind: JobKind,
    pub owner: Principal,
    #[schemars(with = "String")]
    pub created_at: Timestamp,
    #[schemars(with = "String")]
    pub updated_at: Timestamp,
    pub state: JobState,
    /// Set when the job completed, and for the first pass of a Best-mode
    /// review while it awaits input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<JobResult>,
}

/// Input for the second pass of a Best-mode review.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FollowUp {
    pub first_pass: ReviewResult,
    pub answers: Vec<Answer>,
}

/// A job handed to a worker.
#[derive(Debug, Clone, PartialEq)]
pub struct Assignment {
    pub job_id: JobId,
    /// Starts at 1 and grows with every requeue.
    pub attempt: u32,
    pub spec: JobSpec,
    pub follow_up: Option<FollowUp>,
}

/// Which jobs to list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListJobsQuery {
    /// Include other users' jobs; requires an admin.
    pub all_users: bool,
    /// Only queued, running and awaiting-input jobs.
    pub active_only: bool,
    /// At most this many jobs; `None` means the server default.
    pub limit: Option<u32>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::{TextFormat, WritingType};

    #[test]
    fn spec_json_is_tagged() {
        let spec = JobSpec::Ste(SteSpec {
            text: "Close the valve.".into(),
            format: TextFormat::Plain,
            writing: WritingType::Procedural,
            technical_nouns: vec![],
            technical_verbs: vec![],
        });
        let json = serde_json::to_value(&spec).unwrap();
        assert_eq!(json["kind"], "ste");
        assert_eq!(serde_json::from_value::<JobSpec>(json).unwrap(), spec);
    }

    #[test]
    fn unknown_spec_fields_are_rejected() {
        let json = r#"{"kind": "slop", "text": "x", "tokens": true}"#;
        assert!(serde_json::from_str::<JobSpec>(json).is_err());
    }

    #[test]
    fn state_json() {
        let state = JobState::Completed { cached: true };
        let json = serde_json::to_string(&state).unwrap();
        assert_eq!(json, r#"{"status":"completed","cached":true}"#);
        assert!(state.is_terminal());
        assert!(!JobState::Queued.is_terminal());
    }

    #[test]
    fn job_kind_round_trip() {
        for kind in JobKind::ALL {
            assert_eq!(kind.as_str().parse::<JobKind>().unwrap(), kind);
        }
    }
}
