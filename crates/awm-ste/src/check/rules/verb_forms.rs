//! Verb forms outside the approved tenses (rule 3.2), and a past participle
//! used as the verb of a clause (rule 3.3).
//!
//! Rule 3.2 approves the infinitive, the imperative, the simple present, the
//! simple past, the simple future, and the past participle in its permitted
//! uses. A perfect, a progressive, and a passive have their own checks; this
//! module reports a modal that makes a different form, such as a
//! conditional with "would".

use harper_brill::UPOS;
use harper_core::VerbFormFlags;

use super::verbs::{match_perfect, next_content};
use super::{Doc, Finding, Rule, Sent, Settings, is_participle};
use crate::check::data::{BE_FORMS, DETERMINERS, PERFECT_AUX, SUBJECT_PRONOUNS, UNAPPROVED_MODALS};

/// Subordinators that can start a reduced clause, as in "Once installed, ...".
const CLAUSE_STARTS: [&str; 9] = [
    "once", "when", "if", "after", "before", "until", "unless", "although", "though",
];

/// The last word of a modal form and the confidence, from the tags: the span
/// ends at the next word when that word is the verb or its helper, as "be"
/// in "would be deployed", and at the modal when the verb comes later, as
/// in "Should the pump fail".
fn tagged_modal(s: &Sent, i: usize, j: usize, near: bool) -> Option<(usize, f32)> {
    if !s.tag(i).is(UPOS::AUX) && !s.tag(i).is(UPOS::VERB) {
        return None;
    }
    if near && s.tag(j).is_verb() {
        return Some((j, 0.9));
    }
    let words = s.words().len();
    let verb_later = (i + 1..words)
        .take_while(|&k| !matches!(s.upos(k), Some(UPOS::CCONJ)))
        .any(|k| s.tag(k).is_verb());
    verb_later.then_some((i, 0.9))
}

fn modal_verb(doc: &Doc<'_>, s: &Sent, i: usize) -> Option<(usize, f32)> {
    let words = s.words();
    let j = next_content(s, i + 1);
    let near = j < words.len() && doc.joined(s, i, j);
    if near && PERFECT_AUX.contains(s.word(j)) && match_perfect(doc, s, j).is_some() {
        return None;
    }
    if s.upos(i).is_some() {
        return tagged_modal(s, i, j, near);
    }
    // A capital "May" after the start of a sentence is usually a month.
    if !near || (i > 0 && words[i].text.starts_with(char::is_uppercase)) {
        return None;
    }
    let word = s.word(j);
    if DETERMINERS.contains(word)
        || SUBJECT_PRONOUNS.contains(word)
        || !word.chars().all(char::is_alphabetic)
    {
        return None;
    }
    Some((j, 0.8))
}

/// Rule 3.2: a modal that makes a verb form that is not approved.
pub fn verb_tense(doc: &Doc<'_>, settings: &Settings<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for s in &doc.sentences {
        for (i, t) in s.words().iter().enumerate() {
            let Some(suggestion) = UNAPPROVED_MODALS.get(t.lower.as_str()) else {
                continue;
            };
            if settings.allowed(&t.lower) {
                continue;
            }
            let Some((last, confidence)) = modal_verb(doc, s, i) else {
                continue;
            };
            out.push(Finding::warning(
                Rule::R3_2,
                confidence,
                (t.start, s.words()[last].end),
                format!(
                    "\"{}\" is not an approved verb form. ASD-STE100 approves the infinitive, the imperative, and the simple present, past, and future.",
                    doc.span(s, i, last)
                ),
                *suggestion,
            ));
        }
    }
    out
}

/// The word before `i`, after adverbs and "not".
fn previous_content(s: &Sent, i: usize) -> Option<usize> {
    (0..i)
        .rev()
        .find(|&k| s.upos(k) != Some(UPOS::ADV) && s.word(k) != "not")
}

/// Whether a participle is the verb of a reduced clause, and the confidence:
/// after its noun, as in "the file created by the tool", or at the start of
/// the sentence, as in "Once installed, the agent starts".
fn reduced_clause(doc: &Doc<'_>, s: &Sent, i: usize) -> Option<f32> {
    let words = s.words();
    let next = words.get(i + 1).map(|w| w.lower.as_str());
    let previous = previous_content(s, i);
    match previous {
        None => sentence_initial(doc, s, i),
        Some(0) if CLAUSE_STARTS.contains(&s.word(0)) => sentence_initial(doc, s, i),
        Some(p)
            if s.tag(p).is_noun() && doc.view[words[p].end..words[i].start].trim().is_empty() =>
        {
            if next == Some("by") {
                return Some(0.8);
            }
            // The participle and its phrase come before the verb of the
            // sentence, as in "the data sent to the server is lost".
            let phrase = next.is_some() && matches!(s.upos(i + 1), Some(UPOS::ADP));
            let verb_later = (i + 2..words.len())
                .take_while(|&k| !matches!(s.upos(k), Some(UPOS::CCONJ)))
                .any(|k| s.finite(k));
            (phrase && verb_later).then_some(0.7)
        }
        _ => None,
    }
}

/// A participle at the start of a sentence, before the comma of its clause.
fn sentence_initial(doc: &Doc<'_>, s: &Sent, i: usize) -> Option<f32> {
    let rest = &doc.text(s)[s.words()[i].end - s.start()..];
    let comma = rest.trim_start().starts_with(',')
        || (matches!(s.upos(i + 1), Some(UPOS::ADP)) && rest.contains(','));
    comma.then_some(0.7)
}

/// Rule 3.3: a past participle that is the verb of a reduced clause.
pub fn participle_use(doc: &Doc<'_>, settings: &Settings<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for s in &doc.sentences {
        for (i, t) in s.words().iter().enumerate() {
            // The tagger often reads a participle in a reduced clause as an
            // adjective.
            let participle = s.participle(i)
                || (s.tag(i).is(UPOS::ADJ)
                    && s.tag(i)
                        .lexical
                        .verb_forms
                        .intersects(VerbFormFlags::PAST | VerbFormFlags::PAST_PARTICIPLE));
            if !participle
                || !is_participle(&t.lower)
                || settings.allowed(&t.lower)
                || doc.quoted(t.start, t.end)
            {
                continue;
            }
            if let Some(p) = previous_content(s, i)
                && (BE_FORMS.contains(s.word(p))
                    || PERFECT_AUX.contains(s.word(p))
                    || matches!(s.word(p), "get" | "gets" | "got"))
            {
                continue;
            }
            let Some(confidence) = reduced_clause(doc, s, i) else {
                continue;
            };
            out.push(Finding::info(
                Rule::R3_3,
                confidence,
                (t.start, t.end),
                format!(
                    "\"{}\" is a past participle that is used as a verb. ASD-STE100 permits a past participle as an adjective, or after \"to be\".",
                    t.text
                ),
                "Write a clause with a subject and a verb, such as \"that the tool creates\".",
            ));
        }
    }
    out
}
