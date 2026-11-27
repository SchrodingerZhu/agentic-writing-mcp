//! The two passes of a Best-mode review.

use awm_core::{FollowUp, Question};

use crate::client::ChatMessage;
use crate::{Result, ReviewError};

/// The questions that end a first pass, with stable ids.
pub fn questions(raw: &str) -> Result<Vec<Question>> {
    let _ = raw;
    Err(ReviewError::Unimplemented("Best-mode questions"))
}

/// The user turn that gives the caller's answers to the second pass.
pub fn answers_turn(follow_up: &FollowUp) -> Result<ChatMessage> {
    let _ = follow_up;
    Err(ReviewError::Unimplemented("Best-mode answers"))
}
