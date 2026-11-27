//! An article that the writer omitted (rule 4.2).

use harper_brill::UPOS;

use super::{Doc, Finding, Rule, Sent, Settings};
use crate::check::data::{COUNT_NOUNS, MASS_NOUNS, MASS_SUFFIXES, PRONOUN_NOUNS, QUANTITY_WORDS};
use crate::check::document::BlockKind;

/// A hand check of real text gave a precision of less than 0.9, so the
/// finding shows only with a low minimum confidence.
const CONFIDENCE: f32 = 0.5;

/// A noun before one of these characters names the next element, as in
/// "set option `color`".
const NAMING_MARKS: &str = "`\"'\u{201c}\u{2018}:#0123456789<([{";
/// A noun after one of these characters belongs to code, a link, or a
/// quotation.
const PREVIOUS_MARKS: &str = "`\"'\u{201d}\u{2019})]";
/// A word next to one of these characters is part of a path or an address.
const JOINING_MARKS: &str = "/\\:@#_=-";

/// Whether the sentence has a finite verb, and is not a label such as a
/// list item with no verb.
fn is_clause(s: &Sent) -> bool {
    (0..s.words().len()).any(|i| s.finite(i))
}

/// A common singular word in small letters, and not a name or a plural that
/// the tagger did not find.
fn plain_word(text: &str) -> bool {
    if text.ends_with('s')
        && !(text.ends_with("ss") || text.ends_with("us") || text.ends_with("is"))
    {
        return false;
    }
    text.chars().all(|c| c.is_alphabetic() && c.is_lowercase()) && text.chars().count() >= 4
}

fn mass(word: &str) -> bool {
    if COUNT_NOUNS.contains(word) {
        return false;
    }
    MASS_NOUNS.contains(word)
        || PRONOUN_NOUNS.contains(word)
        || MASS_SUFFIXES.iter().any(|suffix| word.ends_with(suffix))
}

const POSSESSIVES: [&str; 7] = ["my", "your", "his", "her", "its", "our", "their"];

/// Whether a word takes the place of an article.
fn determiner(s: &Sent, k: usize) -> bool {
    let word = s.word(k);
    matches!(s.upos(k), Some(UPOS::DET | UPOS::NUM))
        || POSSESSIVES.contains(&word)
        || QUANTITY_WORDS.contains(word)
        || word.ends_with("'s")
}

/// Whether the word is part of a path, an address, or an identifier.
fn attached(view: &str, start: usize, end: usize) -> bool {
    let before = view[..start].chars().next_back();
    let mut after = view[end..].chars();
    let first = after.next();
    if before.is_some_and(|c| JOINING_MARKS.contains(c)) {
        return true;
    }
    first.is_some_and(|c| {
        JOINING_MARKS.contains(c) || (c == '.' && after.next().is_some_and(|c| !c.is_whitespace()))
    })
}

/// The first word of the noun phrase that ends at noun `i`.
fn phrase_start(s: &Sent, i: usize) -> usize {
    let mut k = i;
    while k > 0
        && matches!(
            s.upos(k - 1),
            Some(UPOS::ADJ | UPOS::ADV | UPOS::NOUN | UPOS::PROPN | UPOS::VERB)
        )
        && !QUANTITY_WORDS.contains(s.word(k - 1))
        && !(s.tag(k - 1).is_verb() && !s.participle(k - 1) && !s.gerund(k - 1))
    {
        k -= 1;
    }
    k
}

/// Whether the noun phrase of noun `i`, which starts at word `first`, is a
/// subject or an object: after a verb that is not an "-ing" form, or before
/// a finite verb at the start of a clause.
fn subject_or_object(doc: &Doc<'_>, s: &Sent, first: usize, i: usize) -> bool {
    if let Some(verb) = first.checked_sub(1)
        && s.tag(verb).is_verb()
        && !s.gerund(verb)
    {
        return true;
    }
    let starts_clause = first == 0
        || matches!(s.upos(first - 1), Some(UPOS::SCONJ))
        || doc.view[..s.words()[first].start].trim_end().ends_with(',');
    starts_clause && i + 1 < s.words().len() && s.finite(i + 1)
}

fn needs_article(doc: &Doc<'_>, s: &Sent, i: usize) -> bool {
    let words = s.words();
    let t = &words[i];
    if !s.tag(i).is(UPOS::NOUN)
        || s.tag(i).lexical.plural_noun
        || !plain_word(&t.text)
        || mass(&t.lower)
        || attached(doc.view, t.start, t.end)
    {
        return false;
    }
    // The noun modifies the next word, or the next word shows that the
    // tagger read a verb as the noun.
    if let Some(next) = words.get(i + 1)
        && (s.upos(i + 1) == Some(UPOS::NOUN)
            || s.gerund(i + 1)
            || matches!(next.lower.as_str(), "the" | "a" | "an"))
    {
        return false;
    }
    // "line by line" is a fixed expression.
    if words.get(i + 1).is_some_and(|w| w.lower == "by")
        && words.get(i + 2).is_some_and(|w| w.lower == t.lower)
    {
        return false;
    }
    // A list of nouns.
    if doc.view[t.end..s.end()].trim_start().starts_with(',') {
        return false;
    }
    let first = phrase_start(s, i);
    if (first..i).any(|k| determiner(s, k))
        || first.checked_sub(1).is_some_and(|k| determiner(s, k))
    {
        return false;
    }
    if !subject_or_object(doc, s, first, i) {
        return false;
    }
    let next_mark = doc.view[t.end..]
        .trim_start_matches([' ', '\t'])
        .chars()
        .next();
    if next_mark.is_some_and(|c| NAMING_MARKS.contains(c)) {
        return false;
    }
    let before = doc.view[..words[first].start].trim_end_matches([' ', '\t']);
    !(before.ends_with("'s")
        || before.ends_with("\u{2019}s")
        || before
            .chars()
            .next_back()
            .is_some_and(|c| PREVIOUS_MARKS.contains(c)))
}

/// Rule 4.2: a singular count noun, as a subject or an object, with no
/// article.
pub fn omitted_article(doc: &Doc<'_>, _: &Settings<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for s in &doc.sentences {
        if !s.tagged()
            || matches!(doc.kind(s), BlockKind::Heading | BlockKind::TableCell)
            || !is_clause(s)
        {
            continue;
        }
        for (i, t) in s.words().iter().enumerate() {
            if needs_article(doc, s, i) {
                out.push(Finding::info(
                    Rule::R4_2,
                    CONFIDENCE,
                    (t.start, t.end),
                    format!("The noun \"{}\" has no article.", t.text),
                    format!(
                        "Write \"the {0}\" or \"a {0}\", if the noun is not a name.",
                        t.lower
                    ),
                ));
            }
        }
    }
    out
}
