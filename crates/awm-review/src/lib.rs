//! Paper review with DeepReviewer on `llama-server`.
//!
//! The paper is split into [sections], cut to the context [budget], and sent
//! with the [prompts] of the review mode. The model output is [parsed] into a
//! [`ReviewResult`]. In Best mode the first pass ends with questions for the
//! caller, and a [second pass](best) uses the answers.
//!
//! [parsed]: parse
//! [`ReviewResult`]: awm_core::ReviewResult

pub mod best;
pub mod budget;
pub mod client;
pub mod parse;
pub mod prompts;
pub mod sections;

use awm_core::{ContextPlan, ErrorCode, FollowUp, JobError, Progress, ReviewResult, ReviewSpec};
use tokio_util::sync::CancellationToken;

pub use budget::TokenCounter;
pub use client::LlamaServerClient;

#[derive(Debug, thiserror::Error)]
pub enum ReviewError {
    /// The paper does not fit; the plan lists its sections.
    #[error("the paper needs {} tokens but the budget is {}", .0.total, .0.budget)]
    ContextTooLong(ContextPlan),
    #[error("{0}")]
    InvalidInput(String),
    #[error("llama-server: {0}")]
    Server(String),
    #[error(transparent)]
    Http(#[from] reqwest::Error),
    #[error("tokenizer: {0}")]
    Tokenizer(String),
    #[error("cannot parse the model output: {0}")]
    Parse(String),
    #[error("cancelled")]
    Cancelled,
    #[error("{0} is not implemented")]
    Unimplemented(&'static str),
}

pub type Result<T, E = ReviewError> = std::result::Result<T, E>;

impl From<ReviewError> for JobError {
    fn from(error: ReviewError) -> Self {
        let code = match &error {
            ReviewError::ContextTooLong(plan) => return JobError::context_too_long(plan.clone()),
            ReviewError::InvalidInput(_) => ErrorCode::InvalidInput,
            ReviewError::Server(_) | ReviewError::Http(_) | ReviewError::Cancelled => {
                ErrorCode::Unavailable
            }
            ReviewError::Tokenizer(_) | ReviewError::Parse(_) => ErrorCode::Internal,
            ReviewError::Unimplemented(_) => ErrorCode::Unimplemented,
        };
        JobError::new(code, error.to_string())
    }
}

/// Reviews papers on one `llama-server`.
pub struct Reviewer {
    client: LlamaServerClient,
    counter: TokenCounter,
    /// Context length of one server slot, in tokens.
    slot_context: u32,
}

impl Reviewer {
    pub fn new(client: LlamaServerClient, counter: TokenCounter, slot_context: u32) -> Self {
        Self {
            client,
            counter,
            slot_context,
        }
    }

    pub fn client(&self) -> &LlamaServerClient {
        &self.client
    }

    /// Splits the paper into sections and counts their tokens against the
    /// budget, after the spec's exclusions and replacements.
    pub fn plan(&self, spec: &ReviewSpec) -> Result<ContextPlan> {
        let _ = (spec, &self.counter, self.slot_context);
        Err(ReviewError::Unimplemented("context planning"))
    }

    /// Reviews the paper. Fails with [`ReviewError::ContextTooLong`] before
    /// generating when the paper does not fit. With a Best-mode spec and no
    /// `follow_up`, returns the first pass with its questions.
    pub async fn review(
        &self,
        spec: &ReviewSpec,
        follow_up: Option<&FollowUp>,
        progress: &(dyn Fn(Progress) + Send + Sync),
        cancel: &CancellationToken,
    ) -> Result<ReviewResult> {
        let _ = (spec, follow_up, progress, cancel);
        Err(ReviewError::Unimplemented("paper review"))
    }
}
