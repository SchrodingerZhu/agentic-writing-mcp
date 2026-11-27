//! Parts of speech and lemmas of the words of a sentence.
//!
//! The tagger is the transformation-based (Brill) tagger of harper-brill,
//! run here with one change: each word may take only the parts of speech
//! that its dictionaries allow. The open word classes of a word (noun, proper
//! noun, verb, adjective, adverb) come from harper's curated lexicon and from
//! the STE dictionary, so the frequency tag and each transformation that
//! would give a word a class it cannot have are skipped. A word that neither
//! dictionary knows, such as the name of a tool, takes a guess from its
//! context and ending, and then the transformations.
//!
//! The model is harper-brill's own; this module reads it through its serde
//! form and applies its transformations with the same criteria as
//! harper-pos-utils (Apache-2.0).

use std::ops::Range;
use std::sync::{Arc, LazyLock};

use harper_brill::{FreqDict, UPOS};
use harper_core::spell::{Dictionary as _, FstDictionary};
use harper_core::{Degree, DictWordMetadata, IrregularNouns, IrregularVerbs, VerbFormFlags};
use serde::Deserialize;

use super::data::{IRREGULAR_PARTICIPLES, MODALS};
use super::document::Sentence;
use super::lexicon::Lexicon;

/// A set of parts of speech.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct PosSet(u32);

impl PosSet {
    pub fn with(self, pos: UPOS) -> Self {
        Self(self.0 | bit(pos))
    }

    pub fn has(self, pos: UPOS) -> bool {
        self.0 & bit(pos) != 0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}

fn bit(pos: UPOS) -> u32 {
    1 << (pos as u32)
}

/// The open word classes, which the dictionaries restrict.
const OPEN: [UPOS; 5] = [UPOS::NOUN, UPOS::PROPN, UPOS::VERB, UPOS::ADJ, UPOS::ADV];

/// What the lexicons tell of one word.
#[derive(Debug, Clone, Default)]
pub struct Lexical {
    /// The word is in harper's lexicon.
    pub known: bool,
    /// The open classes that harper's lexicon or the STE dictionary allow.
    pub open: PosSet,
    pub verb_forms: VerbFormFlags,
    pub plural_noun: bool,
    pub degree: Option<Degree>,
}

/// The grammar of one word of a sentence.
#[derive(Debug, Clone, Default)]
pub struct Tag {
    pub upos: Option<UPOS>,
    pub lemma: String,
    pub lexical: Lexical,
    /// The index of the word in [`Analysis::syntax`].
    pub syntax: usize,
}

impl Tag {
    pub fn is(&self, pos: UPOS) -> bool {
        self.upos == Some(pos)
    }

    pub fn is_noun(&self) -> bool {
        matches!(self.upos, Some(UPOS::NOUN | UPOS::PROPN))
    }

    pub fn is_verb(&self) -> bool {
        matches!(self.upos, Some(UPOS::VERB | UPOS::AUX))
    }
}

/// The kind of a token of the analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyntaxKind {
    /// A word; the value is its index in the words of the sentence.
    Word(usize),
    Punctuation(char),
    /// Inline code or math.
    Code,
}

/// One token of the analysis: a word, a mark of punctuation, or code.
#[derive(Debug, Clone)]
pub struct Syntax {
    pub start: usize,
    pub end: usize,
    pub kind: SyntaxKind,
    pub upos: Option<UPOS>,
}

/// The grammar of a sentence.
#[derive(Debug, Clone, Default)]
pub struct Analysis {
    /// The tags of the words, in the order of the words.
    pub tags: Vec<Tag>,
    /// The words, the marks, and the code of the sentence, in text order.
    pub syntax: Vec<Syntax>,
}

#[derive(Deserialize)]
struct Model {
    base: FreqDict,
    patches: Vec<Patch>,
}

#[derive(Deserialize)]
struct Patch {
    from: UPOS,
    to: UPOS,
    criteria: Criteria,
}

#[derive(Deserialize)]
enum Criteria {
    WordIsTaggedWith {
        relative: isize,
        is_tagged: UPOS,
    },
    AnyWordIsTaggedWith {
        max_relative: isize,
        is_tagged: UPOS,
    },
    SandwichTaggedWith {
        prev_word_tagged: UPOS,
        post_word_tagged: UPOS,
    },
    WordIs {
        relative: isize,
        word: String,
    },
    NounPhraseAt {},
    Combined {
        a: Box<Criteria>,
        b: Box<Criteria>,
    },
}

impl Criteria {
    fn fulfils(&self, words: &[&str], tags: &[Option<UPOS>], i: usize) -> bool {
        let tagged = |at: Option<usize>, pos: UPOS| {
            at.and_then(|at| tags.get(at).copied().flatten()) == Some(pos)
        };
        match self {
            Criteria::WordIsTaggedWith {
                relative,
                is_tagged,
            } => tagged(i.checked_add_signed(*relative), *is_tagged),
            Criteria::AnyWordIsTaggedWith {
                max_relative,
                is_tagged,
            } => {
                let Some(far) = i.checked_add_signed(*max_relative) else {
                    return false;
                };
                (far.min(i)..far.max(i)).any(|at| tagged(Some(at), *is_tagged))
            }
            Criteria::SandwichTaggedWith {
                prev_word_tagged,
                post_word_tagged,
            } => {
                i > 0
                    && tagged(Some(i - 1), *prev_word_tagged)
                    && tagged(Some(i + 1), *post_word_tagged)
            }
            Criteria::WordIs { relative, word } => i
                .checked_add_signed(*relative)
                .and_then(|at| words.get(at))
                .is_some_and(|w| {
                    w.chars()
                        .zip(word.chars())
                        .all(|(a, b)| a.eq_ignore_ascii_case(&b))
                }),
            // The tagger has no noun phrases; harper-brill trains no tagger
            // patch on them.
            Criteria::NounPhraseAt { .. } => false,
            Criteria::Combined { a, b } => a.fulfils(words, tags, i) && b.fulfils(words, tags, i),
        }
    }
}

static MODEL: LazyLock<Model> = LazyLock::new(|| {
    let value = serde_json::to_value(&*harper_brill::brill_tagger())
        .expect("the tagger model of harper-brill serializes");
    serde_json::from_value(value).expect("the tagger model of harper-brill has the known form")
});

/// The tagger and the lexicons it reads.
pub struct Tagger {
    harper: Arc<FstDictionary>,
}

impl Default for Tagger {
    fn default() -> Self {
        Self {
            harper: FstDictionary::curated(),
        }
    }
}

/// Words after which a sentence can start with an introductory phrase that
/// ends at a comma, before the command.
const INTRODUCERS: &[&str] = &[
    "if", "when", "unless", "before", "after", "once", "while", "until", "as", "in", "on", "at",
    "for", "during", "with", "without", "from", "to", "by", "because", "although", "where",
];

/// Adverbs that can come before a command, as in "Then open the valve".
/// Particles of phrasal verbs.
const PARTICLES: [&str; 9] = [
    "up", "down", "out", "off", "away", "back", "on", "in", "over",
];

const LEADING_ADVERBS: &[&str] = &[
    "then", "also", "again", "now", "first", "next", "finally", "always", "never",
];

impl Tagger {
    /// The grammar of a sentence. `view` is the analysis text of the
    /// document, `code` the inline code and math of the block, and words
    /// before `body` (an admonition label) are not tagged.
    pub fn analyze(
        &self,
        view: &str,
        sentence: &Sentence,
        code: &[Range<usize>],
        body: usize,
        lexicon: &Lexicon<'_>,
    ) -> Analysis {
        let syntax = syntax(view, sentence, code);
        let mut tags = vec![Tag::default(); sentence.words.len()];
        let mut tokens = Vec::new();
        let mut positions = Vec::new();
        for (k, token) in syntax.iter().enumerate() {
            if let SyntaxKind::Word(w) = token.kind {
                tags[w].syntax = k;
            }
            if token.start < body {
                continue;
            }
            let text = &view[token.start..token.end];
            let kind = match token.kind {
                SyntaxKind::Word(w) => {
                    tags[w].lexical = self.lexical(&sentence.words[w].text, lexicon);
                    TokenKind::Word(tags[w].lexical.clone())
                }
                SyntaxKind::Punctuation(_) => TokenKind::Punctuation,
                SyntaxKind::Code => TokenKind::Code,
            };
            tokens.push(Token {
                text,
                kind,
                clause_start: false,
            });
            positions.push(k);
        }
        mark_clause_starts(&mut tokens);
        let upos = self.tag(&tokens);
        let mut syntax = syntax;
        for (&k, pos) in positions.iter().zip(upos) {
            syntax[k].upos = pos;
            if let SyntaxKind::Word(w) = syntax[k].kind {
                let tag = &mut tags[w];
                tag.upos = pos;
                tag.lemma = self.lemma(&sentence.words[w].lower, pos, &tag.lexical, lexicon);
            }
        }
        Analysis { tags, syntax }
    }

    /// The lexical information of one word.
    pub fn lexical(&self, text: &str, lexicon: &Lexicon<'_>) -> Lexical {
        // The STE dictionary and the glossary list only some parts of speech
        // of a word, so they widen the classes of a word that harper knows,
        // but a word that harper does not know keeps all classes.
        let Some(meta) = self.harper.get_word_metadata_str(text) else {
            return Lexical::default();
        };
        let mut lexical = from_metadata(&meta);
        lexical.open = PosSet(lexical.open.0 | lexicon.open_classes(&text.to_lowercase()).0);
        lexical
    }

    /// Tags one sentence. `tokens` are its words, marks, and code in text
    /// order; `lexical` gives the information of each word.
    pub fn tag(&self, tokens: &[Token<'_>]) -> Vec<Option<UPOS>> {
        let words: Vec<&str> = tokens.iter().map(|t| t.text).collect();
        let mut tags: Vec<Option<UPOS>> = vec![None; tokens.len()];
        for i in 0..tokens.len() {
            tags[i] = match &tokens[i].kind {
                TokenKind::Punctuation => Some(UPOS::PUNCT),
                TokenKind::Code => Some(UPOS::PROPN),
                TokenKind::Word(word) => {
                    let base = MODEL
                        .base
                        .get(tokens[i].text)
                        .filter(|&pos| allowed(tokens, i, pos, word));
                    Some(base.unwrap_or_else(|| guess(tokens, &tags, i, word)))
                }
            };
        }
        for patch in &MODEL.patches {
            for i in 0..tokens.len() {
                let TokenKind::Word(word) = &tokens[i].kind else {
                    continue;
                };
                if tags[i] == Some(patch.from)
                    && allowed(tokens, i, patch.to, word)
                    && patch.criteria.fulfils(&words, &tags, i)
                {
                    tags[i] = Some(patch.to);
                }
            }
        }
        commands(tokens, &mut tags);
        articles(tokens, &mut tags);
        subject_verbs(tokens, &mut tags);
        names(tokens, &mut tags);
        tags
    }

    /// The lemma of a word with its part of speech.
    pub fn lemma(
        &self,
        lower: &str,
        pos: Option<UPOS>,
        lexical: &Lexical,
        lexicon: &Lexicon<'_>,
    ) -> String {
        match pos {
            Some(UPOS::VERB | UPOS::AUX) => self.verb_lemma(lower, lexical, lexicon),
            Some(UPOS::NOUN | UPOS::PROPN) => self.noun_lemma(lower, lexicon),
            Some(UPOS::ADJ) => self.adjective_lemma(lower, lexicon),
            _ => None,
        }
        .unwrap_or_else(|| lower.to_owned())
    }

    fn verb_lemma(&self, lower: &str, lexical: &Lexical, lexicon: &Lexicon<'_>) -> Option<String> {
        if let Some(head) = lexicon.headword_of_form(lower, crate::PartOfSpeech::Verb) {
            return Some(head.to_owned());
        }
        if let Some(lemma) = IRREGULAR_PARTICIPLES.get(lower) {
            return Some((*lemma).to_owned());
        }
        if let Some(lemma) = IrregularVerbs::curated().get_lemma_for_preterite(lower) {
            return Some(lemma.to_owned());
        }
        if lexical.verb_forms.contains(VerbFormFlags::LEMMA) {
            return Some(lower.to_owned());
        }
        let lemma = |meta: &DictWordMetadata| {
            meta.verb.is_some_and(|v| {
                v.verb_forms
                    .is_none_or(|f| f.contains(VerbFormFlags::LEMMA))
            })
        };
        self.stem(lower, &["ing", "ed", "es", "s"], lexicon, lemma)
    }

    fn noun_lemma(&self, lower: &str, lexicon: &Lexicon<'_>) -> Option<String> {
        if let Some(head) = lexicon.headword_of_form(lower, crate::PartOfSpeech::Noun) {
            return Some(head.to_owned());
        }
        if let Some(singular) = IrregularNouns::curated().get_singular_for_plural(lower) {
            return Some(singular.to_owned());
        }
        let chars: Vec<char> = lower.chars().collect();
        if let Some(singular) = harper_core::get_singulars(self.harper.as_ref(), &chars)
            .into_iter()
            .next()
        {
            return Some(singular.into_iter().collect());
        }
        self.stem(lower, &["es", "s"], lexicon, |_| false)
    }

    fn adjective_lemma(&self, lower: &str, lexicon: &Lexicon<'_>) -> Option<String> {
        if let Some(head) = lexicon.headword_of_form(lower, crate::PartOfSpeech::Adjective) {
            return Some(head.to_owned());
        }
        self.stem(
            lower,
            &["est", "er"],
            lexicon,
            DictWordMetadata::is_adjective,
        )
    }

    /// The first stem of a regular ending that harper's lexicon knows as a
    /// lemma, or that the STE dictionary has as a headword.
    fn stem(
        &self,
        word: &str,
        suffixes: &[&str],
        lexicon: &Lexicon<'_>,
        lemma: impl Fn(&DictWordMetadata) -> bool,
    ) -> Option<String> {
        stems(word, suffixes).into_iter().find(|stem| {
            self.harper
                .get_word_metadata_str(stem)
                .is_some_and(|meta| lemma(&meta))
                || lexicon.headword(stem).next().is_some()
        })
    }
}

/// The words, marks, and code of a sentence in text order.
fn syntax(view: &str, sentence: &Sentence, code: &[Range<usize>]) -> Vec<Syntax> {
    let (start, end) = (sentence.start, sentence.end);
    let mut out: Vec<Syntax> = Vec::new();
    for (w, word) in sentence.words.iter().enumerate() {
        out.push(Syntax {
            start: word.start,
            end: word.end,
            kind: SyntaxKind::Word(w),
            upos: None,
        });
    }
    for range in code {
        if range.start < end && range.end > start {
            out.push(Syntax {
                start: range.start.max(start),
                end: range.end.min(end),
                kind: SyntaxKind::Code,
                upos: None,
            });
        }
    }
    out.sort_by_key(|t| t.start);
    let mut marks = Vec::new();
    let mut covered = out.iter().map(|t| t.start..t.end).peekable();
    let mut pos = start;
    for (offset, c) in view[start..end].char_indices() {
        let at = start + offset;
        while covered.peek().is_some_and(|r| r.end <= at) {
            covered.next();
        }
        if at < pos || covered.peek().is_some_and(|r| r.start <= at) || c.is_whitespace() {
            continue;
        }
        pos = at + c.len_utf8();
        marks.push(Syntax {
            start: at,
            end: pos,
            kind: SyntaxKind::Punctuation(c),
            upos: None,
        });
    }
    out.extend(marks);
    out.sort_by_key(|t| t.start);
    out
}

/// Marks the words where a command can stand: the first word of the
/// sentence, the word after leading adverbs, and the first word after the
/// comma of an introductory clause.
fn mark_clause_starts(tokens: &mut [Token<'_>]) {
    let Some(first) = tokens
        .iter()
        .position(|t| matches!(t.kind, TokenKind::Word(_)))
    else {
        return;
    };
    let lower = tokens[first].text.to_lowercase();
    if INTRODUCERS.contains(&lower.as_str()) {
        if let Some(comma) = tokens.iter().position(|t| t.text == ",")
            && let Some(next) = tokens[comma..]
                .iter()
                .position(|t| matches!(t.kind, TokenKind::Word(_)))
        {
            tokens[comma + next].clause_start = true;
        }
        return;
    }
    let mut at = first;
    tokens[at].clause_start = true;
    while LEADING_ADVERBS.contains(&tokens[at].text.to_lowercase().as_str())
        || tokens[at].text.to_lowercase().ends_with("ly")
    {
        if !tokens
            .get(at + 1)
            .is_some_and(|t| matches!(t.kind, TokenKind::Word(_)))
        {
            break;
        }
        at += 1;
        tokens[at].clause_start = true;
    }
}

/// The kind of a token for the tagger.
pub enum TokenKind {
    Word(Lexical),
    Punctuation,
    Code,
}

/// A token of the tagger input.
pub struct Token<'a> {
    pub text: &'a str,
    pub kind: TokenKind,
    /// The token starts the sentence or the clause after an introductory
    /// clause, where a command verb can stand.
    pub clause_start: bool,
}

fn from_metadata(meta: &DictWordMetadata) -> Lexical {
    let mut open = PosSet::default();
    if meta.is_noun() {
        open = open.with(UPOS::NOUN);
    }
    if meta.is_proper_noun() {
        open = open.with(UPOS::PROPN);
    }
    if meta.is_verb() {
        open = open.with(UPOS::VERB);
    }
    if meta.is_adjective() {
        open = open.with(UPOS::ADJ);
    }
    if meta.is_adverb() {
        open = open.with(UPOS::ADV);
    }
    let verb_forms = meta.verb.and_then(|v| v.verb_forms).unwrap_or_default();
    // A participle and an "-ing" form can modify a noun, and an "-ing" form
    // can be a noun.
    if verb_forms.intersects(
        VerbFormFlags::PAST | VerbFormFlags::PAST_PARTICIPLE | VerbFormFlags::PROGRESSIVE,
    ) {
        open = open.with(UPOS::ADJ);
    }
    if verb_forms.contains(VerbFormFlags::PROGRESSIVE) {
        open = open.with(UPOS::NOUN);
    }
    Lexical {
        known: true,
        open,
        verb_forms,
        plural_noun: meta.is_plural_noun() && !meta.is_singular_noun(),
        degree: meta.adjective.and_then(|a| a.degree),
    }
}

fn is_capitalized(text: &str) -> bool {
    text.chars().next().is_some_and(char::is_uppercase)
}

/// Whether the word may take an open class. Closed classes are not
/// restricted: the lexicon does not tell a preposition from a particle.
fn allowed(tokens: &[Token<'_>], i: usize, pos: UPOS, word: &Lexical) -> bool {
    if !OPEN.contains(&pos) || word.open.is_empty() {
        return true;
    }
    if word.open.has(pos) {
        return true;
    }
    // A capital letter after the first word marks a name.
    pos == UPOS::PROPN && is_capitalized(tokens[i].text) && i > 0
}

fn word_at<'a>(tokens: &'a [Token<'_>], i: usize) -> Option<&'a Lexical> {
    match &tokens.get(i)?.kind {
        TokenKind::Word(word) => Some(word),
        _ => None,
    }
}

/// A part of speech for a word whose frequency tag is unknown or not
/// allowed, from the tag before it, the word after it, and its ending.
fn guess(tokens: &[Token<'_>], tags: &[Option<UPOS>], i: usize, word: &Lexical) -> UPOS {
    let text = tokens[i].text;
    let lower = text.to_lowercase();
    let can = |pos: UPOS| allowed(tokens, i, pos, word);
    let prev = i.checked_sub(1).and_then(|p| tags[p]);
    let prev_text = i.checked_sub(1).map(|p| tokens[p].text.to_lowercase());
    let next = word_at(tokens, i + 1);
    let next_text = tokens.get(i + 1).map(|t| t.text.to_lowercase());
    let next_starts_object = next_text.as_deref().is_some_and(|w| {
        matches!(
            w,
            "the"
                | "a"
                | "an"
                | "this"
                | "these"
                | "those"
                | "that"
                | "each"
                | "all"
                | "your"
                | "its"
                | "their"
                | "it"
                | "them"
        )
    });
    let next_is_noun = next.is_some_and(|n| n.open.has(UPOS::NOUN) || !n.known);

    if text
        .chars()
        .all(|c| c.is_ascii_digit() || c == '.' || c == ',')
    {
        return UPOS::NUM;
    }
    if MODALS.contains(lower.as_str()) {
        return UPOS::AUX;
    }
    if can(UPOS::PROPN) && i > 0 && is_capitalized(text) && !word.known {
        return UPOS::PROPN;
    }
    let after_modifier = matches!(prev, Some(UPOS::DET | UPOS::ADJ | UPOS::NUM))
        || prev_text.as_deref().is_some_and(|w| {
            w.ends_with("'s")
                || matches!(w, "my" | "your" | "its" | "our" | "their" | "his" | "her")
        });
    let after_verb_helper = prev_text
        .as_deref()
        .is_some_and(|w| MODALS.contains(w) || matches!(w, "to" | "do" | "does" | "did" | "not"));
    let after_subject = matches!(prev, Some(UPOS::NOUN | UPOS::PROPN | UPOS::PRON));
    let candidates: &[(bool, UPOS)] = &[
        (after_verb_helper && !after_modifier, UPOS::VERB),
        (tokens[i].clause_start && next_starts_object, UPOS::VERB),
        (
            after_subject
                && (next_starts_object || matches!(tags.get(i + 1), Some(Some(UPOS::DET)))),
            UPOS::VERB,
        ),
        (
            after_modifier && next_is_noun && lower.ends_with("est"),
            UPOS::ADJ,
        ),
        (
            after_modifier && next_is_noun && !lower.ends_with('s') && word.open.has(UPOS::ADJ),
            UPOS::ADJ,
        ),
        (after_modifier, UPOS::NOUN),
        (lower.ends_with("ly"), UPOS::ADV),
        (lower.ends_with("ing") || lower.ends_with("ed"), UPOS::VERB),
        (true, UPOS::NOUN),
        (true, UPOS::VERB),
        (true, UPOS::ADJ),
        (true, UPOS::ADV),
        (true, UPOS::PROPN),
    ];
    candidates
        .iter()
        .find(|&&(when, pos)| when && can(pos))
        .map_or(UPOS::NOUN, |&(_, pos)| pos)
}

/// Retags a word that can be a verb as a command verb where a command
/// stands: at the start of a clause, before its object. The tagger often
/// reads such a word as a noun, a name, or an adjective.
fn commands(tokens: &[Token<'_>], tags: &mut [Option<UPOS>]) {
    for i in 0..tokens.len() {
        let TokenKind::Word(word) = &tokens[i].kind else {
            continue;
        };
        if !tokens[i].clause_start
            || tags[i] == Some(UPOS::VERB)
            || !allowed(tokens, i, UPOS::VERB, word)
        {
            continue;
        }
        let base = !word.known
            || word.verb_forms.contains(VerbFormFlags::LEMMA)
            || word.verb_forms.is_empty();
        let next = tokens.get(i + 1).map(|t| t.text.to_lowercase());
        let object = match tags.get(i + 1).copied().flatten() {
            Some(UPOS::DET | UPOS::NUM) => true,
            Some(UPOS::PRON) => next
                .as_deref()
                .is_some_and(|w| matches!(w, "it" | "them" | "your" | "its" | "their")),
            _ => false,
        };
        // A particle that ends the verb phrase, as in "Log in to the server".
        let particle = next.as_deref().is_some_and(|w| PARTICLES.contains(&w))
            && tags
                .get(i + 2)
                .copied()
                .flatten()
                .is_none_or(|pos| matches!(pos, UPOS::ADP | UPOS::PUNCT));
        if base && (object || particle) {
            tags[i] = Some(UPOS::VERB);
        }
    }
}

/// Retags a verb directly after an article, where a verb cannot stand: as a
/// noun, or as an adjective before a noun.
fn articles(tokens: &[Token<'_>], tags: &mut [Option<UPOS>]) {
    for i in 1..tokens.len() {
        let article = matches!(
            tokens[i - 1].text.to_lowercase().as_str(),
            "a" | "an" | "the"
        );
        if article && tags[i] == Some(UPOS::VERB) && matches!(tokens[i].kind, TokenKind::Word(_)) {
            let before_noun = matches!(
                tags.get(i + 1).copied().flatten(),
                Some(UPOS::NOUN | UPOS::PROPN)
            );
            tags[i] = Some(if before_noun { UPOS::ADJ } else { UPOS::NOUN });
        }
    }
}

/// Retags the verb of a clause that the tagger reads as the last noun of its
/// subject, as "decreases" in "the wind speed decreases to zero": a word in
/// "-s" that can be a verb, after a noun and before no noun, in a clause
/// that has no other verb.
fn subject_verbs(tokens: &[Token<'_>], tags: &mut [Option<UPOS>]) {
    let clauses: Vec<(usize, usize)> = {
        let mut out = Vec::new();
        let mut start = 0;
        for (i, token) in tokens.iter().enumerate() {
            if matches!(token.text, "," | ";" | ":") {
                out.push((start, i));
                start = i + 1;
            }
        }
        out.push((start, tokens.len()));
        out
    };
    for (start, end) in clauses {
        if tags[start..end]
            .iter()
            .any(|t| matches!(t, Some(UPOS::VERB | UPOS::AUX)))
        {
            continue;
        }
        for i in start.max(1)..end {
            let TokenKind::Word(word) = &tokens[i].kind else {
                continue;
            };
            let after_noun = matches!(tags[i - 1], Some(UPOS::NOUN | UPOS::PROPN));
            let before_noun = matches!(
                tags.get(i + 1).copied().flatten(),
                Some(UPOS::NOUN | UPOS::PROPN | UPOS::ADJ | UPOS::DET)
            );
            if tags[i] == Some(UPOS::NOUN)
                && after_noun
                && !before_noun
                && word
                    .verb_forms
                    .contains(VerbFormFlags::THIRD_PERSON_SINGULAR)
                && allowed(tokens, i, UPOS::VERB, word)
            {
                tags[i] = Some(UPOS::VERB);
                break;
            }
        }
    }
}

/// Tags a run of two or more capitalized nouns and adjectives as a name, as
/// in "Amazon Web Services".
fn names(tokens: &[Token<'_>], tags: &mut [Option<UPOS>]) {
    let member = |i: usize, tags: &[Option<UPOS>]| {
        matches!(tokens[i].kind, TokenKind::Word(_))
            && is_capitalized(tokens[i].text)
            && matches!(tags[i], Some(UPOS::NOUN | UPOS::PROPN | UPOS::ADJ))
    };
    let mut i = 0;
    while i < tokens.len() {
        let mut j = i;
        while j < tokens.len() && member(j, tags) {
            j += 1;
        }
        if j - i >= 2 {
            tags[i..j].fill(Some(UPOS::PROPN));
        }
        i = j.max(i + 1);
    }
}

/// Candidate stems of a word with a regular ending, as "klap" and "klape"
/// for "klapped".
pub fn stems(word: &str, suffixes: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for suffix in suffixes {
        let Some(stem) = word.strip_suffix(suffix) else {
            continue;
        };
        if stem.chars().count() < 2 {
            continue;
        }
        let mut push = |candidate: String| {
            if !out.contains(&candidate) {
                out.push(candidate);
            }
        };
        push(stem.to_owned());
        push(format!("{stem}e"));
        if let Some(head) = stem.strip_suffix('i') {
            push(format!("{head}y"));
        }
        let bytes = stem.as_bytes();
        if bytes.len() > 2
            && bytes[bytes.len() - 1] == bytes[bytes.len() - 2]
            && !b"aeiou".contains(&bytes[bytes.len() - 1])
        {
            push(stem[..stem.len() - 1].to_owned());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stems_of_regular_forms() {
        assert_eq!(stems("klapped", &["ed"]), ["klapp", "klappe", "klap"]);
        assert_eq!(stems("flimbier", &["er"]), ["flimbi", "flimbie", "flimby"]);
        assert_eq!(stems("carries", &["es"]), ["carri", "carrie", "carry"]);
    }

    #[test]
    fn the_model_loads() {
        assert!(!MODEL.patches.is_empty());
        assert_eq!(MODEL.base.get("the"), Some(UPOS::DET));
    }
}
