//! Procedures, notes, and safety instructions, from the parts of speech.

use harper_brill::UPOS;

use super::structure::{hidden_start, instruction_word};
use super::syntax::{command_word, is_command};
use super::{Doc, Finding, Rule, Sent, Settings};
use crate::check::data::{CONDITION_WORDS, SAFETY_WORDS};
use crate::check::document::BlockKind;

/// Words that show two actions at the same time; rule 5.2 permits them in
/// one sentence.
const SIMULTANEOUS: [&str; 2] = ["at the same time", "simultaneously"];

/// Words that make the second verb a choice, and not a second instruction.
const CHOICES: [&str; 3] = ["or", "nor", "otherwise"];

/// Subordinators of a condition clause that can come after the command.
const CLAUSE_CONDITIONS: [&str; 3] = ["before", "after", "once"];

/// A command in a note that sends the reader to other text.
const REFERENCES: [&str; 2] = ["see", "refer"];

/// Whether a word is a whole word in small letters, outside a quotation or
/// parentheses.
fn plain_word(doc: &Doc<'_>, s: &Sent, i: usize) -> bool {
    let t = &s.words()[i];
    if !t
        .text
        .chars()
        .all(|c| c.is_alphabetic() && c.is_lowercase())
    {
        return false;
    }
    let before = &doc.view[s.start()..t.start];
    before.matches('"').count().is_multiple_of(2)
        && before.matches('\u{201c}').count() <= before.matches('\u{201d}').count()
        && before.matches('(').count() <= before.matches(')').count()
}

/// The second command of a step that joins the first with "and", if any.
fn second_instruction(doc: &Doc<'_>, s: &Sent, root: usize) -> Option<usize> {
    let words = s.words();
    if words[root + 1..]
        .iter()
        .any(|w| CHOICES.contains(&w.lower.as_str()))
    {
        return None;
    }
    let and = (root + 1..words.len()).find(|&a| s.word(a) == "and")?;
    let mut k = and + 1;
    while k < words.len() && s.upos(k) == Some(UPOS::ADV) {
        k += 1;
    }
    // The tagger can read a second command as a present tense; a word that
    // the lexicon does not have, such as the name of a tool, is not an
    // English verb.
    if k >= words.len() || !s.base_verb(k) || !plain_word(doc, s, k) || !s.tag(k).lexical.known {
        return None;
    }
    // A verb after a list of nouns is often the last noun of the list, as in
    // "freeze the ID, the checksum, and stop limits".
    let text = &doc.view[words[root].end..words[and].start];
    if let Some(comma) = text.find(',') {
        let after = words[root].end + comma;
        let next = (root + 1..and).find(|&j| words[j].start > after);
        if next.is_some_and(|j| {
            matches!(
                s.upos(j),
                Some(UPOS::DET | UPOS::NOUN | UPOS::PROPN | UPOS::NUM)
            )
        }) {
            return None;
        }
    }
    // The first command has its own object or phrase before "and".
    let own =
        (root + 1..and).any(|j| !matches!(s.upos(j), Some(UPOS::ADV | UPOS::CCONJ | UPOS::PART)));
    own.then_some(k)
}

/// Rule 5.2: a step that gives more than one instruction.
pub fn step_instructions(doc: &Doc<'_>, _: &Settings<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for s in &doc.sentences {
        if !doc.procedural(s)
            || doc.note(s)
            || doc.admonition(s).is_some()
            || doc.kind(s) != BlockKind::ListItem
            || !s.tagged()
        {
            continue;
        }
        let lower = doc.text(s).to_lowercase();
        if SIMULTANEOUS.iter().any(|w| lower.contains(w))
            || doc.block(s).quoted
            || hidden_start(doc, s)
        {
            continue;
        }
        let Some(root) = command_word(doc, s) else {
            continue;
        };
        if !is_command(s, root) {
            continue;
        }
        let Some(second) = second_instruction(doc, s, root) else {
            continue;
        };
        let t = &s.words()[second];
        out.push(Finding::warning(
            Rule::R5_2,
            0.8,
            (t.start, t.end),
            format!("The step has more than one instruction. \"{}\" starts a second one.", t.text),
            "Write each instruction in a step of its own. Only actions that occur at the same time stay in one sentence.",
        ));
    }
    out
}

/// The first tagged word of a sentence, after an admonition label.
fn first_word(s: &Sent) -> Option<usize> {
    (0..s.words().len()).find(|&i| s.upos(i).is_some())
}

/// Rule 7.2: a safety instruction that starts with a description.
pub fn safety_command(doc: &Doc<'_>, _: &Settings<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for s in &doc.sentences {
        let Some(label) = doc.admonition(s).filter(|a| SAFETY_WORDS.contains(a)) else {
            continue;
        };
        if !s.sentence.first || !s.tagged() {
            continue;
        }
        let Some(first) = first_word(s) else { continue };
        let opens_clause = CONDITION_WORDS.contains(s.word(first))
            || matches!(s.upos(first), Some(UPOS::SCONJ | UPOS::ADP));
        if opens_clause || command_word(doc, s).is_some_and(|i| is_command(s, i)) {
            continue;
        }
        let subject = matches!(
            s.upos(first),
            Some(UPOS::DET | UPOS::PRON | UPOS::NOUN | UPOS::PROPN | UPOS::ADJ | UPOS::NUM)
        );
        let verb = (first + 1..s.words().len()).any(|k| s.finite(k));
        if !subject || !verb {
            continue;
        }
        out.push(Finding::warning(
            Rule::R7_2,
            0.8,
            (s.start(), s.end()),
            format!("The {label} starts with a description, and not with a command."),
            "Start with a clear command. A condition can come before the command. Then give the risk.",
        ));
    }
    out
}

/// The first word of a condition clause after the command, as "before you
/// start the pump", "in case", or "as soon as".
fn late_condition(s: &Sent, root: usize) -> Option<usize> {
    let words = s.words();
    for k in root + 1..words.len() {
        let next = |n: usize| words.get(k + n).map(|w| w.lower.as_str());
        match s.word(k) {
            word if CLAUSE_CONDITIONS.contains(&word) && has_clause(s, k + 1) => return Some(k),
            "in" if next(1) == Some("case") => return Some(k),
            "as" if next(1) == Some("soon") && next(2) == Some("as") => return Some(k),
            _ => {}
        }
    }
    None
}

/// Whether a subject and a finite verb start at word `i`.
fn has_clause(s: &Sent, i: usize) -> bool {
    let words = s.words().len();
    let mut k = i;
    if k < words && s.upos(k) == Some(UPOS::PRON) {
        k += 1;
    } else {
        let start = k;
        while k < words
            && matches!(
                s.upos(k),
                Some(UPOS::DET | UPOS::ADJ | UPOS::NUM | UPOS::NOUN | UPOS::PROPN)
            )
        {
            k += 1;
        }
        if k == start || !s.tag(k - 1).is_noun() {
            return false;
        }
    }
    while k < words && s.upos(k) == Some(UPOS::ADV) {
        k += 1;
    }
    k < words && s.finite(k)
}

/// Rule 5.4: a step that gives a time or case condition after its command.
pub fn condition_clause_order(doc: &Doc<'_>, _: &Settings<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for s in &doc.sentences {
        if !doc.procedural(s) || doc.note(s) || !s.tagged() {
            continue;
        }
        // The word check of rule 5.4 reads these words.
        if s.words()
            .iter()
            .skip(1)
            .any(|t| CONDITION_WORDS.contains(t.lower.as_str()))
        {
            continue;
        }
        let Some(root) = command_word(doc, s).filter(|&i| is_command(s, i)) else {
            continue;
        };
        let Some(k) = late_condition(s, root) else {
            continue;
        };
        let t = &s.words()[k];
        out.push(Finding::info(
            Rule::R5_4,
            0.75,
            (t.start, s.words()[s.words().len() - 1].end),
            format!(
                "The instruction gives its condition (\"{}\") after the command.",
                t.text
            ),
            "Write the condition first, then a comma, then the command.",
        ));
    }
    out
}

/// Rule 5.5: a note that gives a command, with no instruction word.
pub fn note_command(doc: &Doc<'_>, _: &Settings<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for s in &doc.sentences {
        if !doc.note(s) || !s.tagged() || instruction_word(s).is_some() {
            continue;
        }
        let Some(root) = command_word(doc, s).filter(|&i| is_command(s, i)) else {
            continue;
        };
        let lemma = &s.tag(root).lemma;
        if REFERENCES.contains(&lemma.as_str()) || REFERENCES.contains(&s.word(root)) {
            continue;
        }
        let t = &s.words()[root];
        out.push(Finding::warning(
            Rule::R5_5,
            0.75,
            (t.start, t.end),
            format!("The note gives a command (\"{}\").", t.text),
            "A note gives information only. Move the instruction to a step of the procedure.",
        ));
    }
    out
}
