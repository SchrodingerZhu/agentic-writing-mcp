//! The prose of a document: blocks, sentences, and words.
//!
//! A front end (Markdown, LaTeX, plain text) reduces the source to a masked
//! view of the same byte length: each byte that is not prose becomes a space,
//! and line breaks stay. Thus an offset in the view is the same offset in the
//! source, and every issue points at the original text. Inline code and
//! inline math are not prose, but they hold a place in the sentence; the
//! front end records them, and the analysis text fills them with letters.

use std::collections::HashMap;
use std::ops::Range;

use super::data::{ABBREVIATIONS, ADMONITIONS, UNITS};

/// Where a block of prose comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BlockKind {
    Paragraph,
    Heading,
    ListItem,
    TableCell,
}

/// A run of prose that a sentence cannot cross, such as a paragraph or the
/// text of a list item.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Block {
    /// Bytes from the first to the last prose byte.
    pub range: Range<usize>,
    pub kind: BlockKind,
    /// The block is in a numbered list, which makes it a step of a procedure.
    pub ordered: bool,
    /// The block is in a block quote.
    pub quoted: bool,
    /// Inline code and math in the block.
    pub code: Vec<Range<usize>>,
    /// Markup that is not prose, such as code, comes before the first word.
    pub lead: bool,
}

/// The masked view of a source and its blocks, as a front end gives them.
#[derive(Debug, Clone)]
pub struct Prose {
    pub masked: String,
    pub blocks: Vec<Block>,
}

impl Prose {
    /// A view in which nothing is prose yet: spaces, with the line breaks of
    /// `source`.
    pub fn blank(source: &str) -> String {
        source
            .bytes()
            .map(|b| {
                if b == b'\n' || b == b'\r' {
                    b as char
                } else {
                    ' '
                }
            })
            .collect()
    }
}

/// Copies `source[range]` into the masked view.
pub fn reveal(masked: &mut String, source: &str, range: Range<usize>) {
    if range.is_empty() {
        return;
    }
    // Both strings have the same length, the range lies on character
    // boundaries of the source, and the view holds only ASCII outside the
    // revealed ranges, so the result is valid UTF-8.
    masked.replace_range(range.clone(), &source[range]);
}

/// Where [`substitute`] puts a shorter text in its range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// Writes `text` into the masked view in place of `range`, for markup whose
/// prose differs from its source, such as an escape or an entity. The text
/// must not be longer than the range; the rest of the range is spaces.
pub fn substitute(masked: &mut String, range: Range<usize>, text: &str, side: Side) {
    if text.len() > range.len() || range.is_empty() {
        return;
    }
    let pad = " ".repeat(range.len() - text.len());
    let replacement = match side {
        Side::Left => format!("{text}{pad}"),
        Side::Right => format!("{pad}{text}"),
    };
    masked.replace_range(range, &replacement);
}

/// One word of a sentence.
#[derive(Debug, Clone)]
pub struct Token {
    pub text: String,
    pub lower: String,
    pub start: usize,
    pub end: usize,
}

/// The admonition label of a block, such as "note" for "**NOTE:** ...".
pub fn admonition(text: &str) -> Option<&'static str> {
    let trimmed = text.trim_start_matches([' ', '\t', '*', '_', '>', ':', '!', '-', '[']);
    let len = trimmed.bytes().take_while(u8::is_ascii_alphabetic).count();
    if len == 0 {
        return None;
    }
    let word = trimmed[..len].to_ascii_lowercase();
    let rest = trimmed[len..].trim_start_matches([' ', '\t']);
    let label = ADMONITIONS.get(word.as_str())?;
    (rest.is_empty() || rest.starts_with([':', ']', '*', '!'])).then_some(*label)
}

const JOIN: [char; 6] = ['\'', '\u{2019}', '\u{2bc}', '-', '.', '_'];

fn is_word(c: char) -> bool {
    c.is_alphanumeric()
}

fn char_at(text: &str, pos: usize) -> Option<char> {
    text.get(pos..).and_then(|rest| rest.chars().next())
}

/// The end of a word that starts at `pos`: letters and digits, joined by
/// apostrophes, hyphens, periods, and underscores between them.
fn word_end(text: &str, pos: usize, end: usize) -> usize {
    let mut at = pos;
    let mut chars = text[pos..end].char_indices().peekable();
    while let Some((offset, c)) = chars.next() {
        let joins = JOIN.contains(&c) && chars.peek().is_some_and(|&(_, next)| is_word(next));
        if !is_word(c) && !joins {
            break;
        }
        at = pos + offset + c.len_utf8();
    }
    at
}

/// The words of `text[start..end]`.
pub fn tokenize(text: &str, start: usize, end: usize) -> Vec<Token> {
    let mut out = Vec::new();
    let mut pos = start;
    while pos < end {
        let Some(c) = char_at(text, pos) else { break };
        if !is_word(c) {
            pos += c.len_utf8();
            continue;
        }
        let stop = word_end(text, pos, end);
        let word = &text[pos..stop];
        out.push(Token {
            text: word.to_owned(),
            lower: word.replace(['\u{2019}', '\u{2bc}'], "'").to_lowercase(),
            start: pos,
            end: stop,
        });
        pos = stop;
    }
    out
}

fn parenthesis_end(text: &str, pos: usize, end: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (offset, b) in text.as_bytes()[pos..end].iter().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(pos + offset + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// The end of a group that counts as one word: text in parentheses or in
/// quotation marks (rules 8.5 and 8.6).
fn group_end(text: &str, pos: usize, end: usize) -> Option<usize> {
    match char_at(text, pos)? {
        '(' => parenthesis_end(text, pos, end),
        '"' => text[pos + 1..end].find('"').map(|at| pos + 1 + at + 1),
        '\u{201c}' => text[pos + 3..end]
            .find('\u{201d}')
            .map(|at| pos + 3 + at + 3),
        _ => None,
    }
}

/// The end of a quantity: a number and the unit after it count as one word.
fn quantity_end(text: &str, start: usize, stop: usize, end: usize) -> usize {
    let number = &text[start..stop];
    if !number
        .bytes()
        .all(|b| b.is_ascii_digit() || b == b'.' || b == b',')
    {
        return stop;
    }
    let next = stop + text[stop..end].len() - text[stop..end].trim_start().len();
    if next == stop || next >= end {
        return stop;
    }
    let unit_end = word_end(text, next, end);
    if unit_end > next && UNITS.contains(text[next..unit_end].to_lowercase().as_str()) {
        unit_end
    } else {
        stop
    }
}

/// Counts the words of `text[start..end]` by the counting rules: a quantity,
/// a quotation, and text in parentheses count as one word, and so does a
/// name in `names` (start to end).
pub fn count_words(text: &str, start: usize, end: usize, names: &HashMap<usize, usize>) -> usize {
    let mut count = 0;
    let mut pos = start;
    while pos < end {
        let Some(c) = char_at(text, pos) else { break };
        if let Some(&name_end) = names.get(&pos)
            && name_end > pos
        {
            count += 1;
            pos = name_end;
            continue;
        }
        if matches!(c, '(' | '"' | '\u{201c}') {
            match group_end(text, pos, end) {
                Some(group) => {
                    count += 1;
                    pos = group;
                }
                None => pos += c.len_utf8(),
            }
            continue;
        }
        if !is_word(c) {
            pos += c.len_utf8();
            continue;
        }
        let stop = word_end(text, pos, end);
        count += 1;
        pos = quantity_end(text, pos, stop, end);
    }
    count
}

/// A sentence of a block, with offsets into the source.
#[derive(Debug, Clone)]
pub struct Sentence {
    pub start: usize,
    pub end: usize,
    pub words: Vec<Token>,
    /// The word count by the counting rules, without names of many words.
    pub count: usize,
    pub block: usize,
    pub first: bool,
    pub last: bool,
}

/// Whether a period at `pos` ends a sentence, and is not the period of an
/// abbreviation or an initial.
fn ends_sentence(masked: &str, pos: usize) -> bool {
    let after = masked[pos + 1..].trim_start_matches([' ', '\t']);
    if after.chars().next().is_some_and(char::is_lowercase) {
        return false;
    }
    let bytes = masked.as_bytes();
    let mut start = pos;
    while start > 0
        && (bytes[start - 1].is_ascii_alphanumeric() || matches!(bytes[start - 1], b'.' | b'_'))
    {
        start -= 1;
    }
    let word = masked[start..pos].to_ascii_lowercase();
    if word.len() == 1 && word.as_bytes()[0].is_ascii_lowercase() {
        return false;
    }
    !ABBREVIATIONS.contains(word.as_str())
}

const CLOSING: &[u8] = b"*_)]\"'`";

/// Splits the blocks of a document into sentences.
pub struct Splitter<'a> {
    pub masked: &'a str,
    pub blocks: &'a [Block],
    /// The admonition label of each block.
    pub admonitions: &'a [Option<&'static str>],
}

impl Splitter<'_> {
    pub fn sentences(&self) -> Vec<Sentence> {
        let mut out = Vec::new();
        for (index, block) in self.blocks.iter().enumerate() {
            let first = out.len();
            self.split_block(index, block, &mut out);
            if let Some(sentence) = out.get_mut(first) {
                sentence.first = true;
            }
            if out.len() > first
                && let Some(sentence) = out.last_mut()
            {
                sentence.last = true;
            }
        }
        out
    }

    fn split_block(&self, index: usize, block: &Block, out: &mut Vec<Sentence>) {
        let masked = self.masked;
        let bytes = masked.as_bytes();
        let Range { start, end } = block.range.clone();
        let list = block.kind == BlockKind::ListItem;
        let mut segment = start;
        let mut pos = start;
        while pos < end {
            let b = bytes[pos];
            let colon = b == b':' && list;
            if !colon && !matches!(b, b'.' | b'!' | b'?') {
                pos += 1;
                continue;
            }
            let mut stop = pos + 1;
            if !colon {
                while stop < end && matches!(bytes[stop], b'.' | b'!' | b'?') {
                    stop += 1;
                }
            }
            let punctuation_end = stop;
            while stop < end && CLOSING.contains(&bytes[stop]) {
                stop += 1;
            }
            let boundary = if stop < end && !matches!(bytes[stop], b' ' | b'\t' | b'\n' | b'\r') {
                false
            } else if colon && self.is_label(index, &masked[segment..pos]) {
                stop = pos + 1;
                false
            } else {
                b != b'.' || ends_sentence(masked, pos)
            };
            if boundary {
                self.flush(index, segment, stop, out);
                segment = stop;
                pos = stop;
            } else {
                pos = punctuation_end.max(pos + 1);
            }
        }
        if segment < end {
            self.flush(index, segment, end, out);
        }
    }

    /// Whether the text before a colon is the admonition label of the block.
    fn is_label(&self, index: usize, text: &str) -> bool {
        let Some(label) = self.admonitions[index] else {
            return false;
        };
        let word = text.trim().trim_matches(|c: char| !c.is_alphanumeric());
        word.eq_ignore_ascii_case(label)
    }

    fn flush(&self, block: usize, left: usize, right: usize, out: &mut Vec<Sentence>) {
        let text = &self.masked[left..right];
        let left = left + (text.len() - text.trim_start().len());
        let right = left + self.masked[left..right].trim_end().len();
        let words = tokenize(self.masked, left, right);
        if words.is_empty() {
            return;
        }
        out.push(Sentence {
            start: left,
            end: right,
            count: count_words(self.masked, left, right, &HashMap::new()),
            words,
            block,
            first: false,
            last: false,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        tokenize(text, 0, text.len())
            .into_iter()
            .map(|t| t.text)
            .collect()
    }

    #[test]
    fn words_keep_joined_marks() {
        assert_eq!(
            words("The valve isn't open (e.g. here)."),
            ["The", "valve", "isn't", "open", "e.g", "here"]
        );
        assert_eq!(
            words("a high-pressure 0.4.0 run_id"),
            ["a", "high-pressure", "0.4.0", "run_id"]
        );
    }

    #[test]
    fn counting_rules() {
        let count = |text: &str| count_words(text, 0, text.len(), &HashMap::new());
        assert_eq!(count("Set the pressure to 20 bar."), 5);
        assert_eq!(
            count("The label \"do not touch\" is red (see the panel)."),
            6
        );
    }

    #[test]
    fn admonition_labels() {
        assert_eq!(admonition("**NOTE:** The pump"), Some("note"));
        assert_eq!(admonition("[!WARNING] Do not"), Some("warning"));
        assert_eq!(admonition("Notes are here."), None);
    }
}
