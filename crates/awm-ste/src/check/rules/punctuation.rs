//! Hyphens between the words of a compound modifier (rule 8.2).

use harper_brill::UPOS;

use super::{Doc, Finding, Rule, Sent, Settings};
use crate::check::data::{COMPOUND_PAIRS, SECOND_WORDS};

/// The largest number that is a quantity, and not a year, before a noun.
const MAX_QUANTITY: u32 = 1000;
/// A shorter word, such as "mm" or "kb", is the symbol of a unit.
const MIN_WORD: usize = 3;
/// Adverbs that join an adjective or a participle, as in "well known".
const JOINING_ADVERBS: [&str; 2] = ["well", "ill"];

/// A singular common noun.
fn singular_noun(s: &Sent, i: usize) -> bool {
    s.tag(i).is(UPOS::NOUN) && !s.tag(i).lexical.plural_noun && s.tag(i).lemma == s.word(i)
}

/// Whether words `i` and `i + 1` make one modifier of the noun at `i + 2`.
fn joined(s: &Sent, i: usize) -> bool {
    let (a, b) = (s.word(i), s.word(i + 1));
    if !s.tag(i + 2).is(UPOS::NOUN) {
        return false;
    }
    // "user friendly panel"
    if s.tag(i).is(UPOS::NOUN) && SECOND_WORDS.contains(b) {
        return true;
    }
    // "well known problem"
    if JOINING_ADVERBS.contains(&a) {
        return s.tag(i + 1).is(UPOS::ADJ) || s.participle(i + 1);
    }
    // "32 bit counter"; "11 word groups" counts the groups, so the noun must
    // be singular. A number in words, as in "one verb construction", usually
    // counts the item.
    if a.replace(',', "")
        .parse::<u32>()
        .is_ok_and(|n| n < MAX_QUANTITY)
    {
        return singular_noun(s, i + 1)
            && singular_noun(s, i + 2)
            && b.chars().all(char::is_alphabetic)
            && b.chars().count() >= MIN_WORD;
    }
    // "high pressure valve"
    s.tag(i).is(UPOS::ADJ) && singular_noun(s, i + 1) && COMPOUND_PAIRS.contains(&(a, b))
}

/// Rule 8.2: two words that modify a noun as one unit, with no hyphen.
pub fn compound_hyphen(doc: &Doc<'_>, _: &Settings<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for s in doc.sentences.iter().filter(|s| s.tagged()) {
        let words = s.words();
        let adjacent = |k: usize| doc.view[words[k].end..words[k + 1].start].trim().is_empty();
        for i in 0..words.len().saturating_sub(2) {
            if !(adjacent(i) && adjacent(i + 1) && joined(s, i)) {
                continue;
            }
            let (a, b, c) = (&words[i].text, &words[i + 1].text, &words[i + 2].text);
            out.push(Finding::info(
                Rule::R8_2,
                0.7,
                (words[i].start, words[i + 1].end),
                format!("\"{a} {b}\" is one modifier of \"{c}\"."),
                format!("Write \"{a}-{b} {c}\"."),
            ));
        }
    }
    out
}
