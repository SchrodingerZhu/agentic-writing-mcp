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

/// What a slop measure looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SlopPlane {
    /// How the sections of the paper relate to each other.
    Structure,
    /// How the paper relates its claims to prior work.
    Argument,
    /// What the paper shows as evidence.
    Artifacts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SlopMeasureKind {
    /// Share of sections and labelled objects that no other section refers to.
    CrossSectionReferences,
    /// Share of sentences that mostly repeat text of an earlier section.
    MacroRedundancy,
    /// Share of citing sentences in the introduction and related work that
    /// relate the cited work to no other work.
    CitationIsolation,
    /// 1 when a paper with result tables shows no concrete example, else 0.
    EvidenceGap,
    /// Normalized data movement distance (nDMD) of the words, the mean over
    /// windows of 500 words: how many distinct words lie between a word and
    /// its previous use. Shown for information; it is not part of the score.
    Ndmd,
}

/// Quantiles of a score over a set of papers.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Quantiles {
    pub p10: f64,
    pub p25: f64,
    pub p50: f64,
    pub p75: f64,
    pub p90: f64,
}

/// Where the human-written and the AI-written papers of the reference
/// benchmark score.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SlopReference {
    pub human: Quantiles,
    pub ai: Quantiles,
}

/// One measure of a slop report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SlopMeasure {
    pub kind: SlopMeasureKind,
    pub name: String,
    /// The plane of the measure in the aggregate score; absent for a measure
    /// shown for information only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plane: Option<SlopPlane>,
    /// The score; absent when the measure does not apply. For a measure in
    /// the aggregate, a share of the counted units from 0 to 1, where higher
    /// is more like the AI-written papers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    /// Why the measure does not apply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_applicable: Option<String>,
    /// What the measure counts, such as "sentences".
    pub unit: String,
    /// Units counted.
    pub units: u32,
    /// Units that show the pattern.
    pub flagged: u32,
    /// Too few units for the score to mean much.
    pub weak: bool,
    pub reference: SlopReference,
    /// How to read the score, for a measure shown for information.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// A flagged unit, such as a sentence or a figure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SlopFinding {
    pub measure: SlopMeasureKind,
    pub span: Span,
    /// What shows the pattern, and what to change.
    pub message: String,
}

/// How much a paper looks like the AI-written papers of a benchmark, by
/// measures of its structure, its citations and its evidence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SlopReport {
    /// The aggregate score from 0 to 1: the mean over the planes of the mean
    /// of each plane's measures that apply. Higher is more like the
    /// AI-written papers. Absent when no measure applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    pub reference: SlopReference,
    pub measures: Vec<SlopMeasure>,
    /// Flagged units in text order, with whole sections that no other
    /// section refers to last.
    pub findings: Vec<SlopFinding>,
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
