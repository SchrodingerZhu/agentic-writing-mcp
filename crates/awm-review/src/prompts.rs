//! Prompts per review mode.

use awm_core::{FollowUp, ReviewMode};

use crate::client::ChatMessage;
use crate::{Result, ReviewError};

/// Sampling temperature of every pass.
pub const TEMPERATURE: f32 = 0.4;
pub const TOP_P: f32 = 0.95;

/// The system prompt of `mode`.
pub fn system_prompt(mode: ReviewMode, reviewer_num: u32) -> Result<String> {
    let _ = (mode, reviewer_num);
    Err(ReviewError::Unimplemented("review prompts"))
}

/// The conversation of a pass: the system prompt, then the paper as the user
/// turn, then for a second pass the first pass and the caller's answers.
pub fn messages(
    mode: ReviewMode,
    reviewer_num: u32,
    paper: &str,
    follow_up: Option<&FollowUp>,
) -> Result<Vec<ChatMessage>> {
    let _ = (mode, reviewer_num, paper, follow_up);
    Err(ReviewError::Unimplemented("review prompts"))
}
