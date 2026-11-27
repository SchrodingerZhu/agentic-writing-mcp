//! Tool names and parameters.

use awm_core::Answer;
use schemars::JsonSchema;
use serde::Deserialize;

pub const CHECK_STE: &str = "check_ste";
pub const SCORE_SLOP: &str = "score_slop";
pub const REVIEW_PAPER: &str = "review_paper";
pub const PLAN_REVIEW_CONTEXT: &str = "plan_review_context";
pub const ANSWER_REVIEW_QUESTIONS: &str = "answer_review_questions";
pub const GET_JOB: &str = "get_job";
pub const CANCEL_JOB: &str = "cancel_job";
pub const LIST_JOBS: &str = "list_jobs";

/// Every tool, in the order agents see them.
pub const TOOLS: [&str; 8] = [
    CHECK_STE,
    SCORE_SLOP,
    REVIEW_PAPER,
    PLAN_REVIEW_CONTEXT,
    ANSWER_REVIEW_QUESTIONS,
    GET_JOB,
    CANCEL_JOB,
    LIST_JOBS,
];

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetJobParams {
    pub job_id: String,
    /// Seconds to wait for the job to finish or to ask questions.
    #[serde(default)]
    pub wait_secs: Option<u32>,
    /// First token of the per-token slop scores to return.
    #[serde(default)]
    pub token_offset: Option<usize>,
    /// Number of per-token slop scores to return.
    #[serde(default)]
    pub token_limit: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobIdParams {
    pub job_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListJobsParams {
    /// Only queued, running and awaiting-input jobs.
    #[serde(default)]
    pub active_only: bool,
    #[serde(default)]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AnswerReviewQuestionsParams {
    pub job_id: String,
    pub answers: Vec<Answer>,
}
