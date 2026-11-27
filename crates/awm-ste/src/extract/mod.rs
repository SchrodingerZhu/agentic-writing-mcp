//! The dictionary and rule index of the specification PDF.
//!
//! The specification is copyrighted and is not part of this crate.
//! [`Dictionary::from_pdf`] reads them from the user's copy of the ASD-STE100
//! Issue 9 PDF and checks the counts against the totals that the PDF states.
//!
//! The dictionary parser is a port of the ASD-STE100 importer of memelint
//! (<https://github.com/antimemes/memelint>, `crates/memelint-import/src/ste100`),
//! copyright 2026 memelint contributors, used under the Apache License,
//! Version 2.0. Changes from the original: the rows and columns of the table
//! come from the clipping rectangles of the table cells instead of from line
//! gaps and calibrated column edges; examples stay with their meaning or
//! alternative; help text is told apart by its indent; the rule index and the
//! check against the stated totals are new.

pub mod fixture;
mod layout;
mod rules;
mod table;
#[cfg(test)]
mod tests;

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
    /// A prefix, or a phrase that the dictionary lists without a part of
    /// speech.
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
    /// The word as listed, in lowercase, for example "close" or "make sure".
    pub word: String,
    /// The text in parentheses after the word, in lowercase, when there is
    /// one: the phrase that the entry is about, or another spelling.
    pub qualifier: Option<String>,
    pub part_of_speech: PartOfSpeech,
    pub status: Status,
    /// Inflected forms and other spellings that the entry lists, in
    /// lowercase, such as the approved verb forms.
    pub forms: Vec<String>,
    /// For approved words, the approved meanings.
    pub meanings: Vec<Meaning>,
    /// For words that are not approved, the approved words to use instead.
    /// For approved words, the words to use for other meanings or contexts.
    pub alternatives: Vec<Alternative>,
    /// Help: how to use the word, or how to replace it.
    pub help: Vec<String>,
    /// Examples that go with the help, not with a meaning or alternative.
    pub examples: Vec<Example>,
    /// One-based page of the PDF.
    pub page: u32,
}

impl Entry {
    pub fn is_approved(&self) -> bool {
        self.status == Status::Approved
    }

    /// All examples of the entry: of its meanings, its alternatives and its
    /// help.
    pub fn all_examples(&self) -> impl Iterator<Item = &Example> {
        self.meanings
            .iter()
            .flat_map(|m| &m.examples)
            .chain(self.alternatives.iter().flat_map(|a| &a.examples))
            .chain(&self.examples)
    }
}

/// An approved meaning of an approved word.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meaning {
    pub text: String,
    pub examples: Vec<Example>,
}

/// An approved word or phrase to use instead of a word.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alternative {
    /// The word or phrase, in lowercase, without its part of speech.
    pub word: String,
    /// The part of speech, when the dictionary gives one.
    pub part_of_speech: Option<PartOfSpeech>,
    /// A technical noun or technical verb.
    pub technical: bool,
    /// The alternative as the dictionary prints it.
    pub text: String,
    pub examples: Vec<Example>,
}

/// A pair of examples: approved usage, and the same text in usage that is not
/// approved, when the dictionary gives it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Example {
    pub ste: String,
    pub non_ste: Option<String>,
}

/// A writing rule of the specification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    /// Rule number, for example "1.1".
    pub id: String,
    /// The rule text of the summary. The items of a list are on lines of
    /// their own.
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
}

/// The dictionary and rule index of one copy of the specification.
///
/// It serializes as its list of entries; the lookup index is rebuilt on
/// deserialization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "StoredDictionary", from = "StoredDictionary")]
pub struct Dictionary {
    source_blake3: String,
    /// Entries by lowercase word and by each of its forms.
    entries: BTreeMap<String, Vec<Entry>>,
    rules: Vec<Rule>,
}

#[derive(Serialize, Deserialize)]
struct StoredDictionary {
    source_blake3: String,
    entries: Vec<Entry>,
    rules: Vec<Rule>,
}

impl From<Dictionary> for StoredDictionary {
    fn from(dictionary: Dictionary) -> Self {
        let entries = dictionary.entries().cloned().collect();
        Self {
            source_blake3: dictionary.source_blake3,
            entries,
            rules: dictionary.rules,
        }
    }
}

impl From<StoredDictionary> for Dictionary {
    fn from(stored: StoredDictionary) -> Self {
        Dictionary::from_parts(stored.source_blake3, stored.entries, stored.rules)
    }
}

/// The totals that the dictionary introduction states are not exact counts of
/// its table: they differ from the entries by a few percent. A larger
/// difference means that the extraction failed.
const STATED_TOTAL_TOLERANCE: f64 = 0.05;

impl Dictionary {
    /// Extracts the dictionary and the rule index from the specification PDF,
    /// and checks the counts against the totals that the PDF states.
    pub fn from_pdf(pdf: &[u8]) -> Result<Self, ExtractError> {
        let _span = tracing::info_span!("ste_dictionary", bytes = pdf.len()).entered();
        let pages = layout::extract_pages(pdf)?;
        let parsed = table::parse(&pages, &mut |warning| tracing::warn!("{warning}"));
        if parsed.entries.is_empty() {
            return Err(ExtractError::Layout(
                "no dictionary table found".to_string(),
            ));
        }
        let rules = rules::parse_rules(&pages);
        let stated = rules::stated_totals(&pages);

        let approved = parsed.entries.iter().filter(|e| e.is_approved()).count();
        let not_approved = parsed.entries.len() - approved;
        tracing::info!(
            pages = parsed.dictionary_pages,
            approved,
            not_approved,
            rules = rules.len(),
            "extracted the dictionary"
        );
        check_total(
            "approved words",
            approved,
            stated.approved,
            STATED_TOTAL_TOLERANCE,
        )?;
        check_total(
            "words that are not approved",
            not_approved,
            stated.not_approved,
            STATED_TOTAL_TOLERANCE,
        )?;
        check_total("rules", rules.len(), stated.rules, 0.0)?;

        let source = blake3::hash(pdf).to_hex().to_string();
        Ok(Self::from_parts(source, parsed.entries, rules))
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

    /// Each entry once, in alphabetical order.
    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        // Each entry is indexed under its own word, and also under its forms.
        self.entries
            .iter()
            .flat_map(|(key, entries)| entries.iter().filter(move |e| e.word == *key))
    }

    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    pub fn rule(&self, id: &str) -> Option<&Rule> {
        self.rules.iter().find(|rule| rule.id == id)
    }
}

/// Check a count against the total that the specification states.
fn check_total(
    what: &'static str,
    found: usize,
    stated: Option<usize>,
    tolerance: f64,
) -> Result<(), ExtractError> {
    let stated = stated.ok_or_else(|| {
        ExtractError::Layout(format!("the PDF does not state the number of {what}"))
    })?;
    if found.abs_diff(stated) as f64 > stated as f64 * tolerance {
        return Err(ExtractError::CountMismatch {
            what,
            found,
            stated,
        });
    }
    if found != stated {
        tracing::info!(what, found, stated, "count differs from the stated total");
    }
    Ok(())
}
