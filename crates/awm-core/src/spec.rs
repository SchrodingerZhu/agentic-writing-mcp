//! Job specifications: what a client asks the cluster to check.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Markup of the submitted text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TextFormat {
    Plain,
    Markdown,
    Latex,
    /// Detect the format from the text.
    #[default]
    Auto,
}

/// ASD-STE100 writing type, which sets the sentence-length limits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WritingType {
    /// Instructions: at most 20 words per sentence.
    Procedural,
    /// Descriptions: at most 25 words per sentence.
    Descriptive,
    /// Decide per sentence from its form.
    #[default]
    Auto,
}

/// Checks text against ASD-STE100 Simplified Technical English.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SteSpec {
    /// The text to check.
    pub text: String,
    #[serde(default)]
    pub format: TextFormat,
    #[serde(default)]
    pub writing: WritingType,
    /// Technical nouns of the document's field that the dictionary does not list.
    #[serde(default)]
    pub technical_nouns: Vec<String>,
    /// Technical verbs of the document's field that the dictionary does not list.
    #[serde(default)]
    pub technical_verbs: Vec<String>,
}

/// Scores how likely text is machine-generated and where.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SlopSpec {
    /// The text to score.
    pub text: String,
    #[serde(default)]
    pub format: TextFormat,
    /// Also return per-token scores.
    #[serde(default)]
    pub token_level: bool,
}

/// How much work a paper review does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReviewMode {
    /// One meta review.
    Fast,
    /// Several simulated reviewers and a meta review.
    #[default]
    Standard,
    /// Like standard, but the first pass ends with questions. The caller answers
    /// them, and a second pass uses the answers.
    Best,
}

/// Reviews a paper with DeepReviewer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewSpec {
    /// The paper source.
    pub paper: String,
    #[serde(default)]
    pub format: TextFormat,
    #[serde(default)]
    pub mode: ReviewMode,
    /// Number of simulated reviewers in standard and best mode.
    #[serde(default = "default_reviewer_num")]
    pub reviewer_num: u32,
    /// Section ids, from the context plan, to leave out.
    #[serde(default)]
    pub exclude_sections: Vec<String>,
    /// Section ids, from the context plan, mapped to text that replaces them,
    /// for example a condensed version.
    #[serde(default)]
    pub replace_sections: BTreeMap<String, String>,
    /// Remove the reference list before reviewing.
    #[serde(default = "default_true")]
    pub strip_references: bool,
}

fn default_reviewer_num() -> u32 {
    4
}

fn default_true() -> bool {
    true
}

impl SteSpec {
    /// Sorts and deduplicates the glossaries, so equal requests hash equally.
    pub fn normalize(&mut self) {
        normalize_terms(&mut self.technical_nouns);
        normalize_terms(&mut self.technical_verbs);
    }
}

impl ReviewSpec {
    /// Sorts and deduplicates the excluded sections, so equal requests hash equally.
    pub fn normalize(&mut self) {
        normalize_terms(&mut self.exclude_sections);
    }
}

fn normalize_terms(terms: &mut Vec<String>) {
    for term in terms.iter_mut() {
        let trimmed = term.trim();
        if trimmed.len() != term.len() {
            *term = trimmed.to_owned();
        }
    }
    terms.retain(|term| !term.is_empty());
    terms.sort_unstable();
    terms.dedup();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_spec_defaults() {
        let spec: ReviewSpec = serde_json::from_str(r#"{"paper": "x"}"#).unwrap();
        assert_eq!(spec.mode, ReviewMode::Standard);
        assert_eq!(spec.reviewer_num, 4);
        assert!(spec.strip_references);
        assert_eq!(spec.format, TextFormat::Auto);
    }

    #[test]
    fn normalize_sorts_and_dedups() {
        let mut spec = SteSpec {
            text: String::new(),
            format: TextFormat::Plain,
            writing: WritingType::Auto,
            technical_nouns: vec![" valve".into(), "pump".into(), "valve".into(), "".into()],
            technical_verbs: vec![],
        };
        spec.normalize();
        assert_eq!(spec.technical_nouns, ["pump", "valve"]);
    }
}
