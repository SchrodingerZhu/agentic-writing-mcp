//! Minimal bindings to libllama: load a GGUF model, tokenize text, and
//! evaluate full-vocabulary logits for every position.
//!
//! Without the `link` feature the crate builds without llama.cpp and every
//! constructor fails with [`Error::NotLinked`].

use std::path::PathBuf;

/// Raw bindings generated from `llama.h`.
#[cfg(feature = "link")]
#[allow(
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    dead_code,
    unsafe_op_in_unsafe_fn,
    clippy::all
)]
pub mod sys {
    include!(concat!(env!("OUT_DIR"), "/bindings.rs"));
}

#[cfg(feature = "link")]
mod linked;
#[cfg(feature = "link")]
use linked as imp;

#[cfg(not(feature = "link"))]
mod unlinked;
#[cfg(not(feature = "link"))]
use unlinked as imp;

pub use imp::{Context, Model, init};

/// A token id of a model's vocabulary.
pub type Token = i32;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("built without llama.cpp; enable the `link` feature")]
    NotLinked,
    #[error("cannot load the model {}", .0.display())]
    Load(PathBuf),
    #[error("cannot create a llama.cpp context")]
    ContextInit,
    #[error("text of {0} bytes is too long to tokenize")]
    TextTooLong(usize),
    #[error("tokenization failed")]
    Tokenize,
    #[error("token {0} is not in the vocabulary")]
    InvalidToken(Token),
    #[error("batch of {len} tokens exceeds the batch size {max}")]
    BatchTooLarge { len: usize, max: usize },
    #[error("the context is full")]
    ContextFull,
    #[error("llama_decode failed with code {0}")]
    Decode(i32),
    #[error("no logits were kept for batch index {0}")]
    NoLogits(usize),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelParams {
    /// Layers to offload to the GPU; `u32::MAX` offloads all of them.
    pub gpu_layers: u32,
    pub use_mmap: bool,
}

impl Default for ModelParams {
    fn default() -> Self {
        Self {
            gpu_layers: u32::MAX,
            use_mmap: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextParams {
    /// Context length in tokens.
    pub n_ctx: u32,
    /// Tokens evaluated per batch; the context keeps logits for at most this
    /// many positions at a time.
    pub n_batch: u32,
    /// CPU threads; `None` uses every available CPU.
    pub threads: Option<u32>,
}

/// Logits of consecutive positions, one row of `n_vocab` values each.
#[derive(Debug, Clone, PartialEq)]
pub struct Logits {
    pub n_vocab: usize,
    pub data: Vec<f32>,
}

impl Logits {
    /// Number of positions.
    pub fn len(&self) -> usize {
        self.data.len().checked_div(self.n_vocab).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Logits after position `i`, predicting the token at `i + 1`.
    pub fn row(&self, i: usize) -> &[f32] {
        &self.data[i * self.n_vocab..(i + 1) * self.n_vocab]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logits_rows() {
        let logits = Logits {
            n_vocab: 2,
            data: vec![0.0, 1.0, 2.0, 3.0],
        };
        assert_eq!(logits.len(), 2);
        assert_eq!(logits.row(1), [2.0, 3.0]);
    }
}
