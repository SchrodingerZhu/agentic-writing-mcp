//! Parsing the model output.

use awm_core::ReviewMode;
use awm_core::report::{ReviewPass, ReviewResult};

use crate::{Result, ReviewError};

/// Parses the `\boxed_review{}` and `\boxed_simreviewers{}` blocks, the
/// `## Section:` headings and the decision of `raw` into a labelled result.
pub fn parse(raw: &str, mode: ReviewMode, pass: ReviewPass) -> Result<ReviewResult> {
    let _ = (raw, mode, pass);
    Err(ReviewError::Unimplemented("review parsing"))
}
