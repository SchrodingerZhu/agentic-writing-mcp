//! Binoculars: the perplexity of the text under a performer model, relative
//! to the cross-perplexity between an observer and the performer.
//!
//! For each token, nllᵢ = −log q_perf(xᵢ) and xentᵢ = −Σᵥ p_obs(v)·log q_perf(v);
//! the score is B = Σnll / Σxent. Lower scores suggest machine-generated text.

use std::path::Path;

use awm_llama::ModelParams;
use tokio_util::sync::CancellationToken;

use crate::{Result, SlopError};

/// Published threshold with a low false-positive rate.
pub const LOW_FPR_THRESHOLD: f64 = 0.8536;
/// Published threshold with the best accuracy.
pub const BEST_ACCURACY_THRESHOLD: f64 = 0.9015;

/// Per-token values of one text, in token order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TokenTerms {
    /// Byte range of each token in the scored text.
    pub offsets: Vec<(usize, usize)>,
    pub nll: Vec<f32>,
    pub xent: Vec<f32>,
}

impl TokenTerms {
    /// B = Σnll / Σxent over the tokens in `range`, or `None` when it holds
    /// no tokens.
    pub fn score(&self, range: std::ops::Range<usize>) -> Option<f64> {
        let nll: f64 = self
            .nll
            .get(range.clone())?
            .iter()
            .map(|&v| f64::from(v))
            .sum();
        let xent: f64 = self.xent.get(range)?.iter().map(|&v| f64::from(v)).sum();
        (xent > 0.0).then(|| nll / xent)
    }
}

/// The observer and performer models.
pub struct Binoculars {
    observer: awm_llama::Model,
    performer: awm_llama::Model,
}

impl Binoculars {
    /// Loads both models; they must share a vocabulary.
    pub fn load(observer: &Path, performer: &Path, params: &ModelParams) -> Result<Self> {
        let observer = awm_llama::Model::load(observer, params)?;
        let performer = awm_llama::Model::load(performer, params)?;
        Ok(Self {
            observer,
            performer,
        })
    }

    pub fn observer(&self) -> &awm_llama::Model {
        &self.observer
    }

    pub fn performer(&self) -> &awm_llama::Model {
        &self.performer
    }

    /// Per-token terms of `text`, in windows of at most 512 tokens that carry
    /// the preceding context forward. Blocks; run it on a blocking thread.
    pub fn token_terms(&self, text: &str, cancel: &CancellationToken) -> Result<TokenTerms> {
        let _ = (text, cancel);
        Err(SlopError::Unimplemented("Binoculars scoring"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn score_is_ratio_of_sums() {
        let terms = TokenTerms {
            offsets: vec![(0, 1), (1, 2)],
            nll: vec![1.0, 3.0],
            xent: vec![2.0, 2.0],
        };
        assert_eq!(terms.score(0..2), Some(1.0));
        assert_eq!(terms.score(2..2), None);
        assert_eq!(terms.score(0..3), None);
    }
}
