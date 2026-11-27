//! Token counts and the context budget.

use std::path::Path;

use awm_core::ContextPlan;

use crate::sections::Section;
use crate::{Result, ReviewError};

/// Counts tokens with the model's `tokenizer.json`.
pub struct TokenCounter {
    tokenizer: tokenizers::Tokenizer,
}

impl TokenCounter {
    pub fn from_file(path: &Path) -> Result<Self> {
        let tokenizer = tokenizers::Tokenizer::from_file(path)
            .map_err(|error| ReviewError::Tokenizer(error.to_string()))?;
        Ok(Self { tokenizer })
    }

    pub fn count(&self, text: &str) -> Result<u32> {
        let encoding = self
            .tokenizer
            .encode(text, false)
            .map_err(|error| ReviewError::Tokenizer(error.to_string()))?;
        u32::try_from(encoding.len()).map_err(|_| ReviewError::InvalidInput("text too long".into()))
    }
}

/// Tokens left for the paper in a slot of `slot_context` tokens, after the
/// prompt around it and the generated review.
pub fn paper_budget(slot_context: u32, prompt_tokens: u32, max_output_tokens: u32) -> u32 {
    slot_context
        .saturating_sub(prompt_tokens)
        .saturating_sub(max_output_tokens)
}

/// The context plan of `sections`, with cuts to suggest when they exceed
/// `budget`.
pub fn plan(sections: &[Section], counter: &TokenCounter, budget: u32) -> Result<ContextPlan> {
    let _ = (sections, counter, budget);
    Err(ReviewError::Unimplemented("context planning"))
}
