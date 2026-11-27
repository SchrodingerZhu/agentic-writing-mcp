//! The rule index and the totals that the specification states about itself.
//!
//! Each section of Part 1 starts with a summary of its rules: lines that
//! start with `Rule <section>.<number>`, then the rule text, which can
//! continue on the next lines at the same indent. The first time a rule
//! number occurs in a summary gives its title; the sections repeat each rule
//! later with its explanation.

use std::sync::LazyLock;

use regex::Regex;

use super::Rule;
use super::layout::{Line, Page, join};
use super::table::squash;

static RE_RULE_NUMBER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d+\.\d+$").expect("valid regex"));
static RE_APPROVED_TOTAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\((\d+) approved words\)").expect("valid regex"));
static RE_NOT_APPROVED_TOTAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"not approved \((\d+) words\)").expect("valid regex"));
static RE_RULE_TOTAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"contain (\d+) rules").expect("valid regex"));

/// Continuation lines start at the x of the rule text, within this margin.
const INDENT_TOLERANCE: f64 = 2.0;

const SUMMARY_HEADING: &str = "Summary of the rules";

pub(crate) fn parse_rules(pages: &[Page]) -> Vec<Rule> {
    let mut rules: Vec<Rule> = Vec::new();
    for page in pages {
        let lines = page.all_lines();
        let Some(start) = lines.iter().position(|l| l.text() == SUMMARY_HEADING) else {
            continue;
        };
        // The rule being read, with the x of its text.
        let mut current: Option<(usize, f64)> = None;
        for line in &lines[start + 1..] {
            if let Some((id, text_x)) = rule_start(line) {
                current = None;
                if rules.iter().any(|r| r.id == id) {
                    continue;
                }
                rules.push(Rule {
                    id,
                    title: squash(&join(&line.words[2..])),
                });
                current = Some((rules.len() - 1, text_x));
            } else if let Some((i, text_x)) = current
                && line.x0() >= text_x - INDENT_TOLERANCE
            {
                append_line(&mut rules[i].title, &line.text());
            } else {
                current = None;
            }
        }
    }
    rules
}

/// `Rule 1.2 Use ...`: the rule number and the x of the text after it.
fn rule_start(line: &Line) -> Option<(String, f64)> {
    match line.words.as_slice() {
        [rule, number, text, ..]
            if rule.text == "Rule" && RE_RULE_NUMBER.is_match(&number.text) =>
        {
            Some((number.text.clone(), text.x0))
        }
        _ => None,
    }
}

/// Add a line of rule text. The items of a list go on lines of their own.
fn append_line(title: &mut String, line: &str) {
    let line = squash(line);
    if line.starts_with(['-', '–', '•']) {
        title.push('\n');
    } else if !title.ends_with('-') {
        // A line that ends with a hyphen breaks a hyphenated word.
        title.push(' ');
    }
    title.push_str(&line);
}

/// The totals that the specification states: approved words, words that are
/// not approved, and writing rules.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct StatedTotals {
    pub approved: Option<usize>,
    pub not_approved: Option<usize>,
    pub rules: Option<usize>,
}

pub(crate) fn stated_totals(pages: &[Page]) -> StatedTotals {
    let mut totals = StatedTotals::default();
    for page in pages {
        let text = squash(
            &page
                .all_lines()
                .iter()
                .map(Line::text)
                .collect::<Vec<_>>()
                .join(" "),
        );
        let find = |re: &Regex| re.captures(&text).and_then(|c| c[1].parse().ok());
        totals.approved = totals.approved.or_else(|| find(&RE_APPROVED_TOTAL));
        totals.not_approved = totals.not_approved.or_else(|| find(&RE_NOT_APPROVED_TOTAL));
        totals.rules = totals.rules.or_else(|| find(&RE_RULE_TOTAL));
    }
    totals
}
