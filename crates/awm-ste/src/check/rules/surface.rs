//! Sentence length, punctuation, and contractions.

use std::collections::HashMap;

use harper_brill::UPOS;

use super::{Doc, Finding, Rule, Sent, Settings};
use crate::check::data::{CONTRACTION_EXPANSIONS, S_CONTRACTIONS};
use crate::check::document::count_words;

/// The outer groups in parentheses of a sentence, with their marks.
fn parenthesized(masked: &str, s: &Sent) -> Vec<(usize, usize)> {
    let mut groups = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    for (offset, b) in masked.as_bytes()[s.start()..s.end()].iter().enumerate() {
        let at = s.start() + offset;
        match b {
            b'(' => {
                if depth == 0 {
                    start = at;
                }
                depth += 1;
            }
            b')' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    groups.push((start, at + 1));
                }
            }
            _ => {}
        }
    }
    groups
}

/// The start and the end of each name of many words in a sentence: two or
/// more proper nouns with only spaces between them, not all in capitals.
/// Rule 8.6 counts such a name as one word.
pub fn names(view: &str, s: &Sent) -> HashMap<usize, usize> {
    let mut out = HashMap::new();
    let words = s.words();
    let mut i = 0;
    while i < words.len() {
        let mut j = i;
        while s.upos(j) == Some(UPOS::PROPN)
            && s.upos(j + 1) == Some(UPOS::PROPN)
            && view[words[j].end..words[j + 1].start].trim().is_empty()
        {
            j += 1;
        }
        if j > i
            && words[i..=j]
                .iter()
                .any(|t| t.text.chars().any(char::is_lowercase))
        {
            out.insert(words[i].start, words[j].end);
        }
        i = j + 1;
    }
    out
}

/// Rule 5.1 (and 6.3, 8.5): sentences and text in parentheses over their
/// word limit.
pub fn sentence_length(doc: &Doc<'_>, settings: &Settings<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for s in &doc.sentences {
        let limit = doc.limit(s, settings.writing);
        let kind = if limit == 20 {
            "instruction"
        } else {
            "sentence"
        };
        let spans = names(doc.view, s);
        let words = if spans.is_empty() {
            s.sentence.count
        } else {
            count_words(doc.masked, s.start(), s.end(), &spans)
        };
        for (start, end) in parenthesized(doc.masked, s) {
            let group = count_words(doc.masked, start + 1, end - 1, &spans);
            if group > limit {
                out.push(Finding::warning(
                    Rule::R5_1,
                    0.9,
                    (start, end),
                    format!(
                        "The text in parentheses has {group} words. The limit is {limit} words."
                    ),
                    "Write the text in parentheses as a different sentence.",
                ));
            }
        }
        if words > limit {
            out.push(Finding::warning(
                Rule::R5_1,
                0.9,
                (s.start(), s.end()),
                format!("The {kind} has {words} words. The limit is {limit} words."),
                "Divide the sentence into two or more sentences.",
            ));
        }
    }
    out
}

/// Rule 8.1: semicolons that are not part of an HTML entity.
pub fn semicolons(doc: &Doc<'_>, _: &Settings<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    let bytes = doc.masked.as_bytes();
    for s in &doc.sentences {
        for (offset, &byte) in bytes[s.start()..s.end()].iter().enumerate() {
            let i = s.start() + offset;
            if byte != b';' || entity_before(&doc.masked[s.start().max(i.saturating_sub(11))..i]) {
                continue;
            }
            out.push(Finding::warning(
                Rule::R8_1,
                1.0,
                (i, i + 1),
                "The semicolon is the one punctuation mark that ASD-STE100 does not approve.",
                "Write two sentences, or use a list.",
            ));
        }
    }
    out
}

/// An entity such as "&amp" ends the text: "&" and one to ten letters,
/// digits, or "#".
fn entity_before(text: &str) -> bool {
    let Some(amp) = text.rfind('&') else {
        return false;
    };
    let name = &text[amp + 1..];
    (1..=10).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'#')
}

/// Rule 4.2: contracted verb forms.
pub fn contractions(doc: &Doc<'_>, _: &Settings<'_>) -> Vec<Finding> {
    const SUFFIXES: [&str; 6] = ["n't", "'re", "'ve", "'ll", "'m", "'d"];
    let mut out = Vec::new();
    for s in &doc.sentences {
        for t in s.words() {
            let contracted = S_CONTRACTIONS.contains(t.lower.as_str())
                || SUFFIXES
                    .iter()
                    .any(|end| t.lower.ends_with(end) && t.lower.len() > end.len());
            if !contracted {
                continue;
            }
            let full = CONTRACTION_EXPANSIONS.get(t.lower.as_str());
            let suggestion = full.map_or_else(
                || "Write the full form.".to_owned(),
                |full| format!("Write \"{full}\"."),
            );
            out.push(
                Finding::warning(
                    Rule::R4_2,
                    0.98,
                    (t.start, t.end),
                    format!("The contraction \"{}\" is not approved.", t.text),
                    suggestion,
                )
                .with_alternatives(full.map(|f| vec![(*f).to_owned()]).unwrap_or_default()),
            );
        }
    }
    out
}
