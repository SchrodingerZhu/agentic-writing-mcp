//! Citation isolation.
//!
//! The units are the citing sentences of the introduction and the related
//! work. A sentence that cites two or more works relates them; a sentence
//! that cites one work alone is flagged. Fewer than eight citing sentences
//! make the score weak.

use std::collections::HashSet;
use std::sync::LazyLock;

use awm_core::report::SlopMeasureKind;
use regex::Regex;

use super::{Counts, Finding, Measured};
use crate::document::{Document, Role};
use crate::text::{self, Paragraph, Split};

const KIND: SlopMeasureKind = SlopMeasureKind::CitationIsolation;
const MIN_SENTENCES: usize = 8;

static ENDS_SENTENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"[.!?:]\s*[)\]"']*$"#).unwrap());
static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z]{2,}").unwrap());

pub fn measure(doc: &Document<'_>, paragraphs: &[Paragraph]) -> Measured {
    let sections: Vec<usize> = (0..doc.sections.len())
        .filter(|&i| {
            let section = &doc.sections[i];
            section.in_body() && matches!(section.role, Role::Introduction | Role::Related)
        })
        .collect();
    if sections.is_empty() {
        return Measured::not_applicable(KIND, "no introduction or related-work section");
    }

    // Paragraphs broken by a stray blank line join the paragraph before them;
    // fragments of fewer than eight words, such as left-over math, are dropped.
    let mut chunks: Vec<(usize, Paragraph)> = Vec::new();
    for paragraph in paragraphs {
        let Some(section) = doc
            .body_section_at(paragraph.start())
            .filter(|s| sections.contains(s))
        else {
            continue;
        };
        match chunks.last_mut() {
            Some((last, chunk)) if *last == section && continues(chunk, paragraph) => {
                chunk.append(paragraph.clone(), " ");
            }
            _ => chunks.push((section, paragraph.clone())),
        }
    }

    let mut citing = 0;
    let mut findings = Vec::new();
    for (_, chunk) in chunks.iter().filter(|(_, c)| words(c) >= 8) {
        for sentence in text::sentences(chunk, Split::Citations) {
            let works: HashSet<&str> = sentence
                .citations
                .iter()
                .flat_map(|&i| doc.citations[i].keys.iter().map(String::as_str))
                .collect();
            if works.is_empty() {
                continue;
            }
            citing += 1;
            if works.len() == 1 {
                findings.push(Finding {
                    range: sentence.source.clone(),
                    message: "This sentence cites one work and relates it to no other work. \
                              Compare it with, or group it with, related work."
                        .to_owned(),
                    secondary: false,
                });
            }
        }
    }
    if citing == 0 {
        return Measured::not_applicable(KIND, "no citations in the introduction or related work");
    }
    Measured {
        kind: KIND,
        result: Ok(Counts::share(findings.len(), citing, MIN_SENTENCES)),
        findings,
    }
}

/// Whether `next` continues the sentence of `chunk`: `chunk` does not end a
/// sentence, or `next` starts in lower case or with a digit.
fn continues(chunk: &Paragraph, next: &Paragraph) -> bool {
    let next = next.text.trim_start();
    !ENDS_SENTENCE.is_match(chunk.text.trim_end())
        || (next.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
            && !next.starts_with(text::CITATION))
}

fn words(chunk: &Paragraph) -> usize {
    WORD.find_iter(&chunk.text.replace(text::CITATION, " "))
        .count()
}
