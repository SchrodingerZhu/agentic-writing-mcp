//! Sentence segmentation and source positions.

use std::ops::Range;

use awm_core::report::Span;

/// Maps byte offsets to 1-based lines and columns.
pub(crate) struct LineIndex<'a> {
    text: &'a str,
    line_starts: Vec<usize>,
}

impl<'a> LineIndex<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        let line_starts = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        Self { text, line_starts }
    }

    pub(crate) fn span(&self, range: Range<usize>) -> Span {
        let line = self.line_starts.partition_point(|&s| s <= range.start) - 1;
        let col = self.text[self.line_starts[line]..range.start]
            .chars()
            .count()
            + 1;
        Span {
            start_byte: range.start,
            end_byte: range.end,
            line: u32::try_from(line + 1).unwrap_or(u32::MAX),
            col: u32::try_from(col).unwrap_or(u32::MAX),
        }
    }
}

/// Words that end with a period without ending a sentence.
const ABBREVIATIONS: &[&str] = &[
    "al", "approx", "cf", "ch", "co", "cor", "def", "dr", "e.g", "eq", "eqs", "etc", "fig", "figs",
    "i.e", "inc", "jr", "lem", "ltd", "mr", "mrs", "ms", "no", "nos", "pp", "prof", "prop", "ref",
    "refs", "resp", "sec", "sr", "st", "tab", "thm", "viz", "vol", "vs",
];

/// Splits `text` into sentences and returns their byte ranges, without
/// surrounding whitespace, in text order.
///
/// A sentence ends at `.`, `!`, `?` or `…` (with any closing quotes or
/// brackets) that is followed by whitespace and a character that can start a
/// sentence, unless the period belongs to an abbreviation or an initial. Blank
/// lines, and line breaks around Markdown headings and before list items,
/// always end a sentence.
pub(crate) fn sentences(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    let bytes = text.as_bytes();
    let mut iter = text.char_indices().peekable();
    while let Some((i, c)) = iter.next() {
        let cut = match c {
            '.' | '!' | '?' | '…' => {
                let mut end = i + c.len_utf8();
                while let Some(&(j, next)) = iter.peek() {
                    if matches!(
                        next,
                        '.' | '!' | '?' | '…' | '"' | '\'' | '”' | '’' | ')' | ']' | '}'
                    ) {
                        end = j + next.len_utf8();
                        iter.next();
                    } else {
                        break;
                    }
                }
                sentence_end(text, start, i, c, end).then_some(end)
            }
            '\n' => {
                let rest = &text[i + 1..];
                let next_line = rest.trim_start_matches([' ', '\t', '\r']);
                let line_start = text[..i].rfind('\n').map_or(0, |p| p + 1);
                let heading = text[line_start..i].trim_start().starts_with('#');
                (heading || next_line.starts_with('\n') || starts_block(next_line)).then_some(i)
            }
            _ => None,
        };
        if let Some(end) = cut {
            push_trimmed(&mut out, text, start..end);
            start = end;
        }
    }
    push_trimmed(&mut out, text, start..bytes.len());
    out
}

/// Whether the terminator `c` at `at`, whose closing punctuation ends at
/// `end`, ends the sentence that began at `start`.
fn sentence_end(text: &str, start: usize, at: usize, c: char, end: usize) -> bool {
    let rest = &text[end..];
    let after = rest.trim_start();
    if after.len() == rest.len() && !after.is_empty() {
        // No whitespace after the terminator: "3.5", "e.g.", "example.com".
        return false;
    }
    let Some(next) = after.chars().next() else {
        return true;
    };
    if next.is_lowercase() {
        return false;
    }
    if c == '.' {
        let word = text[start..at]
            .rsplit(|ch: char| ch.is_whitespace() || ch == '(')
            .next()
            .unwrap_or("");
        let lower = word.to_lowercase();
        let is_initial = word.chars().count() == 1 && word.chars().all(char::is_uppercase);
        if is_initial || ABBREVIATIONS.contains(&lower.as_str()) {
            return false;
        }
    }
    true
}

fn starts_block(line: &str) -> bool {
    if line.starts_with(['#', '>', '|']) {
        return true;
    }
    if let Some(rest) = line.strip_prefix(['-', '*', '+']) {
        return rest.starts_with(' ');
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    digits > 0 && line[digits..].starts_with(['.', ')']) && line[digits + 1..].starts_with(' ')
}

fn push_trimmed(out: &mut Vec<Range<usize>>, text: &str, range: Range<usize>) {
    let slice = &text[range.clone()];
    let trimmed = slice.trim();
    if trimmed.is_empty() {
        return;
    }
    let start = range.start + (slice.len() - slice.trim_start().len());
    out.push(start..start + trimmed.len());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(text: &str) -> Vec<&str> {
        sentences(text).into_iter().map(|r| &text[r]).collect()
    }

    #[test]
    fn splits_sentences() {
        assert_eq!(
            split("Hello there. How are you?  \"Fine!\" he said. Pi is 3.14. Done"),
            [
                "Hello there.",
                "How are you?",
                "\"Fine!\" he said.",
                "Pi is 3.14.",
                "Done"
            ]
        );
    }

    #[test]
    fn keeps_abbreviations_and_initials() {
        assert_eq!(
            split("See Fig. 3 and Smith et al. 2020, e.g. this. J. R. R. Tolkien wrote it."),
            [
                "See Fig. 3 and Smith et al. 2020, e.g. this.",
                "J. R. R. Tolkien wrote it."
            ]
        );
    }

    #[test]
    fn splits_paragraphs_and_lists() {
        assert_eq!(
            split("# Title\nFirst line\ncontinues\n\nNext paragraph\n- item one\n- item two"),
            [
                "# Title",
                "First line\ncontinues",
                "Next paragraph",
                "- item one",
                "- item two"
            ]
        );
    }

    #[test]
    fn line_index() {
        let text = "ab\ncé d\n";
        let index = LineIndex::new(text);
        let span = index.span(6..7);
        assert_eq!((span.line, span.col), (2, 3));
        assert_eq!((index.span(0..1).line, index.span(0..1).col), (1, 1));
    }
}
