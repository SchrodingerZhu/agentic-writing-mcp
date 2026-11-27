//! Dictionary checks that need the parts of speech: the approved part of
//! speech of a word (rule 1.2), and the approved forms of a verb (rule 3.1)
//! and an adjective (rule 1.4).

use harper_brill::UPOS;
use harper_core::Degree;

use super::{Doc, Finding, Rule, Sent, Settings};
use crate::check::data::{BE_FORMS, Pos};
use crate::check::document::BlockKind;
use crate::check::grammar::stems;
use crate::extract::{Entry, PartOfSpeech, Status};

const VERB_SUFFIXES: [&str; 4] = ["ed", "es", "d", "s"];
const ADJECTIVE_SUFFIXES: [&str; 2] = ["est", "er"];

/// The open class of a dictionary part of speech that the checks compare.
fn compared(pos: PartOfSpeech) -> Option<Pos> {
    match pos {
        PartOfSpeech::Noun => Some(Pos::Noun),
        PartOfSpeech::Verb => Some(Pos::Verb),
        PartOfSpeech::Adjective => Some(Pos::Adjective),
        _ => None,
    }
}

fn given(upos: Option<UPOS>) -> Option<Pos> {
    match upos? {
        UPOS::NOUN => Some(Pos::Noun),
        UPOS::VERB => Some(Pos::Verb),
        UPOS::ADJ => Some(Pos::Adjective),
        _ => None,
    }
}

/// `"a"`, `"a" or "b"`, and `"a", "b", or "c"`.
fn quoted_list(words: &[&str]) -> String {
    let mut unique: Vec<&str> = Vec::new();
    for word in words {
        if !unique.contains(word) {
            unique.push(word);
        }
    }
    let items: Vec<String> = unique.iter().map(|w| format!("\"{w}\"")).collect();
    match items.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{}, or {last}", init.join(", ")),
    }
}

/// Skips a word of the glossary, a name, and a word with a hyphen or a digit.
fn skipped(s: &Sent, i: usize, settings: &Settings<'_>) -> bool {
    let t = &s.words()[i];
    let lemma = &s.tag(i).lemma;
    if settings.allowed(&t.lower) || (!lemma.is_empty() && settings.allowed(lemma)) {
        return true;
    }
    !t.text.chars().all(char::is_alphabetic) || (i > 0 && t.text.starts_with(char::is_uppercase))
}

/// The entries of a word, by its lemma first and then by its text.
fn entries<'a>(settings: &Settings<'a>, s: &Sent, i: usize) -> Vec<&'a Entry> {
    let lemma = &s.tag(i).lemma;
    if !lemma.is_empty() {
        let found: Vec<_> = settings.lexicon.headword(lemma).collect();
        if !found.is_empty() {
            return found;
        }
    }
    settings.lexicon.headword(s.word(i)).collect()
}

/// The approved parts of speech, the alternatives, and the given part of
/// speech, when the dictionary approves the word only as another one.
fn wrong_pos(settings: &Settings<'_>, s: &Sent, i: usize) -> Option<(Vec<Pos>, Vec<String>, Pos)> {
    let code = given(s.upos(i))?;
    // Rule 3.5 reports an "-ing" verb, and rule 3.3 permits a past
    // participle after "to be" as an adjective, as in "the unit is damaged".
    if s.gerund(i) || (s.participle(i) && i > 0 && BE_FORMS.contains(s.word(i - 1))) {
        return None;
    }
    let entries = entries(settings, s, i);
    let mut approved: Vec<Option<Pos>> = entries
        .iter()
        .filter(|e| e.status == Status::Approved)
        .map(|e| compared(e.part_of_speech))
        .collect();
    approved.sort_unstable();
    approved.dedup();
    if approved.is_empty() || approved.contains(&Some(code)) || approved.contains(&None) {
        return None;
    }
    let approved: Vec<Pos> = approved.into_iter().flatten().collect();
    // The tagger often gives a noun before a noun as an adjective, so a noun
    // and an adjective are not compared; a past participle as an adjective
    // is the subject of rule 3.3.
    if code == Pos::Adjective || (code == Pos::Noun && approved != [Pos::Verb]) {
        return None;
    }
    let alternatives = entries
        .iter()
        .filter(|e| e.status == Status::NotApproved && compared(e.part_of_speech) == Some(code))
        .flat_map(|e| e.alternatives.iter().map(|a| a.word.clone()))
        .collect();
    Some((approved, alternatives, code))
}

/// Rule 1.2: a word that the dictionary approves only as another part of
/// speech.
pub fn part_of_speech(doc: &Doc<'_>, settings: &Settings<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for s in &doc.sentences {
        // A heading or a table cell is usually a fragment, and the tagger
        // often gives a wrong part of speech for it.
        if !s.tagged()
            || matches!(doc.kind(s), BlockKind::Heading | BlockKind::TableCell)
            || s.words().len() < 3
        {
            continue;
        }
        for (i, t) in s.words().iter().enumerate() {
            if skipped(s, i, settings) {
                continue;
            }
            let Some((approved, alternatives, code)) = wrong_pos(settings, s, i) else {
                continue;
            };
            // The first word of an instruction is a verb, but the tagger
            // sometimes gives it as a noun.
            if i == 0 && code == Pos::Noun {
                continue;
            }
            let names = approved
                .iter()
                .map(|p| p.with_article())
                .collect::<Vec<_>>()
                .join(" or ");
            let suggestion = if alternatives.is_empty() {
                format!("Use the word only as {names}, or write an approved word.")
            } else {
                format!(
                    "Write {}.",
                    quoted_list(&alternatives.iter().map(String::as_str).collect::<Vec<_>>())
                )
            };
            out.push(
                Finding::info(
                    Rule::R1_2,
                    0.7,
                    (t.start, t.end),
                    format!(
                        "\"{}\" is approved only as {names}. Here it is {}.",
                        t.text,
                        code.with_article()
                    ),
                    suggestion,
                )
                .with_alternatives(alternatives),
            );
        }
    }
    out
}

/// The degree of an adjective: comparative or superlative.
fn degree(s: &Sent, i: usize) -> Option<Degree> {
    let lexical = &s.tag(i).lexical;
    if lexical.known {
        return lexical.degree.filter(|d| *d != Degree::Positive);
    }
    let word = s.word(i);
    if word.ends_with("est") {
        Some(Degree::Superlative)
    } else if word.ends_with("er") {
        Some(Degree::Comparative)
    } else {
        None
    }
}

/// The rule and the entry when the word is a form that its entry does not
/// list.
fn unlisted_form<'a>(settings: &Settings<'a>, s: &Sent, i: usize) -> Option<(Rule, &'a Entry)> {
    let (rule, pos, suffixes): (Rule, PartOfSpeech, &[&str]) =
        if s.tag(i).is(UPOS::VERB) && !s.gerund(i) {
            (Rule::R3_1, PartOfSpeech::Verb, &VERB_SUFFIXES)
        } else if s.tag(i).is(UPOS::ADJ) && degree(s, i).is_some() {
            (Rule::R1_4, PartOfSpeech::Adjective, &ADJECTIVE_SUFFIXES)
        } else {
            return None;
        };
    let word = s.word(i);
    // A headword or a listed form: rule 1.1 reports an unapproved headword.
    if !settings.lexicon.dictionary().lookup(word).is_empty() {
        return None;
    }
    // The lemma can be wrong for a word that the lexicon does not know, so
    // the stems of the regular endings are candidates too.
    let lemma = &s.tag(i).lemma;
    let mut candidates: Vec<String> = Vec::new();
    if !lemma.is_empty() && lemma != word {
        candidates.push(lemma.clone());
    }
    candidates.extend(stems(word, suffixes));
    candidates.iter().find_map(|candidate| {
        settings
            .lexicon
            .headword(candidate)
            .find(|e| {
                e.status == Status::Approved && e.part_of_speech == pos && !e.forms.is_empty()
            })
            .map(|e| (rule, e))
    })
}

/// Rules 3.1 and 1.4: a verb or an adjective in a form that its entry does
/// not list.
pub fn word_forms(doc: &Doc<'_>, settings: &Settings<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for s in doc.sentences.iter().filter(|s| s.tagged()) {
        for (i, t) in s.words().iter().enumerate() {
            if skipped(s, i, settings) {
                continue;
            }
            let Some((rule, entry)) = unlisted_form(settings, s, i) else {
                continue;
            };
            let kind = if entry.part_of_speech == PartOfSpeech::Verb {
                "verb"
            } else {
                "adjective"
            };
            let mut forms = vec![entry.word.as_str()];
            forms.extend(entry.forms.iter().map(String::as_str));
            out.push(
                Finding::warning(
                    rule,
                    0.8,
                    (t.start, t.end),
                    format!(
                        "\"{}\" is not an approved form of the {kind} \"{}\".",
                        t.text, entry.word
                    ),
                    format!("Write {}.", quoted_list(&forms)),
                )
                .with_alternatives(forms.iter().map(|f| (*f).to_owned()).collect()),
            );
        }
    }
    out
}
