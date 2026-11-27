//! Binoculars: the perplexity of the text under a performer model, relative
//! to the cross-perplexity between an observer and the performer.
//!
//! Ported from the reference implementation of Hans et al., "Spotting LLMs
//! With Binoculars: Zero-Shot Detection of Machine-Generated Text" (2024),
//! <https://github.com/ahans30/Binoculars> (BSD-3-Clause).
//!
//! Position `i` predicts token `i + 1`. With `q` the performer's and `p` the
//! observer's next-token distributions at a position, its terms are
//! nll = −log q(next token) and xent = −Σᵥ p(v)·log q(v). [`TokenTerms`]
//! pairs each token from the second on with the terms of the position that
//! predicts it, so that B = Σnll / Σxent over any range of tokens.
//!
//! The document score keeps the reference's alignment, which the published
//! thresholds rely on: ppl is the mean nll over the n − 1 positions that have
//! a next token, x_ppl the mean xent over all n positions, the last included,
//! and the score is ppl / x_ppl. The reference also masks padding out of
//! x_ppl; a single text is never padded.
//!
//! The reference reads at most 512 tokens. Longer texts are read in windows
//! of at most 512 tokens; each window after the first starts with the last
//! 256 tokens of the previous one as context and scores only the positions
//! after them. Every position is scored once, so a text that fits one window
//! gets the reference's score.

use std::ops::Range;
use std::path::Path;

use awm_llama::{Context, ContextParams, Model, ModelParams, Token};
use tokio_util::sync::CancellationToken;

use crate::{Result, SlopError};

/// Published threshold with a low false-positive rate.
pub const LOW_FPR_THRESHOLD: f64 = 0.8536432310785527;
/// Published threshold with the best accuracy.
pub const BEST_ACCURACY_THRESHOLD: f64 = 0.9015310749276843;

/// Per-token values of one text, in token order, for every token but the
/// first, which no position predicts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TokenTerms {
    /// Byte range of each token in the scored text. A token that holds part
    /// of a multi-byte character starts or ends inside it.
    pub offsets: Vec<(usize, usize)>,
    pub nll: Vec<f32>,
    pub xent: Vec<f32>,
    /// xent of the last position, which predicts past the end of the text.
    /// Only the document score counts it.
    pub final_xent: f32,
}

impl TokenTerms {
    /// B = Σnll / Σxent over the tokens in `range`, or `None` when it holds
    /// no tokens.
    pub fn score(&self, range: Range<usize>) -> Option<f64> {
        let nll: f64 = self
            .nll
            .get(range.clone())?
            .iter()
            .map(|&v| f64::from(v))
            .sum();
        let xent: f64 = self.xent.get(range)?.iter().map(|&v| f64::from(v)).sum();
        (xent > 0.0).then(|| nll / xent)
    }

    /// The reference's ppl: mean nll over the tokens.
    pub fn ppl(&self) -> Option<f64> {
        if self.nll.is_empty() {
            return None;
        }
        Some(self.nll.iter().map(|&v| f64::from(v)).sum::<f64>() / self.nll.len() as f64)
    }

    /// The reference's x_ppl: mean xent over all positions, the last one
    /// included.
    pub fn x_ppl(&self) -> Option<f64> {
        if self.xent.is_empty() {
            return None;
        }
        let sum: f64 = self.xent.iter().map(|&v| f64::from(v)).sum();
        Some((sum + f64::from(self.final_xent)) / (self.xent.len() + 1) as f64)
    }

    /// The document score ppl / x_ppl, comparable with the published
    /// thresholds; `None` for texts of fewer than two tokens.
    pub fn document_score(&self) -> Option<f64> {
        Some(self.ppl()? / self.x_ppl()?)
    }

    /// mᵢ = τ·xentᵢ − nllᵢ for each token. Positive values pull the score
    /// below the threshold τ.
    pub fn margins(&self, tau: f64) -> impl Iterator<Item = f64> + '_ {
        self.nll
            .iter()
            .zip(&self.xent)
            .map(move |(&nll, &xent)| tau * f64::from(xent) - f64::from(nll))
    }
}

/// How texts are split into windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WindowOptions {
    /// Tokens the models read at once, context included.
    window: usize,
    /// Tokens of the previous window that each later window starts with.
    carried: usize,
    /// Tokens per decode call; bounds the logits held at once.
    batch: usize,
}

const WINDOWS: WindowOptions = WindowOptions {
    window: 512,
    carried: 256,
    batch: 128,
};

/// The observer and performer models.
pub struct Binoculars {
    observer: Model,
    performer: Model,
}

impl Binoculars {
    /// Loads both models; they must share a vocabulary.
    pub fn load(observer: &Path, performer: &Path, params: &ModelParams) -> Result<Self> {
        let observer = Model::load(observer, params)?;
        let performer = Model::load(performer, params)?;
        if observer.n_vocab() != performer.n_vocab() {
            return Err(SlopError::InvalidInput(format!(
                "the observer has {} tokens in its vocabulary but the performer has {}",
                observer.n_vocab(),
                performer.n_vocab()
            )));
        }
        Ok(Self {
            observer,
            performer,
        })
    }

    pub fn observer(&self) -> &Model {
        &self.observer
    }

    pub fn performer(&self) -> &Model {
        &self.performer
    }

    /// Per-token terms of `text`, in windows of at most 512 tokens that carry
    /// the preceding context forward. Blocks; run it on a blocking thread.
    #[tracing::instrument(skip_all, fields(bytes = text.len()))]
    pub fn token_terms(&self, text: &str, cancel: &CancellationToken) -> Result<TokenTerms> {
        let ids = self.observer.tokenize(text, true)?;
        if ids.len() < 2 {
            return Err(SlopError::InvalidInput(format!(
                "the text has {} tokens; Binoculars needs at least 2",
                ids.len()
            )));
        }
        let offsets = token_offsets(&self.observer, &ids, text)?;
        let params = ContextParams {
            n_ctx: WINDOWS.window as u32,
            n_batch: WINDOWS.batch as u32,
            threads: None,
        };
        let mut observer = Context::new(&self.observer, &params)?;
        let mut performer = Context::new(&self.performer, &params)?;
        let positions = score_positions(&mut observer, &mut performer, &ids, &WINDOWS, cancel)?;
        let terms = assemble(offsets, &positions);
        tracing::debug!(
            tokens = ids.len(),
            score = terms.document_score(),
            "scored text"
        );
        Ok(terms)
    }
}

/// Byte ranges of the tokens from the second on.
fn token_offsets(model: &Model, ids: &[Token], text: &str) -> Result<Vec<(usize, usize)>> {
    let mismatch = || SlopError::Tokenizer("token bytes do not reproduce the text".into());
    let mut offsets = Vec::with_capacity(ids.len());
    let mut offset = 0;
    for &id in ids {
        let bytes = model.token_bytes(id)?;
        let end = offset + bytes.len();
        if text.as_bytes().get(offset..end) != Some(bytes.as_slice()) {
            return Err(mismatch());
        }
        offsets.push((offset, end));
        offset = end;
    }
    if offset != text.len() {
        return Err(mismatch());
    }
    offsets.remove(0);
    Ok(offsets)
}

/// What scoring needs from an evaluation context.
trait LogitSource {
    fn clear(&mut self);
    fn decode(
        &mut self,
        tokens: &[Token],
        want_logits: impl FnMut(usize) -> bool,
    ) -> awm_llama::Result<()>;
    fn logits(&self, index: usize) -> awm_llama::Result<&[f32]>;
}

impl LogitSource for Context<'_> {
    fn clear(&mut self) {
        Context::clear(self);
    }

    fn decode(
        &mut self,
        tokens: &[Token],
        want_logits: impl FnMut(usize) -> bool,
    ) -> awm_llama::Result<()> {
        Context::decode(self, tokens, want_logits)
    }

    fn logits(&self, index: usize) -> awm_llama::Result<&[f32]> {
        Context::logits(self, index)
    }
}

/// Positions `context_start..end` are evaluated; `score_start..end` are
/// scored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Window {
    context_start: usize,
    score_start: usize,
    end: usize,
}

fn windows(n_tokens: usize, options: &WindowOptions) -> impl Iterator<Item = Window> + use<> {
    let WindowOptions {
        window, carried, ..
    } = *options;
    let first = Window {
        context_start: 0,
        score_start: 0,
        end: n_tokens.min(window),
    };
    std::iter::successors(Some(first), move |prev| {
        (prev.end < n_tokens).then(|| {
            let context_start = prev.end - carried;
            Window {
                context_start,
                score_start: prev.end,
                end: n_tokens.min(context_start + window),
            }
        })
    })
    .filter(|w| w.score_start < w.end)
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct PositionTerms {
    xent: f64,
    /// Absent at the last position, which has no next token.
    nll: Option<f64>,
}

fn score_positions<S: LogitSource>(
    observer: &mut S,
    performer: &mut S,
    ids: &[Token],
    options: &WindowOptions,
    cancel: &CancellationToken,
) -> Result<Vec<PositionTerms>> {
    let mut terms = Vec::with_capacity(ids.len());
    for window in windows(ids.len(), options) {
        observer.clear();
        performer.clear();
        let mut start = window.context_start;
        while start < window.end {
            if cancel.is_cancelled() {
                return Err(SlopError::Cancelled);
            }
            let end = window.end.min(start + options.batch);
            let wanted = |i: usize| start + i >= window.score_start;
            observer.decode(&ids[start..end], wanted)?;
            performer.decode(&ids[start..end], wanted)?;
            for pos in start.max(window.score_start)..end {
                let index = pos - start;
                terms.push(position_terms(
                    observer.logits(index)?,
                    performer.logits(index)?,
                    ids.get(pos + 1).copied(),
                ));
            }
            start = end;
        }
    }
    Ok(terms)
}

/// Terms of one position from the observer's logits `p` and the performer's
/// logits `q`, in one pass over the vocabulary.
fn position_terms(p: &[f32], q: &[f32], next: Option<Token>) -> PositionTerms {
    let max_p = f64::from(p.iter().copied().fold(f32::NEG_INFINITY, f32::max));
    let max_q = f64::from(q.iter().copied().fold(f32::NEG_INFINITY, f32::max));
    let (mut sum_p, mut sum_pq, mut sum_q) = (0.0, 0.0, 0.0);
    for (&pv, &qv) in p.iter().zip(q) {
        let (pv, qv) = (f64::from(pv), f64::from(qv));
        let weight = (pv - max_p).exp();
        sum_p += weight;
        sum_pq += weight * qv;
        sum_q += (qv - max_q).exp();
    }
    // log Σᵥ exp(q_v), so that log q(v) = q_v − log_norm.
    let log_norm = max_q + f64::ln(sum_q);
    let next_logit = next.and_then(|t| q.get(usize::try_from(t).ok()?));
    PositionTerms {
        xent: log_norm - sum_pq / sum_p,
        nll: next_logit.map(|&qt| log_norm - f64::from(qt)),
    }
}

/// Pairs each token from the second on with the position that predicts it.
fn assemble(offsets: Vec<(usize, usize)>, positions: &[PositionTerms]) -> TokenTerms {
    let (last, predicting) = positions
        .split_last()
        .expect("texts have at least two tokens");
    debug_assert_eq!(predicting.len(), offsets.len());
    TokenTerms {
        offsets,
        nll: predicting
            .iter()
            .map(|p| p.nll.unwrap_or(f64::NAN) as f32)
            .collect(),
        xent: predicting.iter().map(|p| p.xent as f32).collect(),
        final_xent: last.xent as f32,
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
            final_xent: 5.0,
        };
        assert_eq!(terms.score(0..2), Some(1.0));
        assert_eq!(terms.score(2..2), None);
        assert_eq!(terms.score(0..3), None);
        // ppl over the two predicted tokens, x_ppl over all three positions.
        assert_eq!(terms.ppl(), Some(2.0));
        assert_eq!(terms.x_ppl(), Some(3.0));
        let margins: Vec<f64> = terms.margins(0.5).collect();
        assert_eq!(margins, [0.0, -2.0]);
    }

    #[test]
    fn shareable_between_threads() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Binoculars>();
    }

    #[test]
    fn uniform_performer_has_log_vocab_terms() {
        let terms = position_terms(&[3.0, -1.0, 0.5, 2.0], &[0.25; 4], Some(2));
        let ln4 = 4f64.ln();
        assert!((terms.xent - ln4).abs() < 1e-12);
        assert!((terms.nll.unwrap() - ln4).abs() < 1e-12);
    }

    #[test]
    fn position_terms_match_direct_formula() {
        let p = [1.0f32, 2.0, -3.0];
        let q = [0.5f32, -0.5, 4.0];
        let softmax = |x: &[f32]| {
            let z: f64 = x.iter().map(|&v| f64::from(v).exp()).sum();
            x.iter()
                .map(|&v| f64::from(v).exp() / z)
                .collect::<Vec<_>>()
        };
        let (pp, qq) = (softmax(&p), softmax(&q));
        let xent: f64 = -pp.iter().zip(&qq).map(|(a, b)| a * b.ln()).sum::<f64>();
        let terms = position_terms(&p, &q, Some(0));
        assert!((terms.xent - xent).abs() < 1e-12);
        assert!((terms.nll.unwrap() + qq[0].ln()).abs() < 1e-12);
        assert_eq!(position_terms(&p, &q, None).nll, None);
    }

    #[test]
    fn windows_score_each_position_once() {
        let options = WindowOptions {
            window: 8,
            carried: 3,
            batch: 2,
        };
        for n in 0..40 {
            let mut next = 0;
            for w in windows(n, &options) {
                assert_eq!(w.score_start, next);
                assert!(w.end - w.context_start <= options.window);
                assert_eq!(
                    w.score_start - w.context_start,
                    options.carried.min(w.score_start)
                );
                next = w.end;
            }
            assert_eq!(next, n);
        }
    }

    /// Logits that depend only on the current token, so the terms do not
    /// depend on the windows. Checks that contexts never overflow.
    struct Bigram {
        table: Vec<Vec<f32>>,
        held: usize,
        capacity: usize,
        batch: Vec<Token>,
        wanted: Vec<bool>,
    }

    impl Bigram {
        fn new(vocab: usize, seed: usize, capacity: usize) -> Self {
            let table = (0..vocab)
                .map(|a| {
                    (0..vocab)
                        .map(|b| ((a * 31 + b * 17 + seed) % 13) as f32 / 3.0)
                        .collect()
                })
                .collect();
            Self {
                table,
                held: 0,
                capacity,
                batch: Vec::new(),
                wanted: Vec::new(),
            }
        }
    }

    impl LogitSource for Bigram {
        fn clear(&mut self) {
            self.held = 0;
        }

        fn decode(
            &mut self,
            tokens: &[Token],
            want_logits: impl FnMut(usize) -> bool,
        ) -> awm_llama::Result<()> {
            self.held += tokens.len();
            assert!(self.held <= self.capacity);
            self.batch = tokens.to_vec();
            self.wanted = (0..tokens.len()).map(want_logits).collect();
            Ok(())
        }

        fn logits(&self, index: usize) -> awm_llama::Result<&[f32]> {
            if !self.wanted[index] {
                return Err(awm_llama::Error::NoLogits(index));
            }
            Ok(&self.table[self.batch[index] as usize])
        }
    }

    fn run(ids: &[Token], options: &WindowOptions) -> TokenTerms {
        let positions = score_positions(
            &mut Bigram::new(5, 1, options.window),
            &mut Bigram::new(5, 7, options.window),
            ids,
            options,
            &CancellationToken::new(),
        )
        .unwrap();
        assemble((1..ids.len()).map(|i| (i, i + 1)).collect(), &positions)
    }

    #[test]
    fn windows_do_not_change_context_free_terms() {
        let ids: Vec<Token> = (0..37).map(|i| (i * 7 % 5) as Token).collect();
        let whole = run(
            &ids,
            &WindowOptions {
                window: 64,
                carried: 0,
                batch: 64,
            },
        );
        let windowed = run(
            &ids,
            &WindowOptions {
                window: 8,
                carried: 3,
                batch: 3,
            },
        );
        assert_eq!(whole.nll.len(), ids.len() - 1);
        assert_eq!(whole, windowed);

        let observer = Bigram::new(5, 1, 0);
        let performer = Bigram::new(5, 7, 0);
        let last = *ids.last().unwrap() as usize;
        let final_xent = position_terms(&observer.table[last], &performer.table[last], None).xent;
        assert!((f64::from(whole.final_xent) - final_xent).abs() < 1e-6);
    }

    #[test]
    fn cancelled_scoring_stops() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let result = score_positions(
            &mut Bigram::new(3, 0, 512),
            &mut Bigram::new(3, 1, 512),
            &[0, 1, 2],
            &WINDOWS,
            &cancel,
        );
        assert!(matches!(result, Err(SlopError::Cancelled)));
    }
}
