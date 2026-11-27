//! Checks that read the parts of speech: commands in procedures, noun
//! clusters, and "-ing" forms.

use harper_brill::UPOS;

use super::{Doc, Finding, Rule, Sent, Settings};
use crate::check::data::{ADJECTIVAL_ING, BE_FORMS, CONDITION_WORDS, DETERMINERS};
use crate::check::document::BlockKind;
use crate::check::grammar::SyntaxKind;

const MAX_NOUN_WORDS: usize = 3;

/// Groups the first sentences of consecutive numbered steps.
pub fn procedures<'d>(doc: &'d Doc<'_>) -> Vec<Vec<&'d Sent>> {
    let mut groups: Vec<Vec<&Sent>> = Vec::new();
    let mut previous: Option<usize> = None;
    for s in &doc.sentences {
        if !doc.procedural(s)
            || doc.note(s)
            || !s.sentence.first
            || doc.kind(s) != BlockKind::ListItem
            || s.words().is_empty()
        {
            continue;
        }
        let block = s.sentence.block;
        match groups.last_mut() {
            Some(group) if previous == Some(block.wrapping_sub(1)) => group.push(s),
            _ => groups.push(vec![s]),
        }
        previous = Some(block);
    }
    groups
}

/// The word where the command of a step stands: the first word, or the
/// first word after the comma of an introductory condition or phrase, after
/// leading adverbs.
pub fn command_word(doc: &Doc<'_>, s: &Sent) -> Option<usize> {
    let first = (0..s.words().len()).find(|&i| s.upos(i).is_some())?;
    let starts_clause = CONDITION_WORDS.contains(s.word(first))
        || matches!(s.upos(first), Some(UPOS::ADP | UPOS::SCONJ));
    let mut at = if starts_clause {
        let comma = doc.text(s).find(',')? + s.start();
        (first..s.words().len()).find(|&i| s.words()[i].start > comma)?
    } else {
        first
    };
    while s.upos(at) == Some(UPOS::ADV) {
        at += 1;
    }
    (at < s.words().len()).then_some(at)
}

/// Whether a word is a command verb: a verb in its base form.
pub fn is_command(s: &Sent, i: usize) -> bool {
    s.base_verb(i)
}

fn not_imperative(doc: &Doc<'_>, s: &Sent) -> Option<Finding> {
    let i = command_word(doc, s)?;
    if is_command(s, i) {
        return None;
    }
    let t = &s.words()[i];
    Some(Finding::warning(
        Rule::R5_3,
        0.75,
        (t.start, t.end),
        format!(
            "The instruction starts with \"{}\", which is not a command verb.",
            t.text
        ),
        "Start the instruction with the command form of the verb.",
    ))
}

/// Rule 5.3: a step that is not a command, in a procedure whose other steps
/// are commands.
pub fn imperative(doc: &Doc<'_>, _: &Settings<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for group in procedures(doc) {
        let items: Vec<Option<Finding>> = group
            .iter()
            .filter(|s| s.tagged())
            .map(|s| not_imperative(doc, s))
            .collect();
        let commands = items.iter().filter(|d| d.is_none()).count();
        if items.len() < 2 || commands * 2 <= items.len() {
            continue;
        }
        out.extend(items.into_iter().flatten());
    }
    out
}

/// Rule 2.1: a noun cluster of more than three words.
pub fn noun_cluster(doc: &Doc<'_>, settings: &Settings<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for s in &doc.sentences {
        let noun = |k: usize| {
            let t = &s.syntax[k];
            matches!(t.kind, SyntaxKind::Word(_))
                && matches!(t.upos, Some(UPOS::NOUN | UPOS::PROPN))
        };
        let mut k = 0;
        while k < s.syntax.len() {
            if !noun(k) {
                k += 1;
                continue;
            }
            let mut j = k;
            while j + 1 < s.syntax.len() && noun(j + 1) {
                j += 1;
            }
            let words: Vec<usize> = (k..=j).filter_map(|n| s.word_of(n)).collect();
            let phrase = words
                .iter()
                .map(|&w| s.words()[w].text.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            let all_names = (k..=j).all(|n| s.syntax[n].upos == Some(UPOS::PROPN));
            if words.len() > MAX_NOUN_WORDS && !all_names && !settings.allowed(&phrase) {
                out.push(Finding::warning(
                    Rule::R2_1,
                    0.8,
                    (s.syntax[k].start, s.syntax[j].end),
                    format!(
                        "The noun \"{phrase}\" has {} words. The limit is 3 words.",
                        words.len()
                    ),
                    "Divide the noun, or write it with a preposition.",
                ));
            }
            k = j + 1;
        }
    }
    out
}

/// Whether an object comes directly after word `w`: a determiner, a
/// pronoun, a number, a noun, an adjective, or code.
pub fn object_after(s: &Sent, w: usize) -> bool {
    match s.syntax.get(s.tags[w].syntax + 1) {
        Some(t) if t.kind == SyntaxKind::Code => true,
        Some(t) => {
            matches!(t.kind, SyntaxKind::Word(_))
                && matches!(
                    t.upos,
                    Some(UPOS::DET | UPOS::PRON | UPOS::NUM | UPOS::NOUN | UPOS::PROPN | UPOS::ADJ)
                )
        }
        None => false,
    }
}

/// The word before `i`, after adverbs.
fn previous_content(s: &Sent, i: usize) -> Option<usize> {
    (0..i)
        .rev()
        .find(|&k| s.upos(k) != Some(UPOS::ADV) && s.word(k) != "not")
}

/// Whether a determiner or a possessive of the same noun phrase comes
/// before an "-ing" word, which makes it a noun: "each warning", "its
/// cleaning".
fn has_determiner(s: &Sent, i: usize) -> bool {
    for k in (0..i).rev() {
        let word = s.word(k);
        if DETERMINERS.contains(word)
            || word.ends_with("'s")
            || matches!(s.upos(k), Some(UPOS::DET))
        {
            return true;
        }
        if !matches!(s.upos(k), Some(UPOS::ADJ | UPOS::ADV)) {
            return false;
        }
    }
    false
}

/// Rule 3.5: an "-ing" verb that heads a clause, outside a permitted noun or
/// modifier.
pub fn gerund(doc: &Doc<'_>, settings: &Settings<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for s in &doc.sentences {
        let words = s.words();
        for (i, t) in words.iter().enumerate() {
            if !s.gerund(i) || !s.tag(i).is(UPOS::VERB) {
                continue;
            }
            if settings.allowed(&t.lower)
                || ADJECTIVAL_ING.contains(t.lower.as_str())
                || doc.quoted(t.start, t.end)
            {
                continue;
            }
            let previous = previous_content(s, i);
            if previous.is_some_and(|p| BE_FORMS.contains(s.word(p))) || has_determiner(s, i) {
                continue;
            }
            let object = object_after(s, i);
            let after_comma = doc.view[..t.start].trim_end().ends_with(',');
            let clause = match previous {
                // "before starting the pump"
                Some(p) if matches!(s.upos(p), Some(UPOS::ADP | UPOS::SCONJ)) => object,
                // "stop testing the pump", "start running"
                Some(p) if s.tag(p).is_verb() && !matches!(s.word(p), "have" | "has" | "had") => {
                    true
                }
                // ", using the tool"
                Some(_) if after_comma => object,
                // "Using the tool, ..."
                None => object && doc.text(s)[t.end - s.start()..].contains(','),
                _ => false,
            };
            if !clause {
                continue;
            }
            out.push(Finding::warning(
                Rule::R3_5,
                0.8,
                (t.start, t.end),
                format!("\"{}\" is an \"-ing\" form of a verb.", t.text),
                "Write a sentence with a verb in the simple present or the simple past.",
            ));
        }
    }
    out
}
