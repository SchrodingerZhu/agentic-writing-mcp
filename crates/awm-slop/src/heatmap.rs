//! Combining the signals into sentence scores, ranked spans and the token
//! heat map.
//!
//! Each signal gives a sentence a suspicion between 0 and 1 that is 1/2 at the
//! signal's own decision point:
//!
//! - Binoculars: σ((τ − Bₛ) / s), where Bₛ = Σnll / Σxent over the sentence's
//!   tokens, τ is the low false-positive threshold and s is the gap between the
//!   two published thresholds. Sentences with fewer than
//!   [`MIN_SENTENCE_TOKENS`] tokens get no Binoculars value.
//! - Detector: σ(ℓₛ − logit(t)), where ℓₛ is the mean of the sentence's token
//!   terms w·hᵢ + b, that is, the logit the classifier head gives these tokens
//!   alone, and t is the detector threshold.
//! - Markers: k / (k + 1) for k markers in the sentence.
//!
//! The rank score is the mean of the values a sentence has.

use awm_core::SlopSpec;
use awm_core::report::{
    BinocularsSignal, BinocularsThresholds, DetectorSignal, MarkerHit, MarkerSignal, RankedSpan,
    SlopReport, SlopSentence, SlopSignals, TokenScore,
};

use crate::binoculars::{BEST_ACCURACY_THRESHOLD, LOW_FPR_THRESHOLD, TokenTerms};
use crate::calibrate::Thresholds;
use crate::detector::DetectorOutput;
use crate::markers::word_count;
use crate::text::{LineIndex, sentences};
use crate::{Result, SlopError};

/// Tokens over which the heat values are smoothed.
pub const SMOOTHING_WINDOW: usize = 24;

/// Binoculars tokens a sentence needs for its own score.
pub const MIN_SENTENCE_TOKENS: usize = 8;

/// Most spans in [`SlopReport::top_spans`].
pub const TOP_SPANS: usize = 10;

/// The heat of each token, mᵢ = τ·xentᵢ − nllᵢ, smoothed over
/// [`SMOOTHING_WINDOW`] tokens, where τ is the Binoculars threshold. Higher
/// values are more suspicious.
pub fn heat(terms: &TokenTerms, tau: f64) -> Vec<f32> {
    let margins = terms
        .nll
        .iter()
        .zip(&terms.xent)
        .map(|(&nll, &xent)| tau * f64::from(xent) - f64::from(nll));
    let prefix: Vec<f64> = std::iter::once(0.0)
        .chain(margins.scan(0.0, |sum, m| {
            *sum += m;
            Some(*sum)
        }))
        .collect();
    let len = prefix.len() - 1;
    let half = SMOOTHING_WINDOW / 2;
    (0..len)
        .map(|i| {
            let lo = i.saturating_sub(half);
            let hi = (i + SMOOTHING_WINDOW - half).min(len);
            ((prefix[hi] - prefix[lo]) / (hi - lo) as f64) as f32
        })
        .collect()
}

/// Builds the report on `spec.text` from the three signals, which must all be
/// computed on `spec.text`.
pub fn build_report(
    spec: &SlopSpec,
    binoculars: &TokenTerms,
    detector: &DetectorOutput,
    markers: Vec<MarkerHit>,
    thresholds: &Thresholds,
) -> Result<SlopReport> {
    let text = spec.text.as_str();
    // The published thresholds hold for the reference alignment, which also
    // counts the cross-entropy at the final position.
    let document_score = binoculars
        .document_score()
        .ok_or_else(|| SlopError::InvalidInput("the text has no tokens to score".into()))?;

    let ranges = sentences(text);
    let index = LineIndex::new(text);
    let mut sums = vec![SentenceSums::default(); ranges.len()];
    for (&(start, end), (&nll, &xent)) in binoculars
        .offsets
        .iter()
        .zip(binoculars.nll.iter().zip(&binoculars.xent))
    {
        if let Some(s) = sentence_of(&ranges, start, end) {
            sums[s].nll += f64::from(nll);
            sums[s].xent += f64::from(xent);
            sums[s].binoculars_tokens += 1;
        }
    }
    for (&(start, end), &contribution) in detector.offsets.iter().zip(&detector.contributions) {
        if let Some(s) = sentence_of(&ranges, start, end) {
            sums[s].detector += contribution;
            sums[s].detector_tokens += 1;
        }
    }
    let mut sentence_markers = vec![Vec::new(); ranges.len()];
    let marker_count = markers.len();
    for hit in markers {
        if let Some(s) = sentence_of(&ranges, hit.span.start_byte, hit.span.start_byte + 1) {
            sentence_markers[s].push(hit);
        }
    }

    let tau = thresholds.binoculars_low_fpr;
    let detector_logit_threshold = logit(thresholds.detector);
    let mut ranked = Vec::new();
    let sentences: Vec<SlopSentence> = ranges
        .into_iter()
        .zip(sums)
        .zip(sentence_markers)
        .map(|((range, sums), markers)| {
            let binoculars = (sums.binoculars_tokens >= MIN_SENTENCE_TOKENS && sums.xent > 0.0)
                .then(|| sums.nll / sums.xent);
            // The mean token term w·hᵢ + b; contributions are scaled by 1/N.
            let detector_logit = (sums.detector_tokens > 0)
                .then(|| sums.detector * detector.token_count as f64 / sums.detector_tokens as f64);

            let mut suspicion = Vec::with_capacity(3);
            let mut reasons = Vec::new();
            if let Some(b) = binoculars {
                suspicion.push(sigmoid((tau - b) / BINOCULARS_SCALE));
                if b < tau {
                    reasons.push(format!("Binoculars score {b:.3} is below {tau:.3}"));
                }
            }
            if let Some(l) = detector_logit {
                suspicion.push(sigmoid(l - detector_logit_threshold));
                let p = sigmoid(l);
                if p >= thresholds.detector {
                    reasons.push(format!(
                        "detector probability {p:.2} for this sentence is at least {:.2}",
                        thresholds.detector
                    ));
                }
            }
            let k = markers.len() as f64;
            suspicion.push(k / (k + 1.0));
            if !markers.is_empty() {
                let names: Vec<String> = markers
                    .iter()
                    .map(|m| format!("\"{}\"", m.marker))
                    .collect();
                reasons.push(format!("phrase markers: {}", names.join(", ")));
            }
            let rank_score = suspicion.iter().sum::<f64>() / suspicion.len() as f64;

            let span = index.span(range.clone());
            let sentence_text = text[range].to_owned();
            if !reasons.is_empty() {
                ranked.push(RankedSpan {
                    span,
                    text: sentence_text.clone(),
                    score: rank_score,
                    reasons,
                });
            }
            SlopSentence {
                span,
                text: sentence_text,
                binoculars,
                detector_contribution: sums.detector,
                markers,
                rank_score,
            }
        })
        .collect();
    ranked.sort_by(|a, b| b.score.total_cmp(&a.score));
    ranked.truncate(TOP_SPANS);

    let words = word_count(text);
    let per_thousand_words = if words == 0 {
        0.0
    } else {
        marker_count as f64 * 1000.0 / words as f64
    };
    let tokens = spec.token_level.then(|| {
        binoculars
            .offsets
            .iter()
            .zip(binoculars.nll.iter().zip(&binoculars.xent))
            .zip(heat(binoculars, tau))
            .map(
                |((&(start_byte, end_byte), (&nll, &xent)), heat)| TokenScore {
                    start_byte,
                    end_byte,
                    nll,
                    xent,
                    heat,
                },
            )
            .collect()
    });

    Ok(SlopReport {
        signals: SlopSignals {
            binoculars: BinocularsSignal {
                score: document_score,
                thresholds: BinocularsThresholds {
                    low_fpr: thresholds.binoculars_low_fpr,
                    best_accuracy: thresholds.binoculars_best_accuracy,
                    calibrated: thresholds.calibrated,
                },
            },
            detector: DetectorSignal {
                probability: detector.probability,
                threshold: thresholds.detector,
            },
            markers: MarkerSignal {
                count: u32::try_from(marker_count).unwrap_or(u32::MAX),
                per_thousand_words,
            },
        },
        sentences,
        top_spans: ranked,
        tokens,
    })
}

/// Width of the Binoculars suspicion curve: the gap between the published
/// thresholds.
const BINOCULARS_SCALE: f64 = BEST_ACCURACY_THRESHOLD - LOW_FPR_THRESHOLD;

#[derive(Debug, Clone, Copy, Default)]
struct SentenceSums {
    nll: f64,
    xent: f64,
    binoculars_tokens: usize,
    detector: f64,
    detector_tokens: usize,
}

/// The sentence that holds the last byte of a token, if any. Tokenizers often
/// attach the preceding space to a token, so its first byte may lie between
/// sentences.
fn sentence_of(sentences: &[std::ops::Range<usize>], start: usize, end: usize) -> Option<usize> {
    let anchor = end.saturating_sub(1).max(start);
    let i = sentences
        .partition_point(|r| r.start <= anchor)
        .checked_sub(1)?;
    (anchor < sentences[i].end).then_some(i)
}

fn sigmoid(x: f64) -> f64 {
    1.0 / (1.0 + (-x).exp())
}

fn logit(p: f64) -> f64 {
    (p / (1.0 - p)).ln()
}

#[cfg(test)]
mod tests {
    use super::*;
    use awm_core::TextFormat;

    #[test]
    fn heat_is_a_centered_mean() {
        let terms = TokenTerms {
            offsets: vec![(0, 1); 3],
            nll: vec![1.0, 2.0, 3.0],
            xent: vec![2.0, 2.0, 2.0],
            ..TokenTerms::default()
        };
        // Margins 1, 0, −1; all three fall in every window.
        assert_eq!(heat(&terms, 1.0), vec![0.0; 3]);

        let terms = TokenTerms {
            offsets: vec![(0, 1); 100],
            nll: (0..100).map(|i| i as f32).collect(),
            xent: vec![0.0; 100],
            ..TokenTerms::default()
        };
        let heat = heat(&terms, 1.0);
        // Token 50 averages tokens 38..62.
        assert_eq!(heat[50], -49.5);
        assert_eq!(heat[0], -5.5);
    }

    #[test]
    fn report_assigns_tokens_to_sentences() {
        let text = "One two three four five six seven eight. Nine ten, a rich tapestry.";
        let spec = SlopSpec {
            text: text.to_owned(),
            format: TextFormat::Plain,
            token_level: true,
        };
        // One Binoculars token per word, with the leading space attached.
        let mut offsets = Vec::new();
        let mut pos = 0_usize;
        for word in text.split(' ') {
            offsets.push((pos.saturating_sub(1), pos + word.len()));
            pos += word.len() + 1;
        }
        let n = offsets.len();
        let binoculars = TokenTerms {
            offsets: offsets.clone(),
            nll: vec![1.0; n],
            xent: vec![2.0; n],
            ..TokenTerms::default()
        };
        let detector = DetectorOutput {
            probability: 0.5,
            logit: 0.0,
            offsets: offsets.clone(),
            contributions: (0..n).map(|i| if i < 8 { -0.1 } else { 0.2 }).collect(),
            special: 0.2,
            token_count: n + 2,
        };
        let markers = crate::markers::MarkerSet::bundled().find(text);
        let report = build_report(
            &spec,
            &binoculars,
            &detector,
            markers,
            &Thresholds::published(),
        )
        .unwrap();

        assert_eq!(report.sentences.len(), 2);
        let [first, second] = &report.sentences[..] else {
            unreachable!()
        };
        assert_eq!(first.text, "One two three four five six seven eight.");
        assert_eq!(first.binoculars, Some(0.5));
        assert!((first.detector_contribution + 0.8).abs() < 1e-12);
        // Five tokens are too few for a sentence score.
        assert_eq!(second.binoculars, None);
        assert_eq!(second.markers.len(), 1);
        assert!(second.rank_score > first.rank_score);
        assert_eq!(report.top_spans[0].text, second.text);
        assert_eq!(report.signals.markers.count, 1);
        assert_eq!(
            Some(report.signals.binoculars.score),
            binoculars.document_score()
        );
        assert_eq!(report.tokens.as_ref().map(Vec::len), Some(n));
    }
}
