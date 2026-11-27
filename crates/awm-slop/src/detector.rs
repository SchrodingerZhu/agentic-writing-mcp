//! A machine-text classifier: DeBERTa-v3 with mean pooling and one linear
//! layer, on the CPU.
//!
//! Because the head averages per-token hidden states before one linear layer,
//! the logit is exactly the sum of per-token terms (w·hᵢ + b) / n.

use std::path::Path;

use crate::{Result, SlopError};

/// Tokens the model accepts at once.
pub const MAX_TOKENS: usize = 768;

/// The classifier output for one text.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DetectorOutput {
    /// Probability that the text is machine-generated.
    pub probability: f64,
    pub logit: f64,
    /// Byte range of each token in the scored text.
    pub offsets: Vec<(usize, usize)>,
    /// Each token's term of the logit; they sum to `logit`.
    pub contributions: Vec<f64>,
}

pub struct Detector {
    _private: (),
}

impl Detector {
    /// Loads the model and tokenizer from a downloaded repository.
    pub fn load(dir: &Path) -> Result<Self> {
        let _ = dir;
        Err(SlopError::Unimplemented("the detector"))
    }

    /// Scores `text`, in chunks of at most [`MAX_TOKENS`] tokens. Blocks; run
    /// it on a blocking thread.
    pub fn score(&self, text: &str) -> Result<DetectorOutput> {
        let _ = text;
        Err(SlopError::Unimplemented("the detector"))
    }
}
