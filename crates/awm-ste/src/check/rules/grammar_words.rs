//! Word checks that need the part of speech: technical words in the wrong
//! part of speech, spellings that depend on it, nouns for actions, and
//! phrasal verbs whose particle comes after the object.

use harper_brill::UPOS;

use super::verbs::{match_phrasal, up_to_amount};
use super::{Doc, Finding, PhraseMatcher, Rule, Sent, Settings, phrases};
use crate::check::data::{
    ACTION_NOUNS, BE_FORMS, INTERRUPTERS, NOMINALIZATIONS, PHRASAL_VERBS, POS_SPELLINGS, Pos,
    QUOTE_MARKS, light_verb_nouns,
};
use crate::check::grammar::SyntaxKind;

/// Particles of phrasal verbs.
const PARTICLES: [&str; 9] = [
    "up", "down", "out", "off", "away", "back", "on", "in", "over",
];

/// A verb and a particle that tell a state, as "the light comes on".
const STATE_PARTICLES: [(&str, &str); 2] = [("come", "on"), ("come", "off")];

/// A particle that gives a state when an object comes between, as in "keep
/// the light on".
const SEPARATED_STATES: [(&str, &str); 1] = [("keep", "on")];

/// The lemma of a word, or its lower-case text.
fn base(s: &Sent, i: usize) -> &str {
    let lemma = &s.tag(i).lemma;
    if lemma.is_empty() { s.word(i) } else { lemma }
}

/// Whether a word modifies the noun after it, as "build" in "the build
/// output".
fn modifies_next(s: &Sent, i: usize) -> bool {
    s.tag(i).syntax + 1 == s.tags.get(i + 1).map_or(usize::MAX, |t| t.syntax)
        && s.upos(i + 1) == Some(UPOS::NOUN)
}

/// Whether a word is a verb, and not a label, a modifier, or a compound.
fn noun_as_verb(s: &Sent, i: usize) -> bool {
    s.words().len() >= 2
        && !s.words()[i].text.contains('-')
        && !modifies_next(s, i)
        && s.tag(i).is(UPOS::VERB)
}

/// Rules 1.7 and 1.13: a technical noun of the glossary as a verb, and a
/// technical verb as a noun.
pub fn technical_words(doc: &Doc<'_>, settings: &Settings<'_>) -> Vec<Finding> {
    let lexicon = &settings.lexicon;
    let single = |word: &&str| !word.contains(char::is_whitespace);
    let only_nouns: Vec<&str> = lexicon
        .nouns()
        .filter(single)
        .filter(|n| !lexicon.is_verb(n))
        .collect();
    let only_verbs: Vec<&str> = lexicon
        .verbs()
        .filter(single)
        .filter(|v| !lexicon.is_noun(v))
        .collect();
    if only_nouns.is_empty() && only_verbs.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for s in doc.sentences.iter().filter(|s| s.tagged()) {
        for (i, t) in s.words().iter().enumerate() {
            let base = base(s, i);
            let listed = |list: &[&str]| list.contains(&t.lower.as_str()) || list.contains(&base);
            if noun_as_verb(s, i) && listed(&only_nouns) {
                out.push(Finding::info(
                    Rule::R1_7,
                    0.7,
                    (t.start, t.end),
                    format!(
                        "\"{}\" is a technical noun, but this sentence uses it as a verb.",
                        t.text
                    ),
                    "Use an approved verb, and keep the technical noun as a noun.",
                ));
            } else if s.tag(i).is(UPOS::NOUN)
                && !modifies_next(s, i)
                && !t.lower.ends_with("ing")
                && listed(&only_verbs)
            {
                out.push(Finding::warning(
                    Rule::R1_13,
                    0.7,
                    (t.start, t.end),
                    format!(
                        "\"{}\" is a technical verb, but this sentence uses it as a noun.",
                        t.text
                    ),
                    format!("Write a sentence with \"{base}\" as its verb."),
                ));
            }
        }
    }
    out
}

fn pos_of(upos: Option<UPOS>) -> Option<Pos> {
    match upos? {
        UPOS::NOUN => Some(Pos::Noun),
        UPOS::VERB => Some(Pos::Verb),
        UPOS::ADJ => Some(Pos::Adjective),
        _ => None,
    }
}

/// Rule 1.14: a British spelling that the part of speech selects, such as
/// the noun "licence".
pub fn pos_spelling(doc: &Doc<'_>, settings: &Settings<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for s in doc.sentences.iter().filter(|s| s.tagged()) {
        for (i, t) in s.words().iter().enumerate() {
            let Some(&(british, american)) = POS_SPELLINGS.get(t.lower.as_str()) else {
                continue;
            };
            let Some(pos) = pos_of(s.upos(i)) else {
                continue;
            };
            if settings.allowed(&t.lower) || (i > 0 && t.text.starts_with(char::is_uppercase)) {
                continue;
            }
            let before = doc.view[..t.start].chars().next_back();
            let after = doc.view[t.end..].chars().next();
            if before.is_some_and(|c| QUOTE_MARKS.contains(&c))
                && after.is_some_and(|c| QUOTE_MARKS.contains(&c))
            {
                continue;
            }
            let message = if pos == british {
                format!(
                    "\"{}\" is the British spelling of the {}. American English writes \"{american}\".",
                    t.text,
                    british.name()
                )
            } else {
                format!(
                    "\"{}\" is not a correct spelling of the {}.",
                    t.text,
                    pos.name()
                )
            };
            out.push(
                Finding::warning(
                    Rule::R1_14,
                    0.9,
                    (t.start, t.end),
                    message,
                    format!("Write \"{american}\"."),
                )
                .with_alternatives(vec![american.to_owned()]),
            );
        }
    }
    out
}

/// Whether a word can be part of a noun phrase before its head noun.
fn noun_phrase_word(s: &Sent, k: usize) -> bool {
    matches!(
        s.upos(k),
        Some(UPOS::DET | UPOS::ADJ | UPOS::NUM | UPOS::NOUN | UPOS::PROPN | UPOS::ADV)
    )
}

/// The light verb of an action noun, as its first and last word: the verb
/// before the noun phrase of the noun ("perform an installation"), or the
/// passive verb after it ("the inspection was performed").
fn light_verb(s: &Sent, noun: usize, name: &str) -> Option<(usize, usize)> {
    let takes = |verb: usize| match light_verb_nouns(base(s, verb)) {
        Some(None) => true,
        Some(Some(nouns)) => nouns.contains(&name),
        None => false,
    };
    // The object of the verb.
    let mut k = noun;
    while k > 0 && noun_phrase_word(s, k - 1) {
        k -= 1;
    }
    if let Some(before) = k.checked_sub(1) {
        if s.word(before) == "out"
            && before > 0
            && base(s, before - 1) == "carry"
            && s.tag(before - 1).is(UPOS::VERB)
        {
            return Some((before - 1, before));
        }
        if s.tag(before).is(UPOS::VERB) && base(s, before) != "carry" && takes(before) {
            return Some((before, before));
        }
    }
    // The subject of a passive verb.
    if modifies_next_word(s, noun) {
        return None;
    }
    let be = noun + 1;
    if be >= s.words().len() || !BE_FORMS.contains(s.word(be)) {
        return None;
    }
    let mut verb = be + 1;
    while verb < s.words().len() && INTERRUPTERS.contains(s.word(verb)) {
        verb += 1;
    }
    if verb >= s.words().len() || !s.participle(verb) || !takes(verb) {
        return None;
    }
    if base(s, verb) == "carry" {
        return (s.words().get(verb + 1).is_some_and(|w| w.lower == "out"))
            .then_some((verb, verb + 1));
    }
    Some((verb, verb))
}

fn modifies_next_word(s: &Sent, i: usize) -> bool {
    matches!(s.upos(i + 1), Some(UPOS::NOUN | UPOS::PROPN))
}

/// Rule 3.7: an empty verb with a noun that names the action, as "perform
/// an installation of the software" for "install the software".
pub fn action_nouns(doc: &Doc<'_>, settings: &Settings<'_>) -> Vec<Finding> {
    let table = phrases(NOMINALIZATIONS);
    let matcher = PhraseMatcher::new(&table);
    let mut out = Vec::new();
    for s in doc.sentences.iter().filter(|s| s.tagged()) {
        let listed: Vec<usize> = matcher.matches(s).into_iter().map(|(i, _)| i).collect();
        for (n, t) in s.words().iter().enumerate() {
            if !s.tag(n).is(UPOS::NOUN) || settings.allowed(&t.lower) {
                continue;
            }
            let name = if ACTION_NOUNS.contains_key(base(s, n)) {
                base(s, n)
            } else {
                t.lower.as_str()
            };
            let Some(verb) = ACTION_NOUNS.get(name) else {
                continue;
            };
            let Some((first, last)) = light_verb(s, n, name) else {
                continue;
            };
            if listed.contains(&first) {
                continue;
            }
            let (start, end) = (first.min(n), last.max(n));
            out.push(
                Finding::warning(
                    Rule::R3_7,
                    0.85,
                    (s.words()[start].start, s.words()[end].end),
                    format!("\"{}\" uses a noun for an action.", doc.span(s, start, end)),
                    format!("Write the verb \"{verb}\"."),
                )
                .with_alternatives(vec![(*verb).to_owned()]),
            );
        }
    }
    out
}

/// Whether a particle ends its verb phrase: the end of the sentence, a mark,
/// a preposition, a conjunction, or an adverb comes after it.
fn particle_ends(s: &Sent, p: usize) -> bool {
    let k = s.tag(p).syntax;
    match s.syntax.get(k + 1) {
        None => true,
        Some(t) => match t.kind {
            SyntaxKind::Punctuation(_) => true,
            SyntaxKind::Code => false,
            SyntaxKind::Word(_) => matches!(
                t.upos,
                Some(UPOS::ADP | UPOS::CCONJ | UPOS::SCONJ | UPOS::ADV | UPOS::PART)
            ),
        },
    }
}

/// The verb of a particle, and whether the two words are adjacent.
fn particle_verb(s: &Sent, p: usize) -> Option<(usize, bool)> {
    if !PARTICLES.contains(&s.word(p)) || !particle_ends(s, p) || p == 0 {
        return None;
    }
    // A form of "be", as in "the light is on", tells a state.
    let verb = |k: usize| {
        s.tag(k).is(UPOS::VERB) && !BE_FORMS.contains(s.word(k)) && !s.word(k).contains('\'')
    };
    if verb(p - 1) {
        return Some((p - 1, true));
    }
    // A noun phrase of at most five words between the verb and the particle.
    let mut k = p;
    while k > 0 && p - k < 5 && (noun_phrase_word(s, k - 1) || s.upos(k - 1) == Some(UPOS::PRON)) {
        k -= 1;
    }
    let before = k.checked_sub(1)?;
    (k < p && verb(before) && s.tag(before).syntax + 1 == s.tag(k).syntax)
        .then_some((before, false))
}

/// Rule 9.3: a verb and its particle that the word list does not find, as
/// "turn the pump off" or "log in".
pub fn separated_phrasal(doc: &Doc<'_>, settings: &Settings<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for s in doc.sentences.iter().filter(|s| s.tagged()) {
        for p in 0..s.words().len() {
            let Some((verb, joined)) = particle_verb(s, p) else {
                continue;
            };
            if settings.lexicon.is_verb(s.word(verb))
                || match_phrasal(doc, s, verb, settings).is_some()
                || up_to_amount(s, p)
            {
                continue;
            }
            let phrase = doc.span(s, verb, p);
            if settings.allowed(&phrase) {
                continue;
            }
            let key = (base(s, verb), s.word(p));
            if STATE_PARTICLES.contains(&key) || (SEPARATED_STATES.contains(&key) && !joined) {
                continue;
            }
            let suggestion = PHRASAL_VERBS
                .iter()
                .find(|(b, particles, _)| *b == key.0 && particles == &[key.1])
                .map(|(_, _, s)| *s);
            if !joined && suggestion.is_none() {
                continue;
            }
            out.push(Finding::warning(
                Rule::R9_3,
                if suggestion.is_some() { 0.85 } else { 0.7 },
                (s.words()[verb].start, s.words()[p].end),
                format!("\"{phrase}\" is a phrasal verb (\"{} {}\"). ASD-STE100 does not approve phrasal verbs.", key.0, key.1),
                suggestion.unwrap_or("Write one verb that has the same meaning."),
            ));
        }
    }
    out
}
