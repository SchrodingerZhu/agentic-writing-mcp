//! The checks. Each one reads a unit of the document (a paragraph, a list, a
//! heading) and returns findings with offsets into that unit.
//!
//! The checks are a port of the Issue 9 checks of ste-cli
//! (<https://github.com/TudorAndrei/ste-cli>, MIT, Copyright (c) 2026 Tudor
//! Andrei Dumitrascu): the same word lists, the same counting rules, and the
//! same confidences. ste-cli reads a dependency parse; this port reads the
//! parts of speech of [`super::grammar`] and the positions of the words
//! instead, so each check that needs a relation between two words finds it
//! from their order and tags.

mod forms;
mod grammar_words;
mod meaning;
mod omissions;
mod procedures;
mod punctuation;
mod structure;
mod surface;
mod syntax;
mod verb_forms;
mod verbs;
mod words;

use std::collections::HashMap;

use awm_core::report::Severity;
use awm_core::spec::WritingType;
use harper_brill::UPOS;
use harper_core::VerbFormFlags;

use super::data::{BE_FORMS, IRREGULAR_PARTICIPLES, QUOTE_MARKS};
use super::document::{Block, BlockKind, Sentence};
use super::grammar::{Syntax, SyntaxKind, Tag};
use super::lexicon::Lexicon;

pub use surface::names;

/// A rule of the specification that a check reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Rule {
    R1_1,
    R1_2,
    R1_3,
    R1_4,
    R1_7,
    R1_9,
    R1_11,
    R1_13,
    R1_14,
    R2_1,
    R3_1,
    R3_2,
    R3_3,
    R3_4,
    R3_5,
    R3_6,
    R3_7,
    R4_2,
    R4_3,
    R5_1,
    R5_2,
    R5_3,
    R5_4,
    R5_5,
    R6_6,
    R7_1,
    R7_2,
    R7_3,
    R8_1,
    R8_2,
    R9_3,
    /// General recommendation 6: Latin abbreviations.
    Gr6,
}

impl Rule {
    /// The number of the rule, as the specification gives it.
    pub fn id(self) -> &'static str {
        match self {
            Rule::R1_1 => "1.1",
            Rule::R1_2 => "1.2",
            Rule::R1_3 => "1.3",
            Rule::R1_4 => "1.4",
            Rule::R1_7 => "1.7",
            Rule::R1_9 => "1.9",
            Rule::R1_11 => "1.11",
            Rule::R1_13 => "1.13",
            Rule::R1_14 => "1.14",
            Rule::R2_1 => "2.1",
            Rule::R3_1 => "3.1",
            Rule::R3_2 => "3.2",
            Rule::R3_3 => "3.3",
            Rule::R3_4 => "3.4",
            Rule::R3_5 => "3.5",
            Rule::R3_6 => "3.6",
            Rule::R3_7 => "3.7",
            Rule::R4_2 => "4.2",
            Rule::R4_3 => "4.3",
            Rule::R5_1 => "5.1",
            Rule::R5_2 => "5.2",
            Rule::R5_3 => "5.3",
            Rule::R5_4 => "5.4",
            Rule::R5_5 => "5.5",
            Rule::R6_6 => "6.6",
            Rule::R7_1 => "7.1",
            Rule::R7_2 => "7.2",
            Rule::R7_3 => "7.3",
            Rule::R8_1 => "8.1",
            Rule::R8_2 => "8.2",
            Rule::R9_3 => "9.3",
            Rule::Gr6 => "GR-6",
        }
    }
}

/// One finding of a check, with offsets into its unit.
#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    pub rule: Rule,
    pub severity: Severity,
    pub confidence: f32,
    pub start: usize,
    pub end: usize,
    pub message: String,
    pub suggestion: String,
    pub alternatives: Vec<String>,
    pub meaning: Option<String>,
}

impl Finding {
    pub fn new(
        rule: Rule,
        severity: Severity,
        confidence: f32,
        span: (usize, usize),
        message: impl Into<String>,
        suggestion: impl Into<String>,
    ) -> Self {
        Self {
            rule,
            severity,
            confidence,
            start: span.0,
            end: span.1,
            message: message.into(),
            suggestion: suggestion.into(),
            alternatives: Vec::new(),
            meaning: None,
        }
    }

    pub fn warning(
        rule: Rule,
        confidence: f32,
        span: (usize, usize),
        message: impl Into<String>,
        suggestion: impl Into<String>,
    ) -> Self {
        Self::new(
            rule,
            Severity::Warning,
            confidence,
            span,
            message,
            suggestion,
        )
    }

    pub fn info(
        rule: Rule,
        confidence: f32,
        span: (usize, usize),
        message: impl Into<String>,
        suggestion: impl Into<String>,
    ) -> Self {
        Self::new(rule, Severity::Info, confidence, span, message, suggestion)
    }

    pub fn with_alternatives(mut self, alternatives: Vec<String>) -> Self {
        self.alternatives = alternatives;
        self
    }
}

/// A name for an item, and the other names that the text must not use for
/// it (rule 1.11).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PreferredName {
    pub name: String,
    pub instead: Vec<String>,
}

/// The settings of the checks for one request.
pub struct Settings<'a> {
    pub lexicon: Lexicon<'a>,
    pub writing: WritingType,
    pub preferred: &'a [PreferredName],
    /// The largest number of words of a technical noun of the glossary
    /// (rule 1.9); zero turns the check off.
    pub max_noun_words: usize,
}

impl Settings<'_> {
    pub fn allowed(&self, word: &str) -> bool {
        self.lexicon.allowed(word)
    }
}

/// A sentence and its grammar.
pub struct Sent {
    pub sentence: Sentence,
    pub tags: Vec<Tag>,
    pub syntax: Vec<Syntax>,
}

impl Sent {
    pub fn start(&self) -> usize {
        self.sentence.start
    }

    pub fn end(&self) -> usize {
        self.sentence.end
    }

    pub fn words(&self) -> &[super::document::Token] {
        &self.sentence.words
    }

    pub fn word(&self, i: usize) -> &str {
        &self.sentence.words[i].lower
    }

    pub fn tag(&self, i: usize) -> &Tag {
        &self.tags[i]
    }

    pub fn tagged(&self) -> bool {
        self.tags.iter().any(|t| t.upos.is_some())
    }

    pub fn upos(&self, i: usize) -> Option<UPOS> {
        self.tags.get(i).and_then(|t| t.upos)
    }

    /// The word of a syntax token.
    pub fn word_of(&self, k: usize) -> Option<usize> {
        match self.syntax.get(k)?.kind {
            SyntaxKind::Word(w) => Some(w),
            _ => None,
        }
    }

    /// An "-ing" form that the tagger reads as a verb.
    pub fn gerund(&self, i: usize) -> bool {
        self.tag(i).is_verb() && is_ing_form(self.word(i))
    }

    /// A past participle that the tagger reads as a verb.
    pub fn participle(&self, i: usize) -> bool {
        self.tag(i).is(UPOS::VERB) && participle_form(self.word(i), self.tag(i))
    }

    /// The base form of a verb, as in a command or after a modal.
    pub fn base_verb(&self, i: usize) -> bool {
        let tag = self.tag(i);
        if !tag.is_verb() {
            return false;
        }
        let forms = tag.lexical.verb_forms;
        if forms.contains(VerbFormFlags::LEMMA) {
            return true;
        }
        let word = self.word(i);
        forms.is_empty()
            && !word.ends_with("ing")
            && !word.ends_with("ed")
            && (!word.ends_with('s') || word.ends_with("ss"))
    }

    /// A verb that can be the verb of a clause, and not a participle or an
    /// "-ing" form.
    pub fn finite(&self, i: usize) -> bool {
        let tag = self.tag(i);
        if !tag.is_verb() || is_ing_form(self.word(i)) {
            return false;
        }
        let forms = tag.lexical.verb_forms;
        forms.is_empty()
            || forms.intersects(
                VerbFormFlags::LEMMA
                    | VerbFormFlags::PAST
                    | VerbFormFlags::PRETERITE
                    | VerbFormFlags::THIRD_PERSON_SINGULAR,
            )
            || BE_FORMS.contains(self.word(i))
    }
}

/// A past participle form, as a word: an irregular participle, or a regular
/// form in "-ed".
pub fn is_participle(word: &str) -> bool {
    !word.contains('-')
        && (IRREGULAR_PARTICIPLES.contains_key(word) || (word.len() > 3 && word.ends_with("ed")))
}

fn participle_form(word: &str, tag: &Tag) -> bool {
    let forms = tag.lexical.verb_forms;
    if forms.is_empty() {
        return is_participle(word);
    }
    forms.intersects(VerbFormFlags::PAST_PARTICIPLE | VerbFormFlags::PAST)
}

/// An "-ing" form that is not a compound word.
pub fn is_ing_form(word: &str) -> bool {
    !word.contains('-') && word.len() > 4 && word.ends_with("ing")
}

/// A unit of the document: the blocks that the checks read together.
pub struct Doc<'a> {
    pub source: &'a str,
    /// The masked view: prose, and spaces for markup and code.
    pub masked: &'a str,
    /// The masked view, with code and math as letters.
    pub view: &'a str,
    pub blocks: &'a [Block],
    pub admonitions: &'a [Option<&'static str>],
    pub sentences: Vec<Sent>,
}

impl Doc<'_> {
    pub fn block(&self, s: &Sent) -> &Block {
        &self.blocks[s.sentence.block]
    }

    pub fn kind(&self, s: &Sent) -> BlockKind {
        self.block(s).kind
    }

    pub fn admonition(&self, s: &Sent) -> Option<&'static str> {
        self.admonitions[s.sentence.block]
    }

    /// The sentence is a step of a procedure.
    pub fn procedural(&self, s: &Sent) -> bool {
        self.block(s).ordered
    }

    pub fn note(&self, s: &Sent) -> bool {
        matches!(self.admonition(s), Some("note" | "notes"))
    }

    /// The word limit of a sentence (rules 5.1 and 6.3).
    pub fn limit(&self, s: &Sent, writing: WritingType) -> usize {
        let procedural = match writing {
            WritingType::Procedural => true,
            WritingType::Descriptive => false,
            WritingType::Auto => self.procedural(s) && !self.note(s),
        };
        if procedural { 20 } else { 25 }
    }

    /// The source text from word `first` to word `last` of a sentence, on one
    /// line.
    pub fn span(&self, s: &Sent, first: usize, last: usize) -> String {
        let words = s.words();
        let (start, end) = (words[first].start, words[last].end);
        if start > end {
            return words[first].text.clone();
        }
        self.source[start..end]
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The analysis text of a sentence.
    pub fn text(&self, s: &Sent) -> &str {
        &self.view[s.start()..s.end()]
    }

    /// Whether a quotation mark is directly before or after a range.
    pub fn quoted(&self, start: usize, end: usize) -> bool {
        let before = self.view[..start].chars().next_back();
        let after = self.view[end..].chars().next();
        before.is_some_and(|c| QUOTE_MARKS.contains(&c))
            || after.is_some_and(|c| QUOTE_MARKS.contains(&c))
    }

    /// Whether only spaces are between two words of a sentence, so that they
    /// make one construction.
    pub fn joined(&self, s: &Sent, first: usize, last: usize) -> bool {
        if last <= first {
            return false;
        }
        let words = s.words();
        (first..last).all(|k| {
            let between = &self.view[words[k].end..words[k + 1].start];
            !between
                .chars()
                .any(|c| c.is_ascii_alphanumeric() || QUOTE_MARKS.contains(&c))
        })
    }
}

/// Finds word sequences in the lower-case words of a sentence.
pub struct PhraseMatcher<'p> {
    by_first: HashMap<&'p str, Vec<(usize, &'p [String])>>,
}

impl<'p> PhraseMatcher<'p> {
    pub fn new(phrases: &'p [Vec<String>]) -> Self {
        let mut by_first: HashMap<&str, Vec<(usize, &[String])>> = HashMap::new();
        for (index, words) in phrases.iter().enumerate() {
            if let Some(first) = words.first() {
                by_first
                    .entry(first.as_str())
                    .or_default()
                    .push((index, words.as_slice()));
            }
        }
        Self { by_first }
    }

    /// Each (word index, phrase index) match, in that order.
    pub fn matches(&self, s: &Sent) -> Vec<(usize, usize)> {
        let words = s.words();
        let mut out = Vec::new();
        for i in 0..words.len() {
            let Some(candidates) = self.by_first.get(words[i].lower.as_str()) else {
                continue;
            };
            for &(phrase, phrase_words) in candidates {
                let end = i + phrase_words.len();
                if end <= words.len()
                    && words[i..end]
                        .iter()
                        .zip(phrase_words)
                        .all(|(w, p)| w.lower == *p)
                {
                    out.push((i, phrase));
                }
            }
        }
        out.sort_unstable();
        out
    }
}

/// Owned phrases for a [`PhraseMatcher`] from static word lists.
pub fn phrases<T>(table: &[(&[&str], T)]) -> Vec<Vec<String>> {
    table
        .iter()
        .map(|(words, _)| words.iter().map(|w| (*w).to_owned()).collect())
        .collect()
}

/// The checks, in the order of ste-cli.
pub fn run(doc: &Doc<'_>, settings: &Settings<'_>) -> Vec<Finding> {
    let checks: [fn(&Doc<'_>, &Settings<'_>) -> Vec<Finding>; 34] = [
        surface::sentence_length,
        surface::semicolons,
        surface::contractions,
        verbs::verbs,
        words::terms,
        words::spelling,
        words::nominalizations,
        words::latin_abbreviations,
        structure::paragraph_length,
        structure::note_instruction,
        structure::safety_instruction,
        structure::safety_word,
        structure::vertical_list,
        structure::condition_order,
        words::one_name,
        words::short_noun,
        syntax::imperative,
        syntax::noun_cluster,
        syntax::gerund,
        verb_forms::verb_tense,
        verb_forms::participle_use,
        grammar_words::technical_words,
        grammar_words::pos_spelling,
        grammar_words::action_nouns,
        grammar_words::separated_phrasal,
        procedures::step_instructions,
        procedures::safety_command,
        procedures::condition_clause_order,
        procedures::note_command,
        forms::part_of_speech,
        forms::word_forms,
        omissions::omitted_article,
        punctuation::compound_hyphen,
        meaning::approved_meaning,
    ];
    checks
        .iter()
        .flat_map(|check| check(doc, settings))
        .collect()
}
