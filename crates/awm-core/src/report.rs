//! Job results: STE reports, slop reports, paper reviews and context plans.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::spec::{ReviewMode, WritingType};

/// A range of the submitted text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Span {
    /// Byte offset of the first byte.
    pub start_byte: usize,
    /// Byte offset one past the last byte.
    pub end_byte: usize,
    /// 1-based line of the first byte.
    pub line: u32,
    /// 1-based column of the first byte, counted in Unicode scalar values.
    pub col: u32,
}

// ---------------------------------------------------------------------------
// STE

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// The text breaks the rule.
    Error,
    /// The text probably breaks the rule; a person should check.
    Warning,
    /// Advice, such as an approved meaning to verify.
    Info,
}

/// One place where the text does not follow a rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SteIssue {
    /// Rule number, for example "1.1".
    pub rule: String,
    pub severity: Severity,
    pub span: Span,
    pub message: String,
    /// Approved words or phrasings to use instead.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alternatives: Vec<String>,
    /// The approved meaning of the word, when the word is approved only in that meaning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meaning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RuleCount {
    pub rule: String,
    /// Rule title as given in the user's copy of the specification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub count: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SentenceStats {
    pub count: u32,
    pub mean_words: f64,
    pub max_words: u32,
    /// Sentences longer than the limit of their writing type.
    pub over_limit: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SteReport {
    /// The writing type used for the length limits.
    pub writing: WritingType,
    /// Issues in text order.
    pub issues: Vec<SteIssue>,
    /// Issue counts per rule, in rule order; rules without issues are left out.
    pub rule_counts: Vec<RuleCount>,
    pub sentences: SentenceStats,
    /// Share of sentences without any issue, from 0 to 1.
    pub compliant_share: f64,
}

// ---------------------------------------------------------------------------
// Slop

/// Score thresholds of the Binoculars signal. Scores below a threshold suggest
/// machine-generated text.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BinocularsThresholds {
    /// Threshold with a low false-positive rate.
    pub low_fpr: f64,
    /// Threshold with the best accuracy.
    pub best_accuracy: f64,
    /// True when the thresholds come from local calibration instead of the
    /// published values.
    pub calibrated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BinocularsSignal {
    /// Document score; lower means more likely machine-generated.
    pub score: f64,
    pub thresholds: BinocularsThresholds,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DetectorSignal {
    /// Probability, from 0 to 1, that the text is machine-generated.
    pub probability: f64,
    pub threshold: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MarkerSignal {
    pub count: u32,
    pub per_thousand_words: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SlopSignals {
    pub binoculars: BinocularsSignal,
    pub detector: DetectorSignal,
    pub markers: MarkerSignal,
}

/// A phrase that often appears in machine-generated text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MarkerHit {
    pub span: Span,
    /// The matched pattern.
    pub marker: String,
    /// The list the pattern comes from.
    pub list: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SlopSentence {
    pub span: Span,
    pub text: String,
    /// Binoculars score of the sentence; absent for sentences too short to score.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binoculars: Option<f64>,
    /// The sentence's share of the detector logit: the sum of its tokens'
    /// terms in the detector's mean-pooled linear head.
    pub detector_contribution: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<MarkerHit>,
    /// Combined score used for ranking; higher means more suspicious.
    pub rank_score: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RankedSpan {
    pub span: Span,
    pub text: String,
    pub score: f64,
    /// Why the span ranks high, one short phrase per signal.
    pub reasons: Vec<String>,
}

/// Scores of one model token.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TokenScore {
    pub start_byte: usize,
    pub end_byte: usize,
    /// Negative log-likelihood under the performer model.
    pub nll: f32,
    /// Cross-entropy between the observer and performer models.
    pub xent: f32,
    /// Smoothed heat value; higher means more suspicious.
    pub heat: f32,
}

/// A page of per-token scores.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TokenPage {
    pub offset: usize,
    pub total: usize,
    pub tokens: Vec<TokenScore>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SlopReport {
    pub signals: SlopSignals,
    /// Sentences in text order.
    pub sentences: Vec<SlopSentence>,
    /// The most suspicious spans, highest score first.
    pub top_spans: Vec<RankedSpan>,
    /// Per-token scores, when requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<Vec<TokenScore>>,
}

impl SlopReport {
    /// Returns up to `limit` token scores starting at `offset`, or `None` when
    /// the report has no token scores.
    pub fn token_page(&self, offset: usize, limit: usize) -> Option<TokenPage> {
        let tokens = self.tokens.as_ref()?;
        let start = offset.min(tokens.len());
        let end = start.saturating_add(limit).min(tokens.len());
        Some(TokenPage {
            offset: start,
            total: tokens.len(),
            tokens: tokens[start..end].to_vec(),
        })
    }
}

// ---------------------------------------------------------------------------
// Review

/// Label that every review result carries, as the model license requires.
pub const REVIEW_LABEL: &str = "AI-generated review (DeepReviewer-14B)";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Accept,
    Reject,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Ratings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soundness: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contribution: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
}

/// One review, from a simulated reviewer or the meta reviewer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ReviewText {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strengths: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weaknesses: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestions: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub questions: Option<String>,
    pub ratings: Ratings,
    /// Other sections of the review, in output order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other: Vec<ReviewSection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReviewSection {
    pub heading: String,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReviewPass {
    /// The first pass of a Best-mode review, which ends with questions.
    First,
    /// A complete review.
    Final,
}

/// A section that was not sent to the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RemovedSection {
    pub id: String,
    pub title: String,
    pub kind: SectionKind,
    pub tokens: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ReviewResult {
    /// Always [`REVIEW_LABEL`].
    pub label: String,
    pub mode: ReviewMode,
    pub pass: ReviewPass,
    pub meta_review: ReviewText,
    /// Reviews of the simulated reviewers; empty in fast mode.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reviews: Vec<ReviewText>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<Decision>,
    /// Mean ratings of the simulated reviewers.
    pub ratings: Ratings,
    /// Sections left out by request or by default, such as references.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_sections: Vec<RemovedSection>,
    /// Questions for the caller; set only on the first pass of a Best-mode review.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<crate::job::Question>,
    /// The unparsed model output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_text: Option<String>,
}

// ---------------------------------------------------------------------------
// Context plan

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SectionKind {
    Body,
    Appendix,
    References,
    Acknowledgments,
    RelatedWork,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlannedSection {
    /// Stable id to use in `exclude_sections` and `replace_sections`.
    pub id: String,
    pub title: String,
    pub kind: SectionKind,
    pub tokens: u32,
}

/// How a paper fits into the model context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ContextPlan {
    /// Sections in paper order, after exclusions and replacements.
    pub sections: Vec<PlannedSection>,
    /// Tokens available for the paper.
    pub budget: u32,
    /// Tokens the paper needs.
    pub total: u32,
    /// Tokens over the budget; zero when the paper fits.
    pub overflow: u32,
    /// Ids of sections to exclude or condense, most useful first.
    pub suggested_cuts: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_page_clamps() {
        let token = TokenScore {
            start_byte: 0,
            end_byte: 1,
            nll: 0.0,
            xent: 0.0,
            heat: 0.0,
        };
        let report = SlopReport {
            signals: SlopSignals {
                binoculars: BinocularsSignal {
                    score: 1.0,
                    thresholds: BinocularsThresholds {
                        low_fpr: 0.8536,
                        best_accuracy: 0.9015,
                        calibrated: false,
                    },
                },
                detector: DetectorSignal {
                    probability: 0.5,
                    threshold: 0.5,
                },
                markers: MarkerSignal {
                    count: 0,
                    per_thousand_words: 0.0,
                },
            },
            sentences: vec![],
            top_spans: vec![],
            tokens: Some(vec![token; 5]),
        };
        let page = report.token_page(3, 10).unwrap();
        assert_eq!((page.offset, page.total, page.tokens.len()), (3, 5, 2));
        assert!(report.token_page(9, 10).unwrap().tokens.is_empty());
    }
}
