//! Document structure: paragraphs, notes, safety instructions, lists, and
//! the order of conditions.

use std::collections::{BTreeMap, HashSet};

use super::{Doc, Finding, Rule, Sent, Settings};
use crate::check::data::{
    CLAUSE_MARKERS, CLAUSE_VERBS, CONDITION_WORDS, INJURY_WORDS, INSTRUCTION_WORDS, RISK_WORDS,
    SAFETY_WORDS,
};
use crate::check::document::{BlockKind, Token};

const MAX_PARAGRAPH_SENTENCES: usize = 6;
const MAX_UNEXPLAINED_SAFETY_WORDS: usize = 12;

/// Groups the sentences of paragraphs by their block.
fn paragraphs<'d>(doc: &'d Doc<'_>) -> Vec<Vec<&'d Sent>> {
    let mut groups: Vec<Vec<&Sent>> = Vec::new();
    for s in &doc.sentences {
        if doc.kind(s) != BlockKind::Paragraph {
            continue;
        }
        match groups.last_mut() {
            Some(group) if group[0].sentence.block == s.sentence.block => group.push(s),
            _ => groups.push(vec![s]),
        }
    }
    groups
}

/// Rule 6.6: paragraphs of more than six sentences.
pub fn paragraph_length(doc: &Doc<'_>, _: &Settings<'_>) -> Vec<Finding> {
    paragraphs(doc)
        .into_iter()
        .filter(|group| group.len() > MAX_PARAGRAPH_SENTENCES)
        .map(|group| {
            Finding::warning(
                Rule::R6_6,
                1.0,
                (group[0].start(), group[group.len() - 1].end()),
                format!(
                    "The paragraph has {} sentences. The limit is 6 sentences.",
                    group.len()
                ),
                "Divide the paragraph.",
            )
        })
        .collect()
}

/// The first word that makes a sentence an instruction.
pub fn instruction_word(s: &Sent) -> Option<&Token> {
    let words = s.words();
    words.iter().enumerate().find_map(|(i, t)| {
        let instruction = INSTRUCTION_WORDS.contains(t.lower.as_str())
            && (t.lower != "do" || words.get(i + 1).is_some_and(|next| next.lower == "not"));
        instruction.then_some(t)
    })
}

/// Rule 5.5: an instruction in a note.
pub fn note_instruction(doc: &Doc<'_>, _: &Settings<'_>) -> Vec<Finding> {
    doc.sentences
        .iter()
        .filter(|s| doc.note(s))
        .filter_map(instruction_word)
        .map(|t| {
            Finding::warning(
                Rule::R5_5,
                0.8,
                (t.start, t.end),
                format!("The note has an instruction: \"{}\".", t.text),
                "A note gives information only. Move the instruction to a step of the procedure.",
            )
        })
        .collect()
}

/// Rule 7.3: a safety instruction with no explanation of the risk.
pub fn safety_instruction(doc: &Doc<'_>, _: &Settings<'_>) -> Vec<Finding> {
    let mut by_block: BTreeMap<usize, Vec<&Sent>> = BTreeMap::new();
    for s in &doc.sentences {
        if doc.admonition(s).is_some_and(|a| SAFETY_WORDS.contains(a)) {
            by_block.entry(s.sentence.block).or_default().push(s);
        }
    }
    by_block
        .into_values()
        .filter(|group| {
            group.len() == 1
                && group.iter().map(|s| s.sentence.count).sum::<usize>()
                    <= MAX_UNEXPLAINED_SAFETY_WORDS
        })
        .map(|group| {
            let label = doc.admonition(group[0]).unwrap_or_default();
            Finding::warning(
                Rule::R7_3,
                0.7,
                (group[0].start(), group[group.len() - 1].end()),
                format!("The {label} gives no explanation of the risk."),
                "Add a sentence that gives the risk or the possible result.",
            )
        })
        .collect()
}

fn injury_in_caution(s: &Sent) -> Option<Finding> {
    let t = s
        .words()
        .iter()
        .find(|t| INJURY_WORDS.contains(t.lower.as_str()))?;
    Some(Finding::warning(
        Rule::R7_1,
        0.7,
        (t.start, t.end),
        format!(
            "The caution tells of a risk to a person (\"{}\"). A caution gives a risk of damage only.",
            t.text
        ),
        "Use \"warning\" for a risk of injury or death.",
    ))
}

/// Rule 7.1: a risk under a label that gives no level of the risk, or a
/// lower level.
pub fn safety_word(doc: &Doc<'_>, _: &Settings<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut reported = HashSet::new();
    for s in &doc.sentences {
        let block = s.sentence.block;
        let Some(label) = doc.admonition(s) else {
            continue;
        };
        if label == "caution" {
            if !reported.contains(&block)
                && let Some(finding) = injury_in_caution(s)
            {
                reported.insert(block);
                out.push(finding);
            }
            continue;
        }
        if SAFETY_WORDS.contains(label) || reported.contains(&block) {
            continue;
        }
        let words = s.words();
        for (i, t) in words.iter().enumerate() {
            let next = words.get(i + 1).map(|n| n.lower.as_str());
            let risk = RISK_WORDS.contains(t.lower.as_str())
                || (t.lower == "data" && next == Some("loss"))
                || (matches!(t.lower.as_str(), "lose" | "loses") && next == Some("data"));
            if risk {
                reported.insert(block);
                out.push(Finding::warning(
                    Rule::R7_1,
                    0.7,
                    (t.start, t.end),
                    format!("The {label} tells of a risk (\"{}\"), but its label does not give the level of the risk.", t.text),
                    "Use \"warning\" for a risk of injury or death, and \"caution\" for a risk of damage.",
                ));
                break;
            }
        }
    }
    out
}

/// Whether markup that is not prose, such as code, comes before the first
/// word of a sentence.
pub fn hidden_start(doc: &Doc<'_>, s: &Sent) -> bool {
    s.sentence.first && doc.block(s).lead
}

/// Groups the first sentences of consecutive list items that start with
/// prose.
fn lists<'d>(doc: &'d Doc<'_>) -> Vec<Vec<&'d Sent>> {
    let mut groups: Vec<Vec<&Sent>> = Vec::new();
    let mut previous: Option<usize> = None;
    for s in &doc.sentences {
        if doc.kind(s) != BlockKind::ListItem
            || !s.sentence.first
            || s.words().len() < 3
            || hidden_start(doc, s)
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

/// Rule 4.3: the items of a vertical list start in two ways.
pub fn vertical_list(doc: &Doc<'_>, _: &Settings<'_>) -> Vec<Finding> {
    let first = |s: &Sent| doc.view[s.start()..].chars().next().unwrap_or(' ');
    let mut out = Vec::new();
    for group in lists(doc) {
        let upper = group
            .iter()
            .filter(|s| first(s).is_ascii_uppercase())
            .count();
        let lower = group
            .iter()
            .filter(|s| first(s).is_ascii_lowercase())
            .count();
        if upper == 0 || lower == 0 || group.len() < 2 {
            continue;
        }
        let report_lower = lower <= upper;
        for s in group {
            let c = first(s);
            if !c.is_ascii_alphabetic() || c.is_ascii_lowercase() != report_lower {
                continue;
            }
            let shape = if report_lower {
                "a small letter"
            } else {
                "a capital letter"
            };
            out.push(Finding::info(
                Rule::R4_3,
                0.8,
                (s.start(), s.start() + 1),
                format!("The item of the list starts with {shape}, and the other items do not."),
                "Use the same construction for each item of a vertical list.",
            ));
        }
    }
    out
}

/// Rule 5.4: an instruction that gives its condition after the command.
pub fn condition_order(doc: &Doc<'_>, _: &Settings<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for s in &doc.sentences {
        if !doc.procedural(s) || doc.note(s) {
            continue;
        }
        let words = s.words();
        for (i, t) in words.iter().enumerate() {
            if !CONDITION_WORDS.contains(t.lower.as_str()) {
                continue;
            }
            if i == 0 {
                break;
            }
            if i < 3 || CLAUSE_VERBS.contains(words[i - 1].lower.as_str()) {
                continue;
            }
            // "to read the report and to stop when": the infinitive takes
            // the condition.
            if i >= 2
                && words[i - 2].lower == "to"
                && words[i - 1]
                    .text
                    .starts_with(|c: char| c.is_ascii_lowercase())
            {
                continue;
            }
            let clause = words[i + 1..].iter().any(|w| {
                CLAUSE_MARKERS.contains(w.lower.as_str())
                    || (w.lower.len() > 3 && (w.lower.ends_with("ed") || w.lower.ends_with("es")))
            });
            if !clause {
                continue;
            }
            out.push(Finding::info(
                Rule::R5_4,
                0.7,
                (t.start, words[words.len() - 1].end),
                format!(
                    "The instruction gives its condition (\"{}\") after the command.",
                    t.text
                ),
                "Write the condition first, then a comma, then the command.",
            ));
            break;
        }
    }
    out
}
