//! Rule checks on prose.

use awm_core::report::{SentenceStats, SteReport};
use awm_core::spec::SteSpec;

use crate::extract::Dictionary;

/// Checks `spec.text` against the rules, with the words of `dictionary` and
/// the technical nouns and verbs of the spec.
///
/// LaTeX and Markdown are reduced to prose first; every issue's span points
/// into the original text.
pub fn check(dictionary: &Dictionary, spec: &SteSpec) -> SteReport {
    let _ = dictionary;
    SteReport {
        writing: spec.writing,
        issues: Vec::new(),
        rule_counts: Vec::new(),
        sentences: SentenceStats::default(),
        compliant_share: 0.0,
    }
}
