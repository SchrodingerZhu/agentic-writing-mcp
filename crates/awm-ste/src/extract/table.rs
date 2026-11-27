//! Parse the dictionary table out of the cells of the dictionary pages.
//!
//! Each dictionary page is a table with 4 columns: word (part of speech),
//! approved meaning or alternatives, STE example, non-STE example. The
//! repeated header row gives the x-coordinate of each column. A table row
//! whose first cell has a word starts an entry; the rows below it with an
//! empty first cell continue it. In column 1, upper-case text is an approved
//! word or its inflected forms, and lower-case text is a word that is not
//! approved. In column 2, upper-case text is an alternative, and mixed-case
//! text is a meaning. Indented text in columns 1 and 2 is help.

use std::sync::LazyLock;

use regex::Regex;

use super::layout::{Cell, Line, Page};
use super::{Alternative, Entry, Example, Meaning, PartOfSpeech, Status};

const POS: &str = "v|n|adj|adv|prep|pron|conj|art|prefix|TN|TV";

/// `FLURB (v),`  `flurb up (adv)`  `SO ... SO (conj)`  `zorch (away) (v)`
/// `zorch (in the zorch of ) (prep)`  `GLIM (or GLIMM) (adj)`
static RE_HEADWORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^(?P<word>[A-Za-z][A-Za-z0-9'’.…\-/]*(?: [A-Za-z0-9'’.…\-/]+)*?)(?: ?\((?P<qual>[^()]*?)\))? ?\((?P<pos>{POS})\),?$"
    ))
    .expect("valid regex")
});
/// `GLIM (adj)`  `TWICE (TN) EACH DAY`  `CAN (CANNOT) (v)`
static RE_ALT_POS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^(?P<word>[A-Z][A-Z0-9'’ .…\-/]*?)\s*(?:\([A-Z ]+\)\s*)?\((?P<pos>{POS})\)(?:\s|$)"
    ))
    .expect("valid regex")
});
/// `1. To ...`: a numbered meaning.
static RE_MEANING_NUMBER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d+\.\s*(?P<text>.*)$").expect("valid regex"));
/// `a. As part of ...`: an item of the numbered meaning above it.
static RE_MEANING_ITEM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z]\.\s").expect("valid regex"));
/// The marker of a numbered meaning or of its items.
static RE_LIST_MARKER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:(?:\d+|[a-z])\.|[-–•])$").expect("valid regex"));
/// Help that introduces the alternatives to use for other meanings or
/// contexts: `For other meanings, use:`.
static RE_USE_ALTERNATIVES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\buse:$").expect("valid regex"));
static RE_OR_QUAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^or ([A-Za-z\-]+)$").expect("valid regex"));
/// Part-of-speech and technical-name tags. They are lower case, also in
/// upper-case text: `PUT (v)`, `A CLAMP [TN]`.
static RE_TAGS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"\(({POS})\)|\[(?i:TN|TV)\]")).expect("valid regex"));

/// The text of an intentionally blank page.
const BLANK_PAGE: &str = "Blank Page";

/// Text that is further right than the cell text by more than this is help.
const HELP_INDENT: f64 = 12.0;

pub(crate) fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn append(target: &mut String, more: &str) {
    let more = squash(more);
    if more.is_empty() {
        return;
    }
    if !target.is_empty() {
        target.push(' ');
    }
    target.push_str(&more);
}

pub(crate) fn is_caps(s: &str) -> bool {
    let mut seen = false;
    for c in s.chars().filter(|c| c.is_alphabetic()) {
        seen = true;
        if !c.is_uppercase() {
            return false;
        }
    }
    seen
}

/// Upper-case text, when the part-of-speech tags are ignored: an alternative,
/// not a meaning or a note.
fn caps_line(s: &str) -> bool {
    is_caps(&RE_TAGS.replace_all(s, ""))
}

fn part_of_speech(tag: &str) -> (PartOfSpeech, bool) {
    match tag {
        "n" => (PartOfSpeech::Noun, false),
        "v" => (PartOfSpeech::Verb, false),
        "adj" => (PartOfSpeech::Adjective, false),
        "adv" => (PartOfSpeech::Adverb, false),
        "prep" => (PartOfSpeech::Preposition, false),
        "pron" => (PartOfSpeech::Pronoun, false),
        "conj" => (PartOfSpeech::Conjunction, false),
        "art" => (PartOfSpeech::Article, false),
        "TN" => (PartOfSpeech::Noun, true),
        "TV" => (PartOfSpeech::Verb, true),
        _ => (PartOfSpeech::Other, false),
    }
}

struct Headword {
    word: String,
    qualifier: Option<String>,
    /// The part-of-speech tag; a few phrases have none.
    pos: Option<String>,
}

fn headword(text: &str) -> Option<Headword> {
    let m = RE_HEADWORD.captures(text)?;
    let word = m["word"].to_string();
    // A word is all upper case (approved) or all lower case.
    if !(is_caps(&word) || word == word.to_lowercase()) {
        return None;
    }
    Some(Headword {
        word,
        qualifier: m.name("qual").map(|q| squash(q.as_str())),
        pos: Some(m["pos"].to_string()),
    })
}

fn parse_forms(text: &str) -> Vec<String> {
    text.replace("(also", " ")
        .replace(['(', ')'], " ")
        .split(',')
        .map(|f| squash(f).to_lowercase())
        .filter(|f| !f.is_empty())
        .collect()
}

fn alternative(text: &str) -> Alternative {
    let text = squash(text);
    let (word, pos) = match RE_ALT_POS.captures(&text) {
        Some(m) => (squash(&m["word"]), Some(m["pos"].to_string())),
        None => (
            text.split('(')
                .next()
                .unwrap_or("")
                .trim()
                .trim_end_matches(['.', ','])
                .to_string(),
            None,
        ),
    };
    let (part_of_speech, technical) = match pos.as_deref().map(part_of_speech) {
        Some((p, t)) => (Some(p), t),
        None => (None, false),
    };
    Alternative {
        word: word.to_lowercase(),
        part_of_speech,
        technical,
        text,
        examples: Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// Table geometry

/// The x-coordinates of the column headers on a page.
#[derive(Debug, Clone, Copy)]
struct Columns([f64; 4]);

impl Columns {
    /// The column of a cell: the header nearest to its left edge.
    fn of(&self, cell: &Cell) -> usize {
        let x = cell.rect.x0;
        (0..4)
            .min_by(|&a, &b| (self.0[a] - x).abs().total_cmp(&(self.0[b] - x).abs()))
            .unwrap_or(0)
    }
}

/// Find the column headers in the text outside the table cells.
fn find_columns(page: &Page) -> Option<Columns> {
    let (mut c1, mut c2, mut c3, mut c4) = (None, None, None, None);
    for line in &page.lines {
        for (i, w) in line.words.iter().enumerate() {
            let next = line.words.get(i + 1).map(|w| w.text.as_str());
            match (w.text.as_str(), next) {
                ("Word", _) if i == 0 => c1 = Some(w.x0),
                ("Approved", Some("meaning/")) => c2 = Some(w.x0),
                ("STE", Some("EXAMPLE")) => c3 = Some(w.x0),
                ("Non-STE", Some("example")) => c4 = Some(w.x0),
                _ => {}
            }
        }
    }
    Some(Columns([c1?, c2?, c3?, c4?]))
}

/// One table row: the cells that share a top edge, by column.
struct Row<'a> {
    cells: [Option<&'a Cell>; 4],
}

fn rows<'a>(page: &'a Page, cols: Columns) -> Vec<Row<'a>> {
    let mut rows: Vec<(f64, Row<'a>)> = Vec::new();
    for cell in page.cells.iter().filter(|c| c.text() != BLANK_PAGE) {
        let col = cols.of(cell);
        match rows.last_mut() {
            Some((top, row)) if (cell.rect.y0 - *top).abs() < 1.0 && row.cells[col].is_none() => {
                row.cells[col] = Some(cell);
            }
            _ => {
                let mut row = Row { cells: [None; 4] };
                row.cells[col] = Some(cell);
                rows.push((cell.rect.y0, row));
            }
        }
    }
    rows.into_iter().map(|(_, r)| r).collect()
}

/// Split the lines of a cell into its body text and its help text.
///
/// Help starts with an upper-case letter or a quote; an indented line that
/// starts with a lower-case letter right after body text continues the body
/// (the help symbol can push the last line of the body to the right).
fn split_help(cell: &Cell) -> (Vec<&Line>, Vec<&Line>) {
    let mut body = Vec::new();
    let mut help: Vec<&Line> = Vec::new();
    let mut in_help = false;
    for line in &cell.lines {
        let indented = line.x0() - cell.rect.x0 > HELP_INDENT;
        let list_item = line
            .words
            .first()
            .is_some_and(|w| RE_LIST_MARKER.is_match(&w.text));
        let starts_lower = line.text().starts_with(|c: char| c.is_lowercase());
        in_help = indented
            && !list_item
            && !continues_list(line, &body)
            && (in_help || !starts_lower || body.is_empty());
        if in_help {
            help.push(line);
        } else {
            body.push(line);
        }
    }
    (body, help)
}

/// A line that is aligned with the text after the marker of a list item
/// above it continues that item; it is not help.
fn continues_list(line: &Line, body: &[&Line]) -> bool {
    body.iter().any(|l| {
        l.words.len() > 1
            && RE_LIST_MARKER.is_match(&l.words[0].text)
            && (l.words[1].x0 - line.x0()).abs() < 2.0
    })
}

fn lines_text(lines: &[&Line]) -> String {
    let mut out = String::new();
    for line in lines {
        let text = line.text();
        if out.ends_with('-') && !out.ends_with(" -") {
            // A word broken with a hyphen at the end of the line.
            out.push_str(&text);
        } else {
            append(&mut out, &text);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Entries

/// Where the examples of the current row go.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Target {
    Entry,
    Meaning,
    Alternative,
}

struct Builder {
    entry: Entry,
    target: Target,
    /// Set after `For other meanings, use:` in an approved entry.
    other_meanings: bool,
}

impl Builder {
    fn new(head: Headword, page: u32) -> Self {
        let approved = is_caps(&head.word);
        let word = squash(&head.word).to_lowercase();
        let mut forms = Vec::new();
        if let Some(m) = head
            .qualifier
            .as_deref()
            .and_then(|q| RE_OR_QUAL.captures(q))
        {
            forms.push(m[1].to_lowercase());
        }
        let part_of_speech = head
            .pos
            .as_deref()
            .map_or(PartOfSpeech::Other, |p| part_of_speech(p).0);
        Builder {
            entry: Entry {
                word,
                qualifier: head.qualifier.map(|q| q.to_lowercase()),
                part_of_speech,
                status: if approved {
                    Status::Approved
                } else {
                    Status::NotApproved
                },
                forms,
                meanings: Vec::new(),
                alternatives: Vec::new(),
                help: Vec::new(),
                examples: Vec::new(),
                page,
            },
            target: Target::Entry,
            other_meanings: false,
        }
    }

    fn approved(&self) -> bool {
        self.entry.status == Status::Approved
    }

    /// The lines under the headword: one or more inflected forms on each.
    fn add_forms(&mut self, lines: &[&Line], warn: &mut dyn FnMut(String)) {
        if lines.is_empty() {
            return;
        }
        if !self.approved() {
            warn(format!(
                "page {}: {:?}: text under a word that is not approved: {:?}",
                self.entry.page,
                self.entry.word,
                lines_text(lines)
            ));
            return;
        }
        for f in lines.iter().flat_map(|l| parse_forms(&l.text())) {
            if f != self.entry.word && !self.entry.forms.contains(&f) {
                self.entry.forms.push(f);
            }
        }
    }

    /// Help text. When it is the only text of its row, the examples of the
    /// row go with it; otherwise they go with the meaning or alternative
    /// above it in the row.
    fn add_help(&mut self, lines: &[&Line], only_text: bool) {
        let text = lines_text(lines);
        if text.is_empty() {
            return;
        }
        if self.approved() && RE_USE_ALTERNATIVES.is_match(&text) {
            self.other_meanings = true;
        }
        self.entry.help.push(text);
        if only_text {
            self.target = Target::Entry;
        }
    }

    /// The text of column 2 that is not help.
    fn add_column2(&mut self, lines: &[&Line], warn: &mut dyn FnMut(String)) {
        let text = lines_text(lines);
        if text.is_empty() {
            return;
        }
        if self.approved() && !self.other_meanings {
            if RE_MEANING_ITEM.is_match(&text)
                && let Some(meaning) = self.entry.meanings.last_mut()
            {
                append(&mut meaning.text, &text);
                self.target = Target::Meaning;
                return;
            }
            let meaning = match RE_MEANING_NUMBER.captures(&text) {
                Some(m) => squash(&m["text"]),
                None => text,
            };
            self.entry.meanings.push(Meaning {
                text: meaning,
                examples: Vec::new(),
            });
            self.target = Target::Meaning;
        } else if caps_line(&text) {
            self.entry.alternatives.push(alternative(&text));
            self.target = Target::Alternative;
        } else {
            warn(format!(
                "page {}: {:?}: unexpected text in column 2: {text:?}",
                self.entry.page, self.entry.word
            ));
            self.entry.help.push(text);
            self.target = Target::Entry;
        }
    }

    fn add_example(&mut self, ste: String, non_ste: String) {
        if ste.is_empty() && non_ste.is_empty() {
            return;
        }
        let example = Example {
            ste,
            non_ste: (!non_ste.is_empty()).then_some(non_ste),
        };
        let list = match self.target {
            Target::Meaning => self.entry.meanings.last_mut().map(|m| &mut m.examples),
            Target::Alternative => self.entry.alternatives.last_mut().map(|a| &mut a.examples),
            Target::Entry => None,
        };
        list.unwrap_or(&mut self.entry.examples).push(example);
    }
}

pub(crate) struct Parsed {
    pub entries: Vec<Entry>,
    pub dictionary_pages: usize,
}

/// Find the headword in the body lines of a column-1 cell. A headword can
/// wrap to the next lines: `ACCIDENTAL` / `(adj)`, `DOWNSTREAM` / `OF (prep)`.
/// The lines after the headword list inflected forms.
fn split_headword<'a>(lines: &[&'a Line]) -> Option<(Headword, Vec<&'a Line>)> {
    for n in 1..=lines.len().min(3) {
        if let Some(h) = headword(&lines_text(&lines[..n])) {
            return Some((h, lines[n..].to_vec()));
        }
    }
    // A phrase can have no part of speech: `FLURB AS`, `flurb as`.
    let text = lines_text(lines);
    let phrase = text.starts_with(char::is_alphabetic)
        && (is_caps(&text) || text == text.to_lowercase())
        && !text.contains(['(', ')']);
    phrase.then(|| {
        (
            Headword {
                word: text,
                qualifier: None,
                pos: None,
            },
            Vec::new(),
        )
    })
}

pub(crate) fn parse(pages: &[Page], warn: &mut dyn FnMut(String)) -> Parsed {
    let mut entries: Vec<Entry> = Vec::new();
    let mut current: Option<Builder> = None;
    let mut dictionary_pages = 0;

    for page in pages {
        if !is_dictionary_page(page) {
            continue;
        }
        let Some(cols) = find_columns(page) else {
            warn(format!(
                "page {}: no column header found; skipped",
                page.number
            ));
            continue;
        };
        dictionary_pages += 1;

        for row in rows(page, cols) {
            // A first cell with text starts an entry.
            if let Some(c1) = row.cells[0] {
                let (body, help) = split_help(c1);
                if body.is_empty() {
                    if let Some(b) = current.as_mut() {
                        b.add_help(&help, true);
                    }
                } else {
                    entries.extend(current.take().map(|b| b.entry));
                    match split_headword(&body) {
                        Some((head, forms)) => {
                            let mut b = Builder::new(head, page.number);
                            b.add_forms(&forms, warn);
                            b.add_help(&help, false);
                            current = Some(b);
                        }
                        None => warn(format!(
                            "page {}: unrecognized column-1 text: {:?}",
                            page.number,
                            c1.text()
                        )),
                    }
                }
            }

            let Some(b) = current.as_mut() else {
                continue;
            };
            if let Some(c2) = row.cells[1] {
                let (body, help) = split_help(c2);
                b.add_column2(&body, warn);
                b.add_help(&help, body.is_empty());
            }
            let text =
                |c: Option<&Cell>| c.map(|c| lines_text(&c.lines.iter().collect::<Vec<_>>()));
            b.add_example(
                text(row.cells[2]).unwrap_or_default(),
                text(row.cells[3]).unwrap_or_default(),
            );
        }
    }
    entries.extend(current.map(|b| b.entry));
    Parsed {
        entries,
        dictionary_pages,
    }
}

static RE_DICTIONARY_PAGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bPage 2-1-[A-Z]\d+\b").expect("valid regex"));

/// A page of the dictionary table, not of the introduction to Part 2.
fn is_dictionary_page(page: &Page) -> bool {
    page.lines.iter().any(|l| {
        let t = l.text();
        t.contains("Part 2 - Dictionary") && RE_DICTIONARY_PAGE.is_match(&t)
    })
}

#[cfg(test)]
mod tests {
    // The fixtures use words that are not English, in the layout of the
    // dictionary. No fixture is an entry of the standard.
    use super::*;

    fn hw(s: &str) -> (String, Option<String>, Option<String>) {
        let h = headword(s).unwrap_or_else(|| panic!("no headword in {s:?}"));
        (h.word, h.qualifier, h.pos)
    }

    #[test]
    fn headwords() {
        assert_eq!(hw("FLURB (v),"), ("FLURB".into(), None, Some("v".into())));
        assert_eq!(
            hw("flurb up (adv)"),
            ("flurb up".into(), None, Some("adv".into()))
        );
        assert_eq!(
            hw("SO ... SO (conj)"),
            ("SO ... SO".into(), None, Some("conj".into()))
        );
        assert_eq!(
            hw("zorch (away) (v)"),
            ("zorch".into(), Some("away".into()), Some("v".into()))
        );
        assert_eq!(
            hw("GLIM (or GLIMM) (adj)"),
            ("GLIM".into(), Some("or GLIMM".into()), Some("adj".into()))
        );
        assert!(headword("FLURBS,").is_none());
        assert!(headword("flurbwise FLURBWARD (adj)").is_none());
    }

    #[test]
    fn forms() {
        assert_eq!(parse_forms("FLURBS,"), vec!["flurbs"]);
        assert_eq!(
            parse_forms("ZIG, ZAG, (also ZIGS, ZAGS)"),
            vec!["zig", "zag", "zigs", "zags"]
        );
    }

    #[test]
    fn alternatives() {
        let a = alternative("GLIM (adj)");
        assert_eq!(
            (a.word.as_str(), a.part_of_speech),
            ("glim", Some(PartOfSpeech::Adjective))
        );
        let a = alternative("TWICE (TN) EACH DAY");
        assert_eq!((a.word.as_str(), a.technical), ("twice", true));
        let a = alternative("LESS OFTEN");
        assert_eq!((a.word.as_str(), a.part_of_speech), ("less often", None));
    }
}
