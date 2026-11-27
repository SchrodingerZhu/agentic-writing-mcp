//! The words that a check may use: the STE dictionary and the glossary of
//! technical nouns and verbs of the request.

use std::collections::HashSet;

use harper_brill::UPOS;

use super::grammar::PosSet;
use crate::extract::{Dictionary, Entry, PartOfSpeech, Status};

pub struct Lexicon<'a> {
    dictionary: &'a Dictionary,
    nouns: HashSet<String>,
    verbs: HashSet<String>,
}

/// What the dictionary tells of a word that it does not approve.
pub struct Unapproved {
    pub alternatives: Vec<String>,
    /// Each entry of the word is a verb, so the word is approved as another
    /// part of speech only by its absence.
    pub only_verb: bool,
}

impl<'a> Lexicon<'a> {
    pub fn new(dictionary: &'a Dictionary, nouns: &[String], verbs: &[String]) -> Self {
        let fold = |terms: &[String]| {
            terms
                .iter()
                .map(|t| t.trim().to_lowercase())
                .filter(|t| !t.is_empty())
                .collect()
        };
        Self {
            dictionary,
            nouns: fold(nouns),
            verbs: fold(verbs),
        }
    }

    pub fn dictionary(&self) -> &'a Dictionary {
        self.dictionary
    }

    /// Whether the glossary gives the word or the word group, in any case.
    pub fn allowed(&self, word: &str) -> bool {
        let lower = word.to_lowercase();
        self.nouns.contains(&lower) || self.verbs.contains(&lower)
    }

    /// The technical nouns of the glossary.
    pub fn nouns(&self) -> impl Iterator<Item = &str> {
        self.nouns.iter().map(String::as_str)
    }

    /// The technical verbs of the glossary.
    pub fn verbs(&self) -> impl Iterator<Item = &str> {
        self.verbs.iter().map(String::as_str)
    }

    pub fn is_noun(&self, word: &str) -> bool {
        self.nouns.contains(word)
    }

    pub fn is_verb(&self, word: &str) -> bool {
        self.verbs.contains(word)
    }

    /// The entries whose headword is `word`.
    pub fn headword(&self, word: &str) -> impl Iterator<Item = &'a Entry> {
        let lower = word.to_lowercase();
        self.dictionary
            .lookup(&lower)
            .iter()
            .filter(move |e| e.word == lower)
    }

    /// The entries that list `form` as one of their other forms.
    pub fn by_form(&self, form: &str) -> impl Iterator<Item = &'a Entry> {
        let lower = form.to_lowercase();
        self.dictionary
            .lookup(&lower)
            .iter()
            .filter(move |e| e.word != lower)
    }

    /// The headword of an entry of the given part of speech that lists `form`.
    pub fn headword_of_form(&self, form: &str, pos: PartOfSpeech) -> Option<&'a str> {
        self.by_form(form)
            .find(|e| e.part_of_speech == pos)
            .map(|e| e.word.as_str())
    }

    /// The open word classes that the dictionary and the glossary give the
    /// word.
    pub fn open_classes(&self, lower: &str) -> PosSet {
        let mut set = PosSet::default();
        for entry in self.dictionary.lookup(lower) {
            if let Some(pos) = upos(entry.part_of_speech) {
                set = set.with(pos);
            }
        }
        if self.nouns.contains(lower) {
            set = set.with(UPOS::NOUN);
        }
        if self.verbs.contains(lower) {
            set = set.with(UPOS::VERB);
        }
        set
    }

    /// The alternatives of a word that no entry approves; `None` when an
    /// entry approves it or the dictionary does not list it.
    pub fn unapproved(&self, word: &str) -> Option<Unapproved> {
        let mut entries: Vec<&Entry> = self.headword(word).collect();
        if entries.is_empty() {
            entries = self.by_form(word).collect();
        }
        if entries.is_empty() || entries.iter().any(|e| e.status == Status::Approved) {
            return None;
        }
        let mut alternatives: Vec<String> = Vec::new();
        for alternative in entries.iter().flat_map(|e| &e.alternatives) {
            if !alternatives.contains(&alternative.word) && alternative.word != word {
                alternatives.push(alternative.word.clone());
            }
        }
        Some(Unapproved {
            alternatives,
            only_verb: entries
                .iter()
                .all(|e| e.part_of_speech == PartOfSpeech::Verb),
        })
    }
}

/// The tag of a dictionary part of speech of an open class.
pub fn upos(pos: PartOfSpeech) -> Option<UPOS> {
    match pos {
        PartOfSpeech::Noun => Some(UPOS::NOUN),
        PartOfSpeech::Verb => Some(UPOS::VERB),
        PartOfSpeech::Adjective => Some(UPOS::ADJ),
        PartOfSpeech::Adverb => Some(UPOS::ADV),
        _ => None,
    }
}
