//! Phrase markers: words and phrases that machine-generated text overuses.
//!
//! The word, bigram and trigram lists come from slop-forensics by Sam Paech
//! (<https://github.com/sam-paech/slop-forensics>, MIT license; the license
//! text is in `data/slop-forensics/LICENSE`). The lists were built from text
//! that was lowercased, split into runs of ASCII letters and apostrophes, and
//! stripped of stop words, so the n-grams skip words such as "a" ("took deep
//! breath"). Matching repeats that preprocessing and maps every hit back to the
//! original bytes.
//!
//! The "not X but Y" patterns cover the contrast framing that machine text
//! uses to sound insightful ("not just a tool, but a partner").

use std::collections::HashSet;
use std::ops::Range;
use std::sync::LazyLock;

use awm_core::report::MarkerHit;
use regex::Regex;
use unicode_segmentation::UnicodeSegmentation;

use crate::text::LineIndex;

/// Where a marker pattern comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum MarkerList {
    Words,
    Bigrams,
    Trigrams,
    Contrast,
}

impl MarkerList {
    /// The list name shown to users.
    fn name(self) -> &'static str {
        match self {
            Self::Words => "slop-forensics words",
            Self::Bigrams => "slop-forensics bigrams",
            Self::Trigrams => "slop-forensics trigrams",
            Self::Contrast => "not X but Y",
        }
    }
}

/// One marker found in a text.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Marker {
    /// Bytes of the text that matched.
    range: Range<usize>,
    /// The list entry or pattern that matched.
    pattern: String,
    list: MarkerList,
}

/// The marker lists, ready for matching.
#[derive(Debug, Clone)]
pub struct MarkerSet {
    words: HashSet<String>,
    bigrams: HashSet<String>,
    trigrams: HashSet<String>,
    stop_words: HashSet<String>,
    contrast: Vec<(Regex, &'static str)>,
}

static BUNDLED: LazyLock<MarkerSet> = LazyLock::new(|| {
    MarkerSet::from_lists(
        include_str!("../data/slop-forensics/slop_list.json"),
        include_str!("../data/slop-forensics/slop_list_bigrams.json"),
        include_str!("../data/slop-forensics/slop_list_trigrams.json"),
        include_str!("../data/stopwords-en.txt"),
    )
    .expect("bundled marker lists are valid")
});

/// "not X but Y" patterns and their names. `X` spans at most a few words
/// without sentence or clause punctuation; `Y` may start a new sentence
/// ("It isn't magic. It's engineering.").
const CONTRAST_PATTERNS: [(&str, &str); 4] = [
    (
        r"(?i)\bnot\s+(?:just|only|merely|simply)\s+[^.!?;:]{1,80}?,?\s+but\s+(?:also\s+)?\w+",
        "not just X but Y",
    ),
    (
        r"(?i)\bnot\s+[^.!?;:,]{1,60}?(?:,\s*|\s+)but\s+rather\s+\w+|\bnot\s+[^.!?;:,]{1,60}?,\s*but\s+\w+",
        "not X, but Y",
    ),
    (
        r"(?i)\b(?:it|this|that|they|he|she)(?:['’]s|\s+is|\s+was|['’]re|\s+are)\s+not\s+[^.!?;:]{1,60}?\s*(?:[,;.—–]|\s-)\s*(?:it|this|that|they|he|she)(?:['’]s|\s+is|\s+was|['’]re|\s+are)\s+\w+",
        "it's not X, it's Y",
    ),
    (
        r"(?i)\b(?:it|this|that|they|he|she)\s+(?:isn['’]t|wasn['’]t|aren['’]t|is\s+not|was\s+not|are\s+not)\s+[^.!?;:]{1,60}?\s*(?:[,;.—–]|\s-)\s*(?:it|this|that|they|he|she)(?:['’]s|\s+is|\s+was|['’]re|\s+are)\s+\w+",
        "it isn't X, it's Y",
    ),
];

#[derive(Debug, thiserror::Error)]
pub enum MarkerListError {
    #[error("invalid marker list: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid contrast pattern: {0}")]
    Pattern(#[from] regex::Error),
}

impl MarkerSet {
    /// The lists bundled with this crate.
    pub fn bundled() -> &'static MarkerSet {
        &BUNDLED
    }

    /// Builds a set from lists in the slop-forensics JSON format (an array of
    /// one-element arrays) and a stop-word file with one word per line and `#`
    /// comments.
    pub fn from_lists(
        words: &str,
        bigrams: &str,
        trigrams: &str,
        stop_words: &str,
    ) -> Result<Self, MarkerListError> {
        let contrast = CONTRAST_PATTERNS
            .iter()
            .map(|&(pattern, name)| Ok((Regex::new(pattern)?, name)))
            .collect::<Result<_, regex::Error>>()?;
        Ok(Self {
            words: parse_list(words)?,
            bigrams: parse_list(bigrams)?,
            trigrams: parse_list(trigrams)?,
            stop_words: stop_words
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .map(str::to_owned)
                .collect(),
            contrast,
        })
    }

    /// Every marker in `text`, in text order. A list hit inside a longer list
    /// hit is left out, so "took a deep breath" counts once as a trigram and
    /// not again as the bigram "deep breath".
    pub fn find(&self, text: &str) -> Vec<MarkerHit> {
        let index = LineIndex::new(text);
        self.find_ranges(text)
            .into_iter()
            .map(|m| MarkerHit {
                span: index.span(m.range),
                marker: m.pattern,
                list: m.list.name().to_owned(),
            })
            .collect()
    }

    fn find_ranges(&self, text: &str) -> Vec<Marker> {
        let mut found = self.find_list_hits(text);
        // The patterns go from specific to general; a phrase counts once.
        let mut contrast: Vec<Marker> = Vec::new();
        for (regex, name) in &self.contrast {
            for m in regex.find_iter(text) {
                let range = m.range();
                if contrast
                    .iter()
                    .all(|c| c.range.end <= range.start || range.end <= c.range.start)
                {
                    contrast.push(Marker {
                        range,
                        pattern: (*name).to_owned(),
                        list: MarkerList::Contrast,
                    });
                }
            }
        }
        found.extend(contrast);
        found.sort_by_key(|m| (m.range.start, m.list == MarkerList::Contrast));
        found
    }

    fn find_list_hits(&self, text: &str) -> Vec<Marker> {
        let content: Vec<Word> = words(text)
            .filter(|w| !self.stop_words.contains(&w.normalized))
            .collect();

        // Longest n-grams first, so shorter hits inside them can be skipped.
        let mut hits = Vec::new();
        let mut covered = vec![false; content.len()];
        for (n, list, kind) in [
            (3, &self.trigrams, MarkerList::Trigrams),
            (2, &self.bigrams, MarkerList::Bigrams),
            (1, &self.words, MarkerList::Words),
        ] {
            for (start, gram) in content.windows(n).enumerate() {
                if covered[start..start + n].iter().all(|&c| c) {
                    continue;
                }
                if gram
                    .windows(2)
                    .any(|pair| crosses_sentence_end(&text[pair[0].range.end..pair[1].range.start]))
                {
                    continue;
                }
                let key = gram
                    .iter()
                    .map(|w| w.normalized.as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                if list.contains(&key) {
                    covered[start..start + n].fill(true);
                    hits.push(Marker {
                        range: gram[0].range.start..gram[n - 1].range.end,
                        pattern: key,
                        list: kind,
                    });
                }
            }
        }
        hits
    }
}

/// Number of words in `text`, by Unicode word boundaries.
pub fn word_count(text: &str) -> usize {
    text.unicode_words().count()
}

fn parse_list(json: &str) -> Result<HashSet<String>, serde_json::Error> {
    let entries: Vec<Vec<String>> = serde_json::from_str(json)?;
    Ok(entries
        .into_iter()
        .filter_map(|entry| entry.into_iter().next())
        .map(|entry| entry.to_lowercase())
        .collect())
}

struct Word {
    range: Range<usize>,
    normalized: String,
}

/// Characters that slop-forensics turns into an ASCII apostrophe.
fn is_apostrophe(c: char) -> bool {
    matches!(
        c,
        '\'' | '\u{2018}'
            | '\u{2019}'
            | '\u{201B}'
            | '\u{201A}'
            | '\u{2032}'
            | '\u{02BC}'
            | '\u{FF07}'
            | '`'
    )
}

/// Runs of ASCII letters and apostrophes, without leading and trailing
/// apostrophes, lowercased and with ASCII apostrophes.
fn words(text: &str) -> impl Iterator<Item = Word> + '_ {
    let is_word_char = |c: char| c.is_ascii_alphabetic() || is_apostrophe(c);
    let mut chars = text.char_indices().peekable();
    std::iter::from_fn(move || {
        loop {
            while chars.next_if(|&(_, c)| !is_word_char(c)).is_some() {}
            let &(start, _) = chars.peek()?;
            let mut end = start;
            while let Some((i, c)) = chars.next_if(|&(_, c)| is_word_char(c)) {
                end = i + c.len_utf8();
            }
            let run = &text[start..end];
            let word = run.trim_matches(is_apostrophe);
            if word.is_empty() {
                continue;
            }
            let offset = start + run.len() - run.trim_start_matches(is_apostrophe).len();
            let normalized = word
                .chars()
                .map(|c| {
                    if is_apostrophe(c) {
                        '\''
                    } else {
                        c.to_ascii_lowercase()
                    }
                })
                .collect();
            return Some(Word {
                range: offset..offset + word.len(),
                normalized,
            });
        }
    })
}

/// Whether the gap between two words ends a sentence or paragraph.
fn crosses_sentence_end(gap: &str) -> bool {
    gap.contains(['.', '!', '?', ';', ':']) || gap.contains("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<(&str, String, MarkerList)> {
        MarkerSet::bundled()
            .find_ranges(text)
            .into_iter()
            .map(|m| (&text[m.range], m.pattern, m.list))
            .collect()
    }

    #[test]
    fn words_follow_upstream_tokenization() {
        let text = "'Don't' stop—it’s 3 o'clock, café.";
        let words: Vec<_> = words(text)
            .map(|w| (&text[w.range.clone()], w.normalized))
            .collect();
        assert_eq!(
            words,
            [
                ("Don't", "don't".to_owned()),
                ("stop", "stop".to_owned()),
                ("it’s", "it's".to_owned()),
                ("o'clock", "o'clock".to_owned()),
                ("caf", "caf".to_owned()),
            ]
        );
        assert_eq!(word_count(text), 6);
    }

    #[test]
    fn ngrams_skip_stop_words_and_prefer_longer_hits() {
        assert_eq!(
            found("She took a deep breath."),
            [(
                "took a deep breath",
                "took deep breath".to_owned(),
                MarkerList::Trigrams
            )]
        );
        assert_eq!(
            found("A rich Tapestry."),
            [("Tapestry", "tapestry".to_owned(), MarkerList::Words)]
        );
    }

    #[test]
    fn ngrams_stop_at_sentence_ends() {
        assert!(
            found("He took it. Deep breath, then.")
                .iter()
                .all(|h| h.2 != MarkerList::Trigrams)
        );
    }

    #[test]
    fn contrast_patterns() {
        let cases = [
            (
                "This is not just a tool, but a partner.",
                "not just X but Y",
            ),
            ("It is not a bug, but a feature.", "not X, but Y"),
            ("It's not a phase; it's a movement.", "it's not X, it's Y"),
            ("It isn't magic. It's engineering.", "it isn't X, it's Y"),
        ];
        for (text, name) in cases {
            let contrast: Vec<_> = found(text)
                .into_iter()
                .filter(|h| h.2 == MarkerList::Contrast)
                .map(|h| h.1)
                .collect();
            assert_eq!(contrast, [name], "{text}");
        }
        assert!(
            found("I could not go but I tried.")
                .iter()
                .all(|h| h.2 != MarkerList::Contrast)
        );
    }
}
