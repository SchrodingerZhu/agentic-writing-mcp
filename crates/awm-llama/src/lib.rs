//! Minimal bindings to libllama: load a GGUF model, tokenize text, and
//! evaluate full-vocabulary logits for every position.
//!
//! Without the `link` feature the crate builds without llama.cpp and every
//! constructor fails with [`Error::NotLinked`].

use std::path::{Path, PathBuf};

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

/// A token id of a model's vocabulary.
pub type Token = i32;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("built without llama.cpp; enable the `link` feature")]
    NotLinked,
    #[error("cannot load the model {}", .0.display())]
    Load(PathBuf),
    #[error("llama.cpp failed: {0}")]
    Llama(String),
    #[error("{0} is not implemented")]
    Unimplemented(&'static str),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Initializes the llama.cpp backends once per process. Every constructor
/// calls it.
pub fn init() -> Result<()> {
    if cfg!(feature = "link") {
        Err(Error::Unimplemented("backend initialization"))
    } else {
        Err(Error::NotLinked)
    }
}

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

/// A loaded model. It is safe to share between threads; each thread
/// evaluates through its own [`Context`].
pub struct Model {
    _private: (),
}

impl Model {
    pub fn load(path: &Path, params: &ModelParams) -> Result<Self> {
        let _ = (path, params);
        init()?;
        Err(Error::Unimplemented("model loading"))
    }

    /// Size of the vocabulary, the length of one row of logits.
    pub fn n_vocab(&self) -> usize {
        0
    }

    /// Tokenizes `text`, adding the model's special tokens, such as BOS, when
    /// `add_special` is set.
    pub fn tokenize(&self, text: &str, add_special: bool) -> Result<Vec<Token>> {
        let _ = (text, add_special);
        Err(Error::Unimplemented("tokenization"))
    }

    /// The bytes that `token` stands for.
    pub fn token_bytes(&self, token: Token) -> Result<Vec<u8>> {
        let _ = token;
        Err(Error::Unimplemented("detokenization"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextParams {
    /// Context length in tokens.
    pub n_ctx: u32,
    /// Tokens evaluated per batch.
    pub n_batch: u32,
    /// CPU threads; `None` lets llama.cpp choose.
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

/// An evaluation context with its own KV cache.
pub struct Context<'m> {
    model: &'m Model,
}

impl<'m> Context<'m> {
    pub fn new(model: &'m Model, params: &ContextParams) -> Result<Self> {
        let _ = (model, params);
        Err(Error::Unimplemented("context creation"))
    }

    pub fn model(&self) -> &'m Model {
        self.model
    }

    /// Evaluates `tokens` after the tokens the context already holds, and
    /// returns the logits of every evaluated position.
    pub fn eval(&mut self, tokens: &[Token]) -> Result<Logits> {
        let _ = tokens;
        Err(Error::Unimplemented("evaluation"))
    }

    /// Forgets the evaluated tokens.
    pub fn clear(&mut self) {}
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
