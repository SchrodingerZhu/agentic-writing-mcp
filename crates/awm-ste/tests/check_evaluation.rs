//! Runs the checks on the STE and the non-STE examples of the user's copy of
//! the specification, and prints how often each kind gets a finding. The
//! test needs the PDF in `AWM_STE_PDF` and does nothing without it.

use std::collections::BTreeMap;

use awm_core::spec::{SteSpec, TextFormat, WritingType};
use awm_ste::Dictionary;
use awm_ste::check::{CheckOptions, Checker};

/// The examples of the specification are in capital letters; the tagger
/// reads capitals as names, so each sentence starts with a capital letter
/// and the rest is in small letters.
fn sentence_case(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut start = true;
    for c in text.to_lowercase().chars() {
        if start && c.is_alphabetic() {
            out.extend(c.to_uppercase());
            start = false;
        } else {
            out.push(c);
        }
        if matches!(c, '.' | '!' | '?') {
            start = true;
        }
    }
    out
}

struct Tally {
    examples: usize,
    flagged: usize,
    rules: BTreeMap<String, usize>,
}

impl Tally {
    fn new() -> Self {
        Self {
            examples: 0,
            flagged: 0,
            rules: BTreeMap::new(),
        }
    }

    fn add(&mut self, checker: &Checker, dictionary: &Dictionary, text: &str) {
        let spec = SteSpec {
            text: text.split_whitespace().collect::<Vec<_>>().join(" "),
            format: TextFormat::Plain,
            writing: WritingType::Auto,
            technical_nouns: Vec::new(),
            technical_verbs: Vec::new(),
        };
        let report = checker.check(dictionary, &spec, &CheckOptions::default());
        // The approved meaning of a word is a reminder, not an issue.
        let rules: Vec<String> = report
            .issues
            .into_iter()
            .map(|i| i.rule)
            .filter(|r| r != "1.3")
            .collect();
        self.examples += 1;
        self.flagged += usize::from(!rules.is_empty());
        for rule in rules {
            *self.rules.entry(rule).or_default() += 1;
        }
    }

    fn rate(&self) -> f64 {
        self.flagged as f64 / self.examples.max(1) as f64
    }
}

#[test]
fn specification_examples() {
    let Some(path) = std::env::var_os("AWM_STE_PDF") else {
        eprintln!("AWM_STE_PDF is not set; skipping the evaluation");
        return;
    };
    let pdf = std::fs::read(&path).expect("the PDF in AWM_STE_PDF is readable");
    let dictionary = Dictionary::from_pdf(&pdf).expect("the dictionary extracts");
    let checker = Checker::new(64 * 1024);
    let (mut ste, mut non_ste) = (Tally::new(), Tally::new());
    for example in dictionary.entries().flat_map(|e| e.all_examples()) {
        ste.add(&checker, &dictionary, &sentence_case(&example.ste));
        if let Some(text) = &example.non_ste {
            non_ste.add(&checker, &dictionary, text);
        }
    }
    println!(
        "STE examples: {} with a finding of {} (false alarm rate {:.3})",
        ste.flagged,
        ste.examples,
        ste.rate()
    );
    println!(
        "non-STE examples: {} with a finding of {} (detection rate {:.3})",
        non_ste.flagged,
        non_ste.examples,
        non_ste.rate()
    );
    println!("findings per rule, STE: {:?}", ste.rules);
    println!("findings per rule, non-STE: {:?}", non_ste.rules);
    assert!(ste.examples > 0 && non_ste.examples > 0);
    assert!(
        non_ste.rate() > ste.rate(),
        "the checks flag the non-STE examples more often than the STE examples"
    );
}

#[test]
fn sentence_case_of_examples() {
    assert_eq!(
        sentence_case("OPEN THE VALVE. THE PUMP STARTS."),
        "Open the valve. The pump starts."
    );
}
