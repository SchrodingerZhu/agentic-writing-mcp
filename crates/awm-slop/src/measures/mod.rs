//! The measures. Each counts units of the paper, such as sentences or
//! labelled objects, and the share of them that show a pattern of the
//! AI-written papers.

pub mod citations;
pub mod cross_refs;
pub mod evidence;
pub mod ndmd;
pub mod redundancy;

use std::ops::Range;

use awm_core::report::SlopMeasureKind;

/// The counts of a measure that applies.
#[derive(Debug, Clone, PartialEq)]
pub struct Counts {
    pub units: usize,
    pub flagged: usize,
    pub weak: bool,
    pub score: f64,
}

impl Counts {
    /// The share of `flagged` among `units`, weak below `min_units`.
    pub fn share(flagged: usize, units: usize, min_units: usize) -> Self {
        Self {
            units,
            flagged,
            weak: units < min_units,
            score: flagged as f64 / units as f64,
        }
    }
}

/// A flagged unit.
#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    pub range: Range<usize>,
    pub message: String,
    /// Listed after the other findings, as a whole section that no other
    /// section refers to.
    pub secondary: bool,
}

/// The outcome of one measure on one paper.
#[derive(Debug, Clone, PartialEq)]
pub struct Measured {
    pub kind: SlopMeasureKind,
    /// The counts, or why the measure does not apply.
    pub result: Result<Counts, String>,
    pub findings: Vec<Finding>,
}

impl Measured {
    pub fn not_applicable(kind: SlopMeasureKind, reason: impl Into<String>) -> Self {
        Self {
            kind,
            result: Err(reason.into()),
            findings: Vec::new(),
        }
    }

    pub fn score(&self) -> Option<f64> {
        self.result.as_ref().ok().map(|c| c.score)
    }
}

/// Words that carry little meaning, left out when comparing titles.
pub(crate) const STOP_WORDS: &[&str] = &[
    "the", "a", "an", "of", "and", "or", "to", "in", "on", "for", "with", "by", "is", "are", "was",
    "were", "be", "been", "being", "this", "that", "these", "those", "we", "our", "it", "its",
    "as", "at", "from", "than", "then", "thus", "which", "such", "can", "may", "also", "more",
    "most", "other", "each", "both", "same", "very", "using", "used", "use", "no", "not", "all",
    "any", "into", "over", "under", "between", "within", "across", "per", "via", "i", "e", "g",
];
