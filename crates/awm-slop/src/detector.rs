//! A machine-text classifier: DeBERTa-v3 with mean pooling and one linear
//! layer, on the CPU (`desklib/ai-text-detector-v1.01`).
//!
//! Because the head averages per-token hidden states before one linear layer,
//! the logit of a window of n tokens is exactly the sum of per-token terms
//! (w·hᵢ + b) / n.
//!
//! A text longer than one window is split into windows of nearly equal size,
//! each with its own `[CLS]` and `[SEP]` tokens. The document logit is the
//! token-weighted mean of the window logits, which is again a sum of terms
//! (w·hᵢ + b) / N over all N tokens. For a text that fits into one window this
//! is the output of the reference model.

use std::ops::Range;
use std::path::Path;

use candle_core::{D, DType, Device, Tensor};
use candle_nn::VarBuilder;
use candle_transformers::models::debertav2::{self, DebertaV2Model};
use tokenizers::Tokenizer;
use tokio_util::sync::CancellationToken;

use crate::{Result, SlopError};

/// Tokens the model accepts at once, including `[CLS]` and `[SEP]`.
pub const MAX_TOKENS: usize = 768;

/// The classifier output for one text.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DetectorOutput {
    /// Probability that the text is machine-generated.
    pub probability: f64,
    pub logit: f64,
    /// Byte range of each text token in the scored text.
    pub offsets: Vec<(usize, usize)>,
    /// Each text token's term of the logit. With `special`, they sum to
    /// `logit`.
    pub contributions: Vec<f64>,
    /// The summed terms of the `[CLS]` and `[SEP]` tokens, which belong to no
    /// part of the text.
    pub special: f64,
    /// N, the number of tokens the logit averages over, including `[CLS]`
    /// and `[SEP]` of every window.
    pub token_count: usize,
}

pub struct Detector {
    model: DebertaV2Model,
    tokenizer: Tokenizer,
    /// Classifier weight as a `(hidden, 1)` column.
    weight: Tensor,
    bias: f64,
    cls_id: u32,
    sep_id: u32,
    device: Device,
}

impl Detector {
    /// Loads the model and tokenizer from a downloaded repository:
    /// `config.json`, `tokenizer.json` and `model.safetensors`.
    pub fn load(dir: &Path) -> Result<Self> {
        let _span = tracing::info_span!("detector_load", dir = %dir.display()).entered();
        let files_error = |path: &Path, message: String| SlopError::ModelFiles {
            path: path.to_owned(),
            message,
        };

        let config_path = dir.join("config.json");
        let config_text = std::fs::read_to_string(&config_path)
            .map_err(|e| files_error(&config_path, e.to_string()))?;
        let mut config: debertav2::Config = serde_json::from_str(&config_text)
            .map_err(|e| files_error(&config_path, e.to_string()))?;
        widen_positions(&mut config, MAX_TOKENS);

        let tokenizer_path = dir.join("tokenizer.json");
        let mut tokenizer = Tokenizer::from_file(&tokenizer_path)
            .map_err(|e| files_error(&tokenizer_path, e.to_string()))?;
        // Windows are cut and wrapped here, not by the tokenizer.
        tokenizer
            .with_truncation(None)
            .map_err(|e| SlopError::Tokenizer(e.to_string()))?;
        tokenizer.with_padding(None);
        let special_id = |token: &str| {
            tokenizer
                .token_to_id(token)
                .ok_or_else(|| files_error(&tokenizer_path, format!("no {token} token")))
        };
        let cls_id = special_id("[CLS]")?;
        let sep_id = special_id("[SEP]")?;

        let device = Device::Cpu;
        let weights_path = dir.join("model.safetensors");
        std::fs::metadata(&weights_path).map_err(|e| files_error(&weights_path, e.to_string()))?;
        // SAFETY: the weights are a read-only download that nothing modifies
        // while it is mapped.
        let vb = unsafe {
            VarBuilder::from_mmaped_safetensors(&[&weights_path], debertav2::DTYPE, &device)?
        };
        let model = DebertaV2Model::load(vb.pp("model"), &config)?;
        let classifier = vb.pp("classifier");
        let weight = classifier.get((1, config.hidden_size), "weight")?.t()?;
        let bias = f64::from(classifier.get(1, "bias")?.to_vec1::<f32>()?[0]);

        Ok(Self {
            model,
            tokenizer,
            weight,
            bias,
            cls_id,
            sep_id,
            device,
        })
    }

    /// Scores `text`, in windows of at most [`MAX_TOKENS`] tokens. Blocks; run
    /// it on a blocking thread. Cancellation is checked between windows.
    pub fn score(&self, text: &str, cancel: &CancellationToken) -> Result<DetectorOutput> {
        let encoding = self
            .tokenizer
            .encode(text, false)
            .map_err(|e| SlopError::Tokenizer(e.to_string()))?;
        let ids = encoding.get_ids();

        let windows = split_windows(ids.len(), MAX_TOKENS - 2);
        let token_count = ids.len() + 2 * windows.len();
        let scale = 1.0 / token_count as f64;
        let mut contributions = Vec::with_capacity(ids.len());
        let mut special = 0.0;
        for window in windows {
            if cancel.is_cancelled() {
                return Err(SlopError::Cancelled);
            }
            let _span =
                tracing::debug_span!("detector_window", start = window.start, len = window.len())
                    .entered();
            let terms = self.window_terms(&ids[window])?;
            // The terms are [CLS, text tokens..., SEP].
            let (text_terms, cls_sep) = (
                &terms[1..terms.len() - 1],
                terms[0] + terms[terms.len() - 1],
            );
            special += cls_sep * scale;
            contributions.extend(text_terms.iter().map(|term| term * scale));
        }

        let logit = special + contributions.iter().sum::<f64>();
        Ok(DetectorOutput {
            probability: sigmoid(logit),
            logit,
            offsets: encoding.get_offsets().to_vec(),
            contributions,
            special,
            token_count,
        })
    }

    /// Runs one window and returns w·hᵢ + b for each of its tokens, including
    /// `[CLS]` and `[SEP]`.
    fn window_terms(&self, content: &[u32]) -> Result<Vec<f64>> {
        let mut input = Vec::with_capacity(content.len() + 2);
        input.push(self.cls_id);
        input.extend_from_slice(content);
        input.push(self.sep_id);
        let len = input.len();

        let input_ids = Tensor::from_vec(input, (1, len), &self.device)?;
        let mask = Tensor::ones((1, len), DType::U32, &self.device)?;
        let hidden = self.model.forward(&input_ids, None, Some(mask))?;
        let terms = hidden
            .squeeze(0)?
            .matmul(&self.weight)?
            .squeeze(D::Minus1)?
            .to_vec1::<f32>()?;
        Ok(terms
            .into_iter()
            .map(|t| f64::from(t) + self.bias)
            .collect())
    }
}

/// Lets the encoder accept `window` tokens without changing its outputs.
///
/// DeBERTa-v3 has no absolute position embeddings. candle uses
/// `max_position_embeddings` only to size a position-id table, and, when
/// `max_relative_positions` is unset, as the range of the log-bucketed
/// relative positions. The range is fixed first, so a larger table keeps the
/// bucketing of the reference implementation.
fn widen_positions(config: &mut debertav2::Config, window: usize) {
    if config.position_biased_input {
        return;
    }
    if config.max_relative_positions < 1 {
        config.max_relative_positions = config.max_position_embeddings as isize;
    }
    config.max_position_embeddings = config.max_position_embeddings.max(window);
}

/// Splits `n` tokens into the fewest windows of at most `capacity` tokens,
/// with sizes that differ by at most one. Empty text gives one empty window.
fn split_windows(n: usize, capacity: usize) -> Vec<Range<usize>> {
    let count = n.div_ceil(capacity).max(1);
    let (base, extra) = (n / count, n % count);
    let mut start = 0;
    (0..count)
        .map(|i| {
            let len = base + usize::from(i < extra);
            let range = start..start + len;
            start += len;
            range
        })
        .collect()
}

fn sigmoid(x: f64) -> f64 {
    1.0 / (1.0 + (-x).exp())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_are_balanced() {
        assert_eq!(split_windows(0, 766), vec![0..0]);
        assert_eq!(split_windows(766, 766), vec![0..766]);
        assert_eq!(split_windows(767, 766), vec![0..384, 384..767]);
        let windows = split_windows(2000, 766);
        assert_eq!(windows.len(), 3);
        assert_eq!(windows.last().map(|w| w.end), Some(2000));
        assert!(windows.iter().all(|w| w.len().abs_diff(667) <= 1));
    }

    /// Probabilities of the reference PyTorch model card implementation
    /// (`DesklibAIDetectionModel`, padded to 768 tokens, float32 on the CPU).
    #[test]
    fn matches_reference_model() {
        let Some(dir) = std::env::var_os("AWM_DESKLIB_DIR") else {
            eprintln!("AWM_DESKLIB_DIR is unset; skipping");
            return;
        };
        let detector = Detector::load(Path::new(&dir)).expect("load detector");
        let cancel = CancellationToken::new();
        let cases = [
            (
                "It is a truth universally acknowledged, that a single man in possession of a \
                 good fortune, must be in want of a wife. However little known the feelings or \
                 views of such a man may be on his first entering a neighbourhood, this truth is \
                 so well fixed in the minds of the surrounding families, that he is considered \
                 the rightful property of some one or other of their daughters.",
                78,
                0.267_052_829_265_594_5,
            ),
            (
                "Four score and seven years ago our fathers brought forth on this continent, a \
                 new nation, conceived in Liberty, and dedicated to the proposition that all men \
                 are created equal. Now we are engaged in a great civil war, testing whether \
                 that nation, or any nation so conceived and so dedicated, can long endure.",
                64,
                0.816_951_215_267_181_4,
            ),
            (
                "In today's fast-paced digital landscape, it's not just about working harder, \
                 but about working smarter. Let's delve into the transformative power of \
                 collaboration — a testament to the rich tapestry of human ingenuity.",
                47,
                0.999_939_918_518_066_4,
            ),
        ];
        for (text, tokens, probability) in cases {
            let output = detector.score(text, &cancel).expect("score");
            assert_eq!(output.token_count, tokens);
            assert!(
                (output.probability - probability).abs() < 1e-4,
                "{} vs {probability}",
                output.probability
            );
            let sum = output.special + output.contributions.iter().sum::<f64>();
            assert!((sum - output.logit).abs() < 1e-9);
        }
    }
}
