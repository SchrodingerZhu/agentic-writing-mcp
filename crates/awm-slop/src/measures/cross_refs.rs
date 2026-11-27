//! Cross-section references.
//!
//! The units are the objects a paper declares: every body section, and every
//! figure, table, equation, algorithm or theorem labelled in one. An object
//! is flagged when no section other than its home refers to it, by a
//! reference command, a printed section number ("Section 4") or a named
//! section ("the previous section", "the Method section"). References from
//! inside the home section neither count nor hurt. The roadmap at the end of
//! the first section, its longest run of references to later sections in
//! increasing order, does not count either: it shows no section building on
//! another.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use awm_core::TextFormat;
use awm_core::report::SlopMeasureKind;
use regex::Regex;

use super::{Counts, Finding, Measured, STOP_WORDS};
use crate::document::{Document, Label, ObjectKind, Role};
use crate::text::Sentence;

const KIND: SlopMeasureKind = SlopMeasureKind::CrossSectionReferences;

static SECTION_NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:Sections?|Secs?\.|Appendices|Appendix|App\.|§)\s*~?\s*([A-Z]?\d+(?:\.\d+)*|[A-Z])(?:\s*(?:,|and|&|-|–|to)\s*~?\s*([A-Z]?\d+(?:\.\d+)*|[A-Z]))?",
    )
    .unwrap()
});
static ADJACENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bthe\s+(previous|preceding|prior|last|next|following|subsequent)\s+(?:sub)?section\b")
        .unwrap()
});
static NAMED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:in|see|of|from|described in|discussed in|presented in|introduced in|defined in)\s+(?:the\s+)?([A-Za-z][A-Za-z\- ]{2,40}?)\s+(?:sub)?section\b",
    )
    .unwrap()
});
static APPENDIX_WORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:in|see|to|defer\w*\s+to|provided in|reported in)\s+(?:the\s+)?appendix\b")
        .unwrap()
});
static TITLE_WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\p{Alphabetic}[\p{Alphabetic}\-']*").unwrap());

/// Section names in prose and the roles they stand for.
const ROLE_WORDS: &[(&str, Role)] = &[
    ("introduction", Role::Introduction),
    ("intro", Role::Introduction),
    ("related work", Role::Related),
    ("background", Role::Related),
    ("method", Role::Method),
    ("methods", Role::Method),
    ("methodology", Role::Method),
    ("approach", Role::Method),
    ("experiment", Role::Experiments),
    ("experiments", Role::Experiments),
    ("experimental", Role::Experiments),
    ("results", Role::Experiments),
    ("evaluation", Role::Experiments),
    ("discussion", Role::Conclusion),
    ("conclusion", Role::Conclusion),
    ("conclusions", Role::Conclusion),
];

struct Object<'a> {
    home: usize,
    /// The label, for a labelled object; `None` for a section.
    label: Option<&'a Label>,
    subsection: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Object(usize),
    Appendix,
    Unresolved,
}

struct Event {
    at: usize,
    src: usize,
    target: Target,
}

/// `sentences` are the sentences of the prose before the body ends.
pub fn measure(doc: &Document<'_>, sentences: &[Sentence]) -> Measured {
    let body: Vec<usize> = (0..doc.sections.len())
        .filter(|&i| doc.sections[i].in_body())
        .collect();
    if body.is_empty() {
        return Measured::not_applicable(KIND, "the text has no sections");
    }
    let mut objects: Vec<Object<'_>> = body
        .iter()
        .map(|&home| Object {
            home,
            label: None,
            subsection: false,
        })
        .collect();
    let section_object: HashMap<usize, usize> =
        body.iter().enumerate().map(|(i, &s)| (s, i)).collect();
    let mut label_object: HashMap<&str, usize> = HashMap::new();
    for label in &doc.labels {
        let Some(home) = doc.body_section_at(label.at.start) else {
            continue;
        };
        let alias = heading_alias(doc, label);
        if let Some((section, 1)) = alias
            && let Some(&object) = section_object.get(&section)
        {
            label_object.insert(&label.key, object);
            continue;
        }
        label_object.insert(&label.key, objects.len());
        objects.push(Object {
            home,
            label: Some(label),
            subsection: alias.is_some(),
        });
    }

    let mut events = Vec::new();
    let labels: HashMap<&str, &Label> = doc.labels.iter().map(|l| (l.key.as_str(), l)).collect();
    for reference in &doc.references {
        let Some(src) = doc.body_section_at(reference.range.start) else {
            continue;
        };
        for key in &reference.keys {
            let target = match labels.get(key.as_str()) {
                None => Target::Unresolved,
                Some(label)
                    if label.at.start >= doc.body_end
                        || doc
                            .section_at(label.at.start)
                            .is_some_and(|s| !doc.sections[s].in_body()) =>
                {
                    Target::Appendix
                }
                Some(_) => label_object
                    .get(key.as_str())
                    .map_or(Target::Unresolved, |&o| Target::Object(o)),
            };
            events.push(Event {
                at: reference.range.start,
                src,
                target,
            });
        }
    }
    let numbers: HashMap<&str, usize> = doc
        .sections
        .iter()
        .enumerate()
        .filter_map(|(i, s)| Some((s.number.as_deref()?, i)))
        .collect();
    let titles: HashMap<usize, HashSet<String>> = body
        .iter()
        .map(|&i| (i, content_words(&doc.sections[i].title)))
        .collect();
    let mut by_role: HashMap<Role, Vec<usize>> = HashMap::new();
    for &i in &body {
        by_role.entry(doc.sections[i].role).or_default().push(i);
    }
    let section_target = |section: Option<usize>| match section {
        None => Target::Unresolved,
        Some(s) => section_object
            .get(&s)
            .map_or(Target::Appendix, |&o| Target::Object(o)),
    };
    for sentence in sentences {
        let Some(src) = doc.body_section_at(sentence.source.start) else {
            continue;
        };
        let at = sentence.source.start;
        let text = sentence.text.as_str();
        for m in SECTION_NUMBER.captures_iter(text) {
            for number in [m.get(1), m.get(2)].into_iter().flatten() {
                let top = number.as_str().split('.').next().unwrap_or_default();
                let target = section_target(numbers.get(top).copied());
                events.push(Event { at, src, target });
            }
        }
        for m in ADJACENT.captures_iter(text) {
            let back = matches!(
                m[1].to_lowercase().as_str(),
                "previous" | "preceding" | "prior" | "last"
            );
            let position = body
                .iter()
                .position(|&s| s == src)
                .expect("src is a body section");
            let adjacent = if back {
                position.checked_sub(1)
            } else {
                Some(position + 1)
            };
            let target = section_target(adjacent.and_then(|p| body.get(p).copied()));
            events.push(Event { at, src, target });
        }
        for m in NAMED.captures_iter(text) {
            let name = m[1].trim().to_lowercase();
            let by_word = ROLE_WORDS.iter().find(|(word, _)| *word == name).and_then(
                |(_, role)| match by_role.get(role).map(Vec::as_slice) {
                    Some([only]) => Some(*only),
                    _ => None,
                },
            );
            let section = by_word.or_else(|| {
                let words = content_words(&name);
                if words.is_empty() {
                    return None;
                }
                let hits: Vec<usize> = body
                    .iter()
                    .copied()
                    .filter(|i| words.is_subset(&titles[i]))
                    .collect();
                match hits.as_slice() {
                    [only] => Some(*only),
                    _ => None,
                }
            });
            let target = section.map_or(Target::Unresolved, |s| section_target(Some(s)));
            events.push(Event { at, src, target });
        }
        for _ in APPENDIX_WORD.find_iter(text) {
            events.push(Event {
                at,
                src,
                target: Target::Appendix,
            });
        }
    }
    events.sort_by_key(|e| e.at);
    let roadmap = roadmap(&events, &objects, body[0]);

    let mut reached = vec![false; objects.len()];
    let mut local = vec![0usize; objects.len()];
    for (i, event) in events.iter().enumerate() {
        let Target::Object(object) = event.target else {
            continue;
        };
        if event.src == objects[object].home {
            local[object] += 1;
        } else if !roadmap.contains(&i) {
            reached[object] = true;
        }
    }

    let flagged: Vec<usize> = (0..objects.len()).filter(|&o| !reached[o]).collect();
    let findings = flagged
        .iter()
        .map(|&o| finding(doc, &objects[o], local[o]))
        .collect();
    Measured {
        kind: KIND,
        result: Ok(Counts::share(flagged.len(), objects.len(), 3)),
        findings,
    }
}

/// The longest run, among the references of the first body section to
/// later sections, that visits sections in strictly increasing order;
/// empty when shorter than two.
fn roadmap(events: &[Event], objects: &[Object<'_>], first: usize) -> HashSet<usize> {
    let section_of = |e: &Event| match e.target {
        Target::Object(o) if objects[o].label.is_none() => Some(objects[o].home),
        _ => None,
    };
    let mut best: Vec<usize> = Vec::new();
    let mut run: Vec<usize> = Vec::new();
    for (i, event) in events.iter().enumerate() {
        if event.src != first {
            continue;
        }
        let Some(target) = section_of(event).filter(|&t| t > first) else {
            continue;
        };
        if let Some(&last) = run.last()
            && target <= section_of(&events[last]).unwrap_or(0)
        {
            if run.len() > best.len() {
                best = std::mem::take(&mut run);
            }
            run.clear();
        }
        run.push(i);
    }
    if run.len() > best.len() {
        best = run;
    }
    if best.len() >= 2 {
        best.into_iter().collect()
    } else {
        HashSet::new()
    }
}

/// The heading whose label `label` is, and its level: in LaTeX, a label
/// right after a heading, with no other label or environment between, or
/// right before one.
fn heading_alias(doc: &Document<'_>, label: &Label) -> Option<(usize, u8)> {
    if doc.format != TextFormat::Latex {
        return None;
    }
    let headings = doc.headings.iter().filter(|h| h.level <= 3);
    let before = headings
        .clone()
        .rfind(|h| h.range.end <= label.at.start)
        .and_then(|h| {
            let gap = &doc.source[h.range.end..label.at.start];
            (!gap.contains("\\begin{") && !gap.contains("\\label{") && gap.len() <= 120)
                .then_some((gap.len(), h))
        });
    let after = headings
        .clone()
        .find(|h| h.range.start >= label.at.end)
        .and_then(|h| {
            let gap = &doc.source[label.at.end..h.range.start];
            gap.trim().is_empty().then_some((gap.len(), h))
        });
    let (_, heading) = [before, after]
        .into_iter()
        .flatten()
        .min_by_key(|(gap, h)| (*gap, h.range.start))?;
    Some((doc.section_at(heading.range.start)?, heading.level))
}

fn content_words(text: &str) -> HashSet<String> {
    TITLE_WORD
        .find_iter(text)
        .map(|m| m.as_str().to_lowercase())
        .filter(|w| w.len() > 2 && !STOP_WORDS.contains(&w.as_str()))
        .collect()
}

fn finding(doc: &Document<'_>, object: &Object<'_>, local: usize) -> Finding {
    let home = &doc.sections[object.home];
    let Some(label) = object.label else {
        return Finding {
            range: home.heading.clone(),
            message: format!(
                "No other section refers to {}. Point to it where later sections build on it.",
                home.describe()
            ),
        };
    };
    let name = if object.subsection {
        format!("the subsection labelled {}", label.key)
    } else {
        label.name.clone()
    };
    let name = capitalize(&name);
    let message = if local > 0 {
        format!(
            "{name} is referred to only inside {}; no other section uses it.",
            home.describe()
        )
    } else if label.kind == ObjectKind::Equation || label.kind == ObjectKind::Other {
        format!("{name} in {} is never referred to.", home.describe())
    } else {
        format!(
            "{name} in {} is never referred to; refer to it where the text relies on it.",
            home.describe()
        )
    };
    Finding {
        range: label.at.clone(),
        message,
    }
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}
