//! Word and word group checks.

use std::collections::{BTreeSet, HashMap, HashSet};

use harper_brill::UPOS;

use super::{Doc, Finding, PhraseMatcher, Rule, Sent, Settings, phrases};
use crate::check::data::{
    BANNED_PHRASES, BANNED_WORDS, BRITISH_SPELLINGS, DETERMINERS, LATIN_ABBREVIATIONS,
    NOMINALIZATIONS, PHRASE_STOPPERS,
};

/// Groups phrase matches by the index of their first word.
fn starts(matches: Vec<(usize, usize)>) -> HashMap<usize, Vec<usize>> {
    let mut out: HashMap<usize, Vec<usize>> = HashMap::new();
    for (i, phrase) in matches {
        out.entry(i).or_default().push(phrase);
    }
    out
}

/// Whether a determiner of the same noun phrase comes before the word.
pub fn preceded_by_determiner(s: &Sent, i: usize) -> bool {
    for back in 1..=i.min(3) {
        let previous = s.word(i - back);
        if DETERMINERS.contains(previous) || previous.ends_with("'s") {
            return true;
        }
        if PHRASE_STOPPERS.contains(previous) {
            return false;
        }
    }
    false
}

/// "Write "a", or "b"." for a list of words.
pub fn write_one_of(words: &[String]) -> String {
    format!("Write \"{}\".", words.join("\", or \""))
}

fn lookup_dictionary(s: &Sent, i: usize, settings: &Settings<'_>) -> Option<Finding> {
    let t = &s.words()[i];
    let result = settings.lexicon.unapproved(&t.lower)?;
    let mut confidence = 0.95;
    if result.only_verb {
        // The dictionary rejects only the verb. The tag tells a verb from a
        // noun; without it, a determiner before the word shows a noun.
        let pos = s.upos(i);
        if matches!(pos, Some(UPOS::NOUN | UPOS::ADJ))
            || (pos != Some(UPOS::VERB) && preceded_by_determiner(s, i))
        {
            return None;
        }
        if pos != Some(UPOS::VERB) {
            confidence = 0.6;
        }
    }
    let suggestion = if result.alternatives.is_empty() {
        "The dictionary gives no alternative. Write the idea in approved words.".to_owned()
    } else {
        write_one_of(&result.alternatives)
    };
    Some(
        Finding::warning(
            Rule::R1_1,
            confidence,
            (t.start, t.end),
            format!("\"{}\" is not an approved word.", t.text),
            suggestion,
        )
        .with_alternatives(result.alternatives),
    )
}

/// Rule 1.1: words and word groups that are not approved.
pub fn terms(doc: &Doc<'_>, settings: &Settings<'_>) -> Vec<Finding> {
    let table = phrases(BANNED_PHRASES);
    let matcher = PhraseMatcher::new(&table);
    let mut out = Vec::new();
    for s in &doc.sentences {
        let starts = starts(matcher.matches(s));
        let words = s.words();
        let mut i = 0;
        'words: while i < words.len() {
            for &phrase in starts.get(&i).into_iter().flatten() {
                let (phrase_words, replacement) = BANNED_PHRASES[phrase];
                let last = i + phrase_words.len() - 1;
                let text = doc.span(s, i, last);
                if settings.allowed(&text) {
                    continue;
                }
                out.push(
                    Finding::warning(
                        Rule::R1_1,
                        0.9,
                        (words[i].start, words[last].end),
                        format!("\"{text}\" is not an approved word group."),
                        format!("Write \"{replacement}\"."),
                    )
                    .with_alternatives(vec![replacement.to_owned()]),
                );
                i += phrase_words.len();
                continue 'words;
            }
            let t = &words[i];
            if !settings.allowed(&t.lower) {
                if let Some(finding) = lookup_dictionary(s, i, settings) {
                    out.push(finding);
                } else if let Some(replacement) = BANNED_WORDS.get(t.lower.as_str()) {
                    out.push(
                        Finding::warning(
                            Rule::R1_1,
                            0.9,
                            (t.start, t.end),
                            format!("\"{}\" is not an approved word.", t.text),
                            format!("Write \"{replacement}\"."),
                        )
                        .with_alternatives(vec![(*replacement).to_owned()]),
                    );
                }
            }
            i += 1;
        }
    }
    out
}

/// Rule 1.14: British spellings, outside a name.
pub fn spelling(doc: &Doc<'_>, settings: &Settings<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for s in &doc.sentences {
        for (i, t) in s.words().iter().enumerate() {
            let Some(american) = BRITISH_SPELLINGS.get(t.lower.as_str()) else {
                continue;
            };
            if settings.allowed(&t.lower) || (i > 0 && t.text.starts_with(char::is_uppercase)) {
                continue;
            }
            out.push(
                Finding::warning(
                    Rule::R1_14,
                    0.9,
                    (t.start, t.end),
                    format!("\"{}\" is a British spelling.", t.text),
                    format!("Write \"{american}\"."),
                )
                .with_alternatives(vec![(*american).to_owned()]),
            );
        }
    }
    out
}

/// Rule 3.7: word groups that use a noun for an action.
pub fn nominalizations(doc: &Doc<'_>, _: &Settings<'_>) -> Vec<Finding> {
    let table = phrases(NOMINALIZATIONS);
    let matcher = PhraseMatcher::new(&table);
    let mut out = Vec::new();
    for s in &doc.sentences {
        let starts = starts(matcher.matches(s));
        let mut i = 0;
        while i < s.words().len() {
            if let Some(&phrase) = starts.get(&i).and_then(|p| p.first()) {
                let (phrase_words, replacement) = NOMINALIZATIONS[phrase];
                let last = i + phrase_words.len() - 1;
                out.push(
                    Finding::warning(
                        Rule::R3_7,
                        0.9,
                        (s.words()[i].start, s.words()[last].end),
                        format!("\"{}\" uses a noun for an action.", doc.span(s, i, last)),
                        format!("Write \"{replacement}\"."),
                    )
                    .with_alternatives(vec![replacement.to_owned()]),
                );
                i = last;
            }
            i += 1;
        }
    }
    out
}

/// General recommendation 6: a Latin abbreviation in small letters with its
/// period.
pub fn latin_abbreviations(doc: &Doc<'_>, settings: &Settings<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for s in &doc.sentences {
        for t in s.words() {
            let Some(meaning) = LATIN_ABBREVIATIONS.get(t.lower.as_str()) else {
                continue;
            };
            if settings.allowed(&t.lower)
                || t.text != t.lower
                || doc.view.as_bytes().get(t.end) != Some(&b'.')
            {
                continue;
            }
            out.push(Finding::info(
                Rule::Gr6,
                0.9,
                (t.start, t.end),
                format!("\"{}\" is a Latin abbreviation.", t.text),
                format!("Write \"{meaning}\"."),
            ));
        }
    }
    out
}

/// Rule 1.11: another name for an item that has a preferred name.
pub fn one_name(doc: &Doc<'_>, settings: &Settings<'_>) -> Vec<Finding> {
    let names: Vec<(&str, Vec<String>)> = settings
        .preferred
        .iter()
        .flat_map(|p| {
            p.instead.iter().map(move |old| {
                (
                    p.name.as_str(),
                    old.to_lowercase()
                        .split_whitespace()
                        .map(str::to_owned)
                        .collect(),
                )
            })
        })
        .collect();
    let table: Vec<Vec<String>> = names.iter().map(|(_, words)| words.clone()).collect();
    let matcher = PhraseMatcher::new(&table);
    let mut out = Vec::new();
    for s in &doc.sentences {
        for (i, name) in matcher.matches(s) {
            let (preferred, words) = &names[name];
            let last = i + words.len() - 1;
            out.push(
                Finding::warning(
                    Rule::R1_11,
                    0.95,
                    (s.words()[i].start, s.words()[last].end),
                    format!(
                        "The text uses \"{}\" and \"{preferred}\" for the same item.",
                        doc.span(s, i, last)
                    ),
                    format!("Write \"{preferred}\"."),
                )
                .with_alternatives(vec![(*preferred).to_owned()]),
            );
        }
    }
    out
}

/// Rule 1.9: the first use of a technical noun of the glossary that is
/// longer than the limit.
pub fn short_noun(doc: &Doc<'_>, settings: &Settings<'_>) -> Vec<Finding> {
    let limit = settings.max_noun_words;
    if limit == 0 {
        return Vec::new();
    }
    let names: BTreeSet<Vec<String>> = settings
        .lexicon
        .nouns()
        .chain(settings.preferred.iter().map(|p| p.name.as_str()))
        .map(|name| {
            name.to_lowercase()
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .filter(|words| words.len() > limit)
        .collect();
    let table: Vec<Vec<String>> = names.into_iter().collect();
    let matcher = PhraseMatcher::new(&table);
    let mut reported = HashSet::new();
    let mut out = Vec::new();
    for s in &doc.sentences {
        for (i, name) in matcher.matches(s) {
            if !reported.insert(name) {
                continue;
            }
            let count = table[name].len();
            let last = i + count - 1;
            out.push(Finding::warning(
                Rule::R1_9,
                0.95,
                (s.words()[i].start, s.words()[last].end),
                format!(
                    "The technical noun \"{}\" has {count} words. The limit is {limit} words.",
                    doc.span(s, i, last)
                ),
                "Select a shorter technical noun.",
            ));
        }
    }
    out
}
