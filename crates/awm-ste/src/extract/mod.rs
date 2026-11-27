//! The dictionary and rule index of the specification PDF.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Version of the extractor. Part of the dictionary id, so a changed
/// extractor invalidates cached indexes and results.
pub const EXTRACTOR_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartOfSpeech {
    Noun,
    Verb,
    Adjective,
    Adverb,
    Pronoun,
    Preposition,
    Conjunction,
    Article,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Approved,
    NotApproved,
}

/// One dictionary entry: a word in one part of speech.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// The word as listed, in lowercase.
    pub word: String,
    pub part_of_speech: PartOfSpeech,
    pub status: Status,
    /// Inflected forms that the entry lists, such as the approved verb forms.
    pub forms: Vec<String>,
    /// For approved words, the approved meaning.
    pub meaning: Option<String>,
    /// For words that are not approved, the approved words to use instead.
    pub alternatives: Vec<String>,
    /// The example of approved usage.
    pub ste_example: Option<String>,
    /// The example of usage that is not approved.
    pub non_ste_example: Option<String>,
}

/// A writing rule of the specification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    /// Rule number, for example "1.1".
    pub id: String,
    pub title: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ExtractError {
    #[error("cannot read the PDF: {0}")]
    Pdf(String),
    #[error("unexpected layout: {0}")]
    Layout(String),
    #[error("found {found} {what}, but the specification states {stated}")]
    CountMismatch {
        what: &'static str,
        found: usize,
        stated: usize,
    },
    #[error("{0} is not implemented")]
    Unimplemented(&'static str),
}

/// The dictionary and rule index of one copy of the specification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dictionary {
    source_blake3: String,
    /// Entries by lowercase word and by each of its forms.
    entries: BTreeMap<String, Vec<Entry>>,
    rules: Vec<Rule>,
}

impl Dictionary {
    /// Extracts the dictionary and the rule index from the specification PDF,
    /// and checks the counts against the totals that the PDF states.
    pub fn from_pdf(pdf: &[u8]) -> Result<Self, ExtractError> {
        let _ = pdf;
        Err(ExtractError::Unimplemented("dictionary extraction"))
    }

    /// Builds a dictionary from extracted parts; `source_blake3` is the hex
    /// BLAKE3 hash of the source PDF.
    pub fn from_parts(source_blake3: String, entries: Vec<Entry>, rules: Vec<Rule>) -> Self {
        let mut index: BTreeMap<String, Vec<Entry>> = BTreeMap::new();
        for entry in entries {
            let mut keys = vec![entry.word.to_lowercase()];
            keys.extend(entry.forms.iter().map(|form| form.to_lowercase()));
            keys.sort_unstable();
            keys.dedup();
            for key in keys {
                index.entry(key).or_default().push(entry.clone());
            }
        }
        Self {
            source_blake3,
            entries: index,
            rules,
        }
    }

    /// Identifies the source PDF and the extractor version, for cache keys.
    pub fn id(&self) -> String {
        format!("ste-dictionary:{}:v{EXTRACTOR_VERSION}", self.source_blake3)
    }

    /// The entries of `word` or of a word that lists it as a form, ignoring case.
    pub fn lookup(&self, word: &str) -> &[Entry] {
        self.entries
            .get(&word.to_lowercase())
            .map_or(&[], Vec::as_slice)
    }

    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    pub fn rule(&self, id: &str) -> Option<&Rule> {
        self.rules.iter().find(|rule| rule.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_by_word_and_form() {
        let close = Entry {
            word: "close".into(),
            part_of_speech: PartOfSpeech::Verb,
            status: Status::Approved,
            forms: vec!["closes".into(), "closed".into()],
            meaning: Some("an approved meaning".into()),
            alternatives: vec![],
            ste_example: None,
            non_ste_example: None,
        };
        let dictionary = Dictionary::from_parts("00".into(), vec![close.clone()], vec![]);
        assert_eq!(dictionary.lookup("Closed"), [close]);
        assert!(dictionary.lookup("open").is_empty());
        assert_eq!(dictionary.id(), "ste-dictionary:00:v1");
    }
}
