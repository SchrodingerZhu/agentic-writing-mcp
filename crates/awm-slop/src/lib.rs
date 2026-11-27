//! Slop score and heat map.
//!
//! Three signals are computed per sentence and ranked:
//! [Binoculars](binoculars) with two causal language models, a
//! machine-text [detector] whose score splits into per-token terms, and
//! phrase [markers] that often appear in machine-generated text.
//! [`heatmap::build_report`] combines them into a [`SlopReport`].
//!
//! [`SlopReport`]: awm_core::SlopReport

pub mod binoculars;
pub mod calibrate;
pub mod detector;
pub mod heatmap;
pub mod markers;
mod text;

use std::path::PathBuf;

use awm_core::{ErrorCode, JobError};

#[derive(Debug, thiserror::Error)]
pub enum SlopError {
    #[error(transparent)]
    Llama(#[from] awm_llama::Error),
    #[error(transparent)]
    Candle(#[from] candle_core::Error),
    #[error("cannot load model files from {}: {message}", path.display())]
    ModelFiles { path: PathBuf, message: String },
    #[error("tokenizer: {0}")]
    Tokenizer(String),
    #[error("{0}")]
    InvalidInput(String),
    #[error("cancelled")]
    Cancelled,
    #[error("{0} is not implemented")]
    Unimplemented(&'static str),
}

pub type Result<T, E = SlopError> = std::result::Result<T, E>;

impl From<SlopError> for JobError {
    fn from(error: SlopError) -> Self {
        let code = match &error {
            SlopError::InvalidInput(_) => ErrorCode::InvalidInput,
            SlopError::Unimplemented(_) => ErrorCode::Unimplemented,
            SlopError::Cancelled | SlopError::ModelFiles { .. } => ErrorCode::Unavailable,
            SlopError::Llama(_) | SlopError::Candle(_) | SlopError::Tokenizer(_) => {
                ErrorCode::Internal
            }
        };
        JobError::new(code, error.to_string())
    }
}
