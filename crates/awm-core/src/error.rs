//! Job error codes.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::report::ContextPlan;

/// Why a job or request failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The request is malformed or names something that does not apply.
    InvalidInput,
    /// The paper does not fit into the model context; see the context plan.
    ContextTooLong,
    /// The request needs a feature that this cluster does not offer.
    Unsupported,
    NotFound,
    PermissionDenied,
    /// The feature is not built yet.
    Unimplemented,
    /// A bug or an unexpected condition.
    Internal,
    /// The worker running the job disconnected or stopped renewing its lease.
    WorkerLost,
    Timeout,
    /// No worker can run the job right now, or a backend is not ready.
    Unavailable,
    /// The worker ran out of memory or another resource.
    ResourceExhausted,
}

impl ErrorCode {
    /// Whether the job may succeed when it runs again, possibly elsewhere.
    pub fn is_retryable(self) -> bool {
        match self {
            Self::WorkerLost | Self::Timeout | Self::Unavailable | Self::ResourceExhausted => true,
            Self::InvalidInput
            | Self::ContextTooLong
            | Self::Unsupported
            | Self::NotFound
            | Self::PermissionDenied
            | Self::Unimplemented
            | Self::Internal => false,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidInput => "invalid_input",
            Self::ContextTooLong => "context_too_long",
            Self::Unsupported => "unsupported",
            Self::NotFound => "not_found",
            Self::PermissionDenied => "permission_denied",
            Self::Unimplemented => "unimplemented",
            Self::Internal => "internal",
            Self::WorkerLost => "worker_lost",
            Self::Timeout => "timeout",
            Self::Unavailable => "unavailable",
            Self::ResourceExhausted => "resource_exhausted",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A failed job, or a failed request about one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, thiserror::Error)]
#[error("{code}: {message}")]
pub struct JobError {
    pub code: ErrorCode,
    pub message: String,
    /// Section table of a paper that does not fit; set with
    /// [`ErrorCode::ContextTooLong`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_plan: Option<ContextPlan>,
}

impl JobError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            context_plan: None,
        }
    }

    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidInput, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Internal, message)
    }

    pub fn unimplemented(what: impl fmt::Display) -> Self {
        Self::new(
            ErrorCode::Unimplemented,
            format!("{what} is not implemented"),
        )
    }

    pub fn context_too_long(plan: ContextPlan) -> Self {
        Self {
            code: ErrorCode::ContextTooLong,
            message: format!(
                "the paper needs {} tokens but the budget is {}",
                plan.total, plan.budget
            ),
            context_plan: Some(plan),
        }
    }

    pub fn is_retryable(&self) -> bool {
        self.code.is_retryable()
    }
}
