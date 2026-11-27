//! Verb constructions: perfect, progressive, passive, and phrasal verbs.

use std::collections::HashMap;
use std::sync::LazyLock;

use harper_brill::UPOS;

use super::{Doc, Finding, Rule, Sent, Settings, is_ing_form, is_participle};
use crate::check::data::{
    ADJECTIVAL_ING, ADJECTIVAL_PARTICIPLES, BE_FORMS, INTERRUPTERS, IRREGULAR_PARTICIPLES,
    PERFECT_AUX, PHRASAL_VERBS, VERB_FORMS,
};

const PLANNED_BE: [&str; 5] = ["am", "are", "is", "was", "were"];

/// "up to" before an amount gives a limit, as in "show up to 10 results".
const AMOUNT_WORDS: [&str; 16] = [
    "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "twenty",
    "fifty", "hundred", "thousand", "a", "an",
];

/// The particles of a phrasal verb, and the suggestion.
type Phrasal = (&'static [&'static str], &'static str);

/// Each form of a phrasal verb, with its particles and the suggestion.
static PHRASAL_INDEX: LazyLock<HashMap<&'static str, Vec<Phrasal>>> = LazyLock::new(|| {
    let mut index: HashMap<_, Vec<_>> = HashMap::new();
    for &(base, particles, suggestion) in PHRASAL_VERBS {
        for form in VERB_FORMS[base] {
            index
                .entry(*form)
                .or_default()
                .push((particles, suggestion));
        }
    }
    index
});

/// The next word after adverbs and other words that can come between the
/// words of a verb construction.
pub fn next_content(s: &Sent, mut i: usize) -> usize {
    while i < s.words().len() {
        let word = s.word(i);
        if !(INTERRUPTERS.contains(word) || (word.len() > 3 && word.ends_with("ly"))) {
            break;
        }
        i += 1;
    }
    i
}

fn perfect(doc: &Doc<'_>, s: &Sent, first: usize, last: usize, confidence: f32) -> Finding {
    Finding::warning(
        Rule::R3_4,
        confidence,
        (s.words()[first].start, s.words()[last].end),
        format!(
            "\"{}\" is a perfect tense. ASD-STE100 approves only the simple present, the simple past, and the simple future.",
            doc.span(s, first, last)
        ),
        "Write the simple past or the simple present.",
    )
}

/// A perfect tense at one word, as in "has been sent".
pub fn match_perfect(doc: &Doc<'_>, s: &Sent, i: usize) -> Option<Finding> {
    let len = s.words().len();
    let j = next_content(s, i + 1);
    if j >= len || !doc.joined(s, i, j) || s.word(j) == "to" {
        return None;
    }
    if s.word(j) == "been" {
        let k = next_content(s, j + 1);
        if k < len && (is_participle(s.word(k)) || is_ing_form(s.word(k))) {
            return Some(perfect(doc, s, i, k, 0.9));
        }
        return Some(perfect(doc, s, i, j, 0.55));
    }
    is_participle(s.word(j)).then(|| perfect(doc, s, i, j, 0.9))
}

/// "is to be" and a participle: three auxiliaries with one verb.
fn match_planned(doc: &Doc<'_>, s: &Sent, i: usize) -> Option<Finding> {
    let len = s.words().len();
    if !PLANNED_BE.contains(&s.word(i))
        || i + 2 >= len
        || s.word(i + 1) != "to"
        || s.word(i + 2) != "be"
    {
        return None;
    }
    let k = next_content(s, i + 3);
    if k >= len || !doc.joined(s, i, k) || !is_participle(s.word(k)) {
        return None;
    }
    let mut confidence = 0.85;
    if let Some(pos) = s.upos(k) {
        if !matches!(pos, UPOS::VERB | UPOS::ADJ) {
            return None;
        }
        confidence = 0.9;
    }
    Some(Finding::warning(
        Rule::R3_4,
        confidence,
        (s.words()[i].start, s.words()[k].end),
        format!(
            "\"{}\" is a complex verb construction. ASD-STE100 does not approve more than one auxiliary verb with a verb.",
            doc.span(s, i, k)
        ),
        "Write a command, or write \"must\" and the active voice.",
    ))
}

fn match_progressive(
    doc: &Doc<'_>,
    s: &Sent,
    i: usize,
    settings: &Settings<'_>,
) -> Option<Finding> {
    let j = next_content(s, i + 1);
    if j >= s.words().len() || !doc.joined(s, i, j) {
        return None;
    }
    let w = s.word(j);
    if !is_ing_form(w) || ADJECTIVAL_ING.contains(w) || settings.allowed(w) || w == "being" {
        return None;
    }
    Some(Finding::warning(
        Rule::R3_5,
        0.9,
        (s.words()[i].start, s.words()[j].end),
        format!(
            "\"{}\" is a progressive form. ASD-STE100 does not approve the \"-ing\" verb forms.",
            doc.span(s, i, j)
        ),
        "Write the simple present or the simple past.",
    ))
}

/// A passive construction at one word, and whether it has a "by" agent.
fn match_passive(
    doc: &Doc<'_>,
    s: &Sent,
    i: usize,
    settings: &Settings<'_>,
) -> Option<(Finding, bool)> {
    let len = s.words().len();
    let j = next_content(s, i + 1);
    if j >= len || !doc.joined(s, i, j) {
        return None;
    }
    let w = s.word(j);
    if !is_participle(w) || settings.allowed(w) {
        return None;
    }
    let agent = j + 1 < len && s.word(j + 1) == "by";
    if ADJECTIVAL_PARTICIPLES.contains(w) && !agent {
        return None;
    }
    let confidence = if agent {
        0.95
    } else if IRREGULAR_PARTICIPLES.contains_key(w) {
        0.85
    } else {
        0.7
    };
    let finding = Finding::warning(
        Rule::R3_6,
        confidence,
        (s.words()[i].start, s.words()[j].end),
        format!("\"{}\" is the passive voice.", doc.span(s, i, j)),
        "Write the active voice. Name the person or the part that does the task.",
    );
    Some((finding, agent))
}

/// Whether the particle "up" at `last` starts "up to" and an amount.
pub fn up_to_amount(s: &Sent, last: usize) -> bool {
    let words = s.words();
    if last + 3 > words.len() || s.word(last) != "up" || s.word(last + 1) != "to" {
        return false;
    }
    let amount = s.word(last + 2);
    amount.starts_with(|c: char| c.is_ascii_digit()) || AMOUNT_WORDS.contains(&amount)
}

/// A phrasal verb of the list that starts at one word.
pub fn match_phrasal(
    doc: &Doc<'_>,
    s: &Sent,
    i: usize,
    settings: &Settings<'_>,
) -> Option<Finding> {
    let words = s.words();
    for &(particles, suggestion) in PHRASAL_INDEX.get(s.word(i)).into_iter().flatten() {
        let last = i + particles.len();
        if last >= words.len()
            || !words[i + 1..=last]
                .iter()
                .zip(particles)
                .all(|(w, p)| w.lower == *p)
        {
            continue;
        }
        if up_to_amount(s, last) {
            continue;
        }
        let phrase = doc.span(s, i, last);
        if settings.allowed(&phrase) || settings.allowed(s.word(i)) {
            continue;
        }
        return Some(Finding::warning(
            Rule::R9_3,
            0.85,
            (words[i].start, words[last].end),
            format!("\"{phrase}\" is a phrasal verb. ASD-STE100 does not approve phrasal verbs."),
            suggestion,
        ));
    }
    None
}

/// Rules 3.4, 3.5, 3.6, and 9.3 from the words of the verb.
pub fn verbs(doc: &Doc<'_>, settings: &Settings<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for s in &doc.sentences {
        let mut perfects = Vec::new();
        let mut passives = Vec::new();
        let mut other = Vec::new();
        for (i, t) in s.words().iter().enumerate() {
            if settings.allowed(&t.lower) {
                continue;
            }
            if PERFECT_AUX.contains(t.lower.as_str()) {
                perfects.extend(match_perfect(doc, s, i));
            }
            if BE_FORMS.contains(t.lower.as_str()) {
                perfects.extend(match_planned(doc, s, i));
                other.extend(match_progressive(doc, s, i, settings));
                passives.extend(match_passive(doc, s, i, settings));
            }
            other.extend(match_phrasal(doc, s, i, settings));
        }
        let kept: Vec<Finding> = passives
            .into_iter()
            .filter(|(d, agent)| {
                *agent
                    || !perfects
                        .iter()
                        .any(|p| d.start >= p.start && d.end <= p.end)
            })
            .map(|(d, _)| d)
            .collect();
        out.extend(perfects);
        out.extend(kept);
        out.extend(other);
    }
    out
}
