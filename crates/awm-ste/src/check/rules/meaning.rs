//! Rule 1.3: an approved word has one approved meaning. No program can tell
//! the meaning of a word in its sentence, so the check gives the approved
//! meaning of each word that the dictionary marks as restricted: an
//! approved entry with alternatives for its other meanings, or with an
//! example of a use that is not approved.

use harper_brill::UPOS;

use super::{Doc, Finding, Rule, Settings};
use crate::check::lexicon::upos;
use crate::extract::{Entry, PartOfSpeech};

fn restricted(entry: &Entry) -> bool {
    entry.is_approved()
        && !entry.meanings.is_empty()
        && (!entry.alternatives.is_empty() || entry.all_examples().any(|e| e.non_ste.is_some()))
}

/// Whether the tag of the word agrees with the part of speech of the entry.
fn agrees(pos: PartOfSpeech, tag: Option<UPOS>) -> bool {
    let Some(tag) = tag else { return true };
    if let Some(open) = upos(pos) {
        return open == tag || (open == UPOS::NOUN && tag == UPOS::PROPN);
    }
    match pos {
        PartOfSpeech::Preposition => {
            matches!(tag, UPOS::ADP | UPOS::SCONJ | UPOS::PART | UPOS::ADV)
        }
        PartOfSpeech::Conjunction => matches!(tag, UPOS::CCONJ | UPOS::SCONJ | UPOS::ADP),
        PartOfSpeech::Pronoun => matches!(tag, UPOS::PRON | UPOS::DET),
        PartOfSpeech::Article => matches!(tag, UPOS::DET),
        _ => true,
    }
}

pub fn approved_meaning(doc: &Doc<'_>, settings: &Settings<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for s in &doc.sentences {
        for (i, t) in s.words().iter().enumerate() {
            if settings.allowed(&t.lower) || !t.text.chars().all(char::is_alphabetic) {
                continue;
            }
            let lemma = &s.tag(i).lemma;
            let mut entries: Vec<&Entry> = settings.lexicon.headword(&t.lower).collect();
            if entries.is_empty() && !lemma.is_empty() {
                entries = settings.lexicon.headword(lemma).collect();
            }
            if entries.is_empty() {
                entries = settings.lexicon.by_form(&t.lower).collect();
            }
            let Some(entry) = entries
                .into_iter()
                .find(|e| restricted(e) && agrees(e.part_of_speech, s.upos(i)))
            else {
                continue;
            };
            let meaning = entry
                .meanings
                .iter()
                .map(|m| m.text.as_str())
                .collect::<Vec<_>>()
                .join("; ");
            let alternatives: Vec<String> =
                entry.alternatives.iter().map(|a| a.word.clone()).collect();
            let mut suggestion =
                "Make sure that the text uses the word with this meaning.".to_owned();
            if !alternatives.is_empty() {
                suggestion.push_str(&format!(
                    " For other meanings, write \"{}\".",
                    alternatives.join("\", or \"")
                ));
            }
            let mut finding = Finding::info(
                Rule::R1_3,
                0.9,
                (t.start, t.end),
                format!(
                    "Verify the meaning: \"{}\" is approved only with the meaning \"{meaning}\".",
                    t.text
                ),
                suggestion,
            )
            .with_alternatives(alternatives);
            finding.meaning = Some(meaning);
            out.push(finding);
        }
    }
    out
}
