//! The labelled cases of ste-cli (<https://github.com/TudorAndrei/ste-cli>,
//! MIT, Copyright (c) 2026 Tudor Andrei Dumitrascu): its rule case tables and
//! its corpus in `tests/data/ste-cli`. ste-cli gives the rules as
//! "STE-1.1"; the reports here give "1.1".

use std::fs;
use std::path::Path;

use awm_core::spec::{SteSpec, TextFormat, WritingType};
use awm_ste::check::{CheckOptions, Checker, PreferredName};
use awm_ste::extract::Alternative;
use awm_ste::{Dictionary, Entry, PartOfSpeech, Status};
use serde_json::Value;

fn empty() -> Dictionary {
    Dictionary::from_parts("00".into(), Vec::new(), Vec::new())
}

/// The invented dictionary of the corpus, in ste-cli's index format.
fn invented(path: &Path) -> Dictionary {
    let raw: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    let strings = |value: &Value| -> Vec<String> {
        value
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    let entries = raw["words"]
        .as_array()
        .unwrap()
        .iter()
        .map(|word| Entry {
            word: word["word"].as_str().unwrap().to_owned(),
            qualifier: None,
            part_of_speech: match word["pos"].as_str().unwrap() {
                "n" => PartOfSpeech::Noun,
                "v" => PartOfSpeech::Verb,
                "adj" => PartOfSpeech::Adjective,
                other => panic!("unknown part of speech {other}"),
            },
            status: if word["approved"].as_bool().unwrap() {
                Status::Approved
            } else {
                Status::NotApproved
            },
            forms: strings(&word["forms"]),
            meanings: Vec::new(),
            alternatives: strings(&word["alternatives"])
                .into_iter()
                .map(|alternative| Alternative {
                    text: alternative.to_uppercase(),
                    word: alternative,
                    part_of_speech: None,
                    technical: false,
                    examples: Vec::new(),
                })
                .collect(),
            help: Vec::new(),
            examples: Vec::new(),
            page: 0,
        })
        .collect();
    Dictionary::from_parts("invented".into(), entries, Vec::new())
}

struct Case {
    dictionary: Dictionary,
    nouns: Vec<String>,
    verbs: Vec<String>,
    options: CheckOptions,
}

impl Default for Case {
    fn default() -> Self {
        Self {
            dictionary: empty(),
            nouns: Vec::new(),
            verbs: Vec::new(),
            options: CheckOptions::default(),
        }
    }
}

/// The (rule, text) of each finding, in text order.
fn findings(text: &str, case: &Case) -> Vec<(String, String)> {
    let spec = SteSpec {
        text: text.to_owned(),
        format: TextFormat::Markdown,
        writing: WritingType::Auto,
        technical_nouns: case.nouns.clone(),
        technical_verbs: case.verbs.clone(),
    };
    let report = Checker::new(64).check(&case.dictionary, &spec, &case.options);
    report
        .issues
        .into_iter()
        .map(|issue| {
            let span = &text[issue.span.start_byte..issue.span.end_byte];
            (
                issue.rule,
                span.split_whitespace().collect::<Vec<_>>().join(" "),
            )
        })
        .collect()
}

fn rule(id: &str) -> String {
    id.trim_start_matches("STE-").to_owned()
}

fn naming() -> Vec<PreferredName> {
    vec![
        PreferredName {
            name: "config file".into(),
            instead: vec!["settings file".into(), "configuration file".into()],
        },
        PreferredName {
            name: "pump".into(),
            instead: vec!["frammis".into()],
        },
    ]
}

/// Findings that need the tagger in corpus files that ste-cli labels for
/// its word checks only, without its grammar analyzer.
const TAGGER_FINDINGS: &[(&str, &str, &str)] = &[
    // The caution starts with a description.
    (
        "structure.md",
        "7.2",
        "CAUTION:** A high voltage can damage the unit.",
    ),
    // "and then start the pump" is a second instruction in the step.
    ("words.md", "5.2", "start"),
];

#[test]
fn corpus() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/ste-cli");
    let mut failures = Vec::new();
    for group in ["valid", "invalid"] {
        let mut paths: Vec<_> = fs::read_dir(root.join(group))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        paths.sort();
        for path in paths
            .into_iter()
            .filter(|p| p.extension().is_some_and(|e| e == "md"))
        {
            let label = path.with_extension("expected.json");
            let raw: Value = fs::read_to_string(&label)
                .map_or(Value::Null, |text| serde_json::from_str(&text).unwrap());
            let list = |key: &str| -> Vec<String> {
                raw[key]
                    .as_array()
                    .map(|a| a.iter().map(|v| v.as_str().unwrap().to_owned()).collect())
                    .unwrap_or_default()
            };
            let mut case = Case {
                nouns: list("allow_nouns"),
                verbs: list("allow_verbs"),
                ..Case::default()
            };
            if let Some(dictionary) = raw["dictionary"].as_str() {
                case.dictionary = invented(&label.parent().unwrap().join(dictionary));
            }
            if raw["mode"].as_str() == Some("strict") {
                case.options.min_confidence = 0.0;
            }
            case.options.max_noun_words = raw["max_noun_words"].as_u64().map_or(0, |n| n as usize);
            if let Some(prefer) = raw["prefer"].as_object() {
                case.options.preferred_names = prefer
                    .iter()
                    .map(|(name, instead)| PreferredName {
                        name: name.clone(),
                        instead: instead
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|v| v.as_str().unwrap().to_owned())
                            .collect(),
                    })
                    .collect();
            }
            let mut want: Vec<(String, String)> = raw["expect"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|e| {
                            (
                                rule(e["rule_id"].as_str().unwrap()),
                                e["text"].as_str().unwrap_or_default().to_owned(),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            if raw["analyze"].as_bool() != Some(true) {
                let name = path.file_name().unwrap().to_str().unwrap();
                want.extend(
                    TAGGER_FINDINGS
                        .iter()
                        .filter(|(file, _, _)| *file == name && group == "invalid")
                        .map(|(_, rule, text)| ((*rule).to_owned(), (*text).to_owned())),
                );
            }
            let text = fs::read_to_string(&path).unwrap();
            let mut unexpected = Vec::new();
            for (rule, found) in findings(&text, &case) {
                match want
                    .iter()
                    .position(|(r, t)| *r == rule && (t.is_empty() || *t == found))
                {
                    Some(n) => {
                        want.remove(n);
                    }
                    None => unexpected.push((rule, found)),
                }
            }
            if !want.is_empty() || !unexpected.is_empty() {
                failures.push(format!(
                    "{}: missing {want:?}, unexpected {unexpected:?}",
                    path.display()
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// (name, rule, text, findings): the verb cases, with every finding of every
/// rule.
/// The (rule, text) of a finding.
type Expected = (&'static str, &'static str);

const VERB_CASES: &[(&str, &str, &[Expected])] = &[
    (
        "perfect/present-perfect-passive",
        "The file has been sent to the server.",
        &[("3.4", "has been sent")],
    ),
    (
        "perfect/past-perfect",
        "The task had gone to the queue.",
        &[("3.4", "had gone")],
    ),
    (
        "perfect/present-perfect",
        "We have written the report.",
        &[("3.4", "have written")],
    ),
    (
        "perfect/have-to-is-not-perfect",
        "You have to start the pump.",
        &[],
    ),
    (
        "progressive/simple",
        "The server is running.",
        &[("3.5", "is running")],
    ),
    (
        "progressive/with-adverb",
        "The server is still running.",
        &[("3.5", "is still running")],
    ),
    (
        "progressive/negated",
        "The parser was not reading the file.",
        &[("3.5", "was not reading")],
    ),
    (
        "progressive/noun-is-not-progressive",
        "The result is nothing.",
        &[],
    ),
    (
        "passive/with-agent",
        "The file was sent by the parser.",
        &[("3.6", "was sent")],
    ),
    (
        "passive/perfect-with-agent",
        "The file has been read by the parser.",
        &[("3.4", "has been read"), ("3.6", "been read")],
    ),
    (
        "passive/regular-participle",
        "The report was approved.",
        &[("3.6", "was approved")],
    ),
    ("adjectival/configured", "The service is configured.", &[]),
    ("adjectival/enabled", "The webhook is enabled.", &[]),
    ("adjectival/closed", "The valve is closed.", &[]),
    (
        "adjectival/agent-makes-it-passive",
        "The valve is closed by the operator.",
        &[("3.6", "is closed")],
    ),
    (
        "phrasal/base-form",
        "Carry out the test.",
        &[("9.3", "Carry out")],
    ),
    (
        "phrasal/third-person",
        "The system carries out the test.",
        &[("9.3", "carries out")],
    ),
    (
        "phrasal/past-form",
        "The operator carried out the test.",
        &[("9.3", "carried out")],
    ),
    (
        "phrasal/ing-form",
        "The operator is carrying out the test.",
        &[("3.5", "is carrying"), ("9.3", "carrying out")],
    ),
    (
        "phrasal/two-word-particle",
        "Get rid of the old file.",
        &[("9.3", "Get rid of")],
    ),
    (
        "phrasal/shut-down",
        "Shut down the computer.",
        &[("9.3", "Shut down")],
    ),
    (
        "phrasal/look-up",
        "Look up the key in the table.",
        &[("9.3", "Look up")],
    ),
    (
        "phrasal/go-down",
        "The service goes down when the disk is full.",
        &[("9.3", "goes down")],
    ),
    (
        "phrasal/come-back",
        "The server came back after the restart.",
        &[("9.3", "came back")],
    ),
    (
        "phrasal/throw-away",
        "Throw away the old logs.",
        &[("9.3", "Throw away")],
    ),
    ("phrasal/up-to-a-number", "Show up to 10 results.", &[]),
    (
        "phrasal/up-to-a-number-word",
        "Give up to five seconds.",
        &[],
    ),
    (
        "clean/imperative",
        "Start the pump. Then open the valve.",
        &[],
    ),
];

#[test]
fn verb_cases() {
    let mut failures = Vec::new();
    for (name, text, want) in VERB_CASES {
        let got = findings(text, &Case::default());
        let want: Vec<(String, String)> = want
            .iter()
            .map(|(r, t)| ((*r).to_owned(), (*t).to_owned()))
            .collect();
        if got != want {
            failures.push(format!("{name}: got {got:?}, want {want:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// What a structure or syntax case expects of one rule.
enum Want {
    Count(usize),
    /// The text of the one finding, or no finding for "".
    Text(&'static str),
}

/// (name, rule, text, expectation, with the preferred names).
const STRUCTURE_CASES: &[(&str, &str, &str, Want, bool)] = &[
    (
        "the condition comes after the command",
        "5.4",
        "1. Set the switch to NORMAL when the light comes on.\n",
        Want::Count(1),
        false,
    ),
    (
        "the condition comes first",
        "5.4",
        "1. When the light comes on, set the switch to NORMAL.\n",
        Want::Count(0),
        false,
    ),
    (
        "an \"if\" condition after the command",
        "5.4",
        "1. Disconnect the drive from the gearbox if it does not operate correctly.\n",
        Want::Count(1),
        false,
    ),
    (
        "an \"if\" condition first",
        "5.4",
        "1. If the drive does not operate correctly, disconnect it from the gearbox.\n",
        Want::Count(0),
        false,
    ),
    (
        "a clause verb takes the \"if\"",
        "5.4",
        "1. Check if the valve is open.\n",
        Want::Count(0),
        false,
    ),
    (
        "a clause verb with more words",
        "5.4",
        "1. Verify if the pressure of the tank is correct.\n",
        Want::Count(0),
        false,
    ),
    (
        "a time phrase and no clause",
        "5.4",
        "1. Close the valve after the test.\n",
        Want::Count(0),
        false,
    ),
    (
        "\"while\" with a gerund",
        "5.4",
        "1. Read the report while investigating one failure of the run.\n",
        Want::Count(0),
        false,
    ),
    (
        "\"while\" with a contrast",
        "5.4",
        "1. Use the prefix match while exact lookup keeps the raw string.\n",
        Want::Count(0),
        false,
    ),
    (
        "\"unless\" is a condition",
        "5.4",
        "1. Copy the assets of the module unless the generator includes them.\n",
        Want::Count(1),
        false,
    ),
    (
        "descriptive text keeps its order",
        "5.4",
        "The tool writes the report when the run is complete.\n",
        Want::Count(0),
        false,
    ),
    (
        "a note keeps its order",
        "5.4",
        "1. **NOTE:** The tool writes the report when the run is complete.\n",
        Want::Count(0),
        false,
    ),
    (
        "a short first phrase",
        "5.4",
        "1. Start if the light is on.\n",
        Want::Count(0),
        false,
    ),
    (
        "an infinitive takes the condition",
        "5.4",
        "1. Use the flag to read the report and to stop when you have enough.\n",
        Want::Count(0),
        false,
    ),
    (
        "a value in capital letters is not an infinitive",
        "5.4",
        "1. Set the switch to NORMAL when the light comes on.\n",
        Want::Count(1),
        false,
    ),
    (
        "a note with an instruction",
        "5.5",
        "**NOTE:** You must disconnect the power.\n",
        Want::Count(1),
        false,
    ),
    (
        "a note with information",
        "5.5",
        "**NOTE:** The capacitor keeps a charge.\n",
        Want::Count(0),
        false,
    ),
    (
        "a note with a negative command",
        "5.5",
        "**NOTE:** Do not touch the surface.\n",
        Want::Count(1),
        false,
    ),
    (
        "an instruction outside a note",
        "5.5",
        "You must disconnect the power.\n",
        Want::Count(0),
        false,
    ),
    (
        "a warning can hold an instruction",
        "5.5",
        "**WARNING:** You must disconnect the power. It holds a charge.\n",
        Want::Count(0),
        false,
    ),
    (
        "a warning with no explanation",
        "7.3",
        "**WARNING:** Do not touch the surface.\n",
        Want::Count(1),
        false,
    ),
    (
        "a warning with an explanation",
        "7.3",
        "**WARNING:** Do not touch the surface. The surface is hot and it can burn your skin.\n",
        Want::Count(0),
        false,
    ),
    (
        "a note is not a safety instruction",
        "7.3",
        "**NOTE:** The surface is hot.\n",
        Want::Count(0),
        false,
    ),
    (
        "a tip is not a safety instruction",
        "7.3",
        "**TIP:** Use the other tool.\n",
        Want::Count(0),
        false,
    ),
    (
        "a note that tells of damage",
        "7.1",
        "**NOTE:** A high voltage can damage the unit.\n",
        Want::Text("damage"),
        false,
    ),
    (
        "an alert of GitHub",
        "7.1",
        "> [!IMPORTANT]\n> This step can cause data loss.\n",
        Want::Text("data"),
        false,
    ),
    (
        "a tip that tells of an injury",
        "7.1",
        "Tip: The blade can cause an injury.\n",
        Want::Text("injury"),
        false,
    ),
    (
        "one finding for each block",
        "7.1",
        "**NOTE:** It can damage the unit. It can destroy the fuse.\n",
        Want::Text("damage"),
        false,
    ),
    (
        "a note with no risk",
        "7.1",
        "**NOTE:** The capacitor keeps a charge.\n",
        Want::Text(""),
        false,
    ),
    (
        "a caution gives the level",
        "7.1",
        "**CAUTION:** A high voltage can damage the unit.\n",
        Want::Text(""),
        false,
    ),
    (
        "a warning gives the level",
        "7.1",
        "WARNING: The blade can cause an injury.\n",
        Want::Text(""),
        false,
    ),
    (
        "text outside a label",
        "7.1",
        "A high voltage can damage the unit.\n",
        Want::Text(""),
        false,
    ),
    (
        "each item starts with a small letter",
        "4.3",
        "- open the valve of the pump\n- start the pump of the system\n",
        Want::Count(0),
        false,
    ),
    (
        "each item starts with a capital letter",
        "4.3",
        "- Open the valve of the pump\n- Start the pump of the system\n",
        Want::Count(0),
        false,
    ),
    (
        "one item of three is different",
        "4.3",
        "- Open the valve of the pump\n- Start the pump of the system\n- close the valve of the tank\n",
        Want::Count(1),
        false,
    ),
    (
        "a short item is not a sentence",
        "4.3",
        "- go\n- stop\n",
        Want::Count(0),
        false,
    ),
    (
        "a paragraph is not a list",
        "4.3",
        "open the valve of the pump\n",
        Want::Count(0),
        false,
    ),
    (
        "two lists do not join",
        "4.3",
        "- Open the valve of the pump\n\nSome text between them here.\n\n- close the valve of the tank\n",
        Want::Count(0),
        false,
    ),
    (
        "code between the two words",
        "3.6",
        "The command is `scripts/release.sh`, exposed through the API.\n",
        Want::Count(0),
        false,
    ),
    (
        "a link between the two words",
        "3.6",
        "The result is [the report](http://example.com), signed by the team.\n",
        Want::Count(0),
        false,
    ),
    (
        "nothing between the two words",
        "3.6",
        "The report is signed by the team.\n",
        Want::Count(1),
        false,
    ),
    (
        "an adverb between the two words",
        "3.6",
        "The report is carefully signed by the team.\n",
        Want::Count(1),
        false,
    ),
    (
        "each item starts with a digit",
        "4.3",
        "- 0.4.0 gives the new parser\n- 0.3.0 gives the first rules\n- fix the count of words\n",
        Want::Count(0),
        false,
    ),
    (
        "each item starts with a mark",
        "4.3",
        "- (a) open the valve of the pump\n- (b) start the pump of the system\n",
        Want::Count(0),
        false,
    ),
    (
        "a digit item does not change the letter items",
        "4.3",
        "- 3 of the tests are new\n- Open the valve of the pump\n- Start the pump of the system\n",
        Want::Count(0),
        false,
    ),
    (
        "the name to use gives no finding",
        "1.11",
        "Open the config file.\n",
        Want::Count(0),
        true,
    ),
    (
        "a second name for the same item",
        "1.11",
        "Open the settings file.\n",
        Want::Count(1),
        true,
    ),
    (
        "a third name for the same item",
        "1.11",
        "Open the configuration file.\n",
        Want::Count(1),
        true,
    ),
    (
        "two names in one document",
        "1.11",
        "Open the settings file. Then read the configuration file.\n",
        Want::Count(2),
        true,
    ),
    (
        "a name of one word",
        "1.11",
        "Start the frammis.\n",
        Want::Count(1),
        true,
    ),
    (
        "the letter case does not matter",
        "1.11",
        "Open the Settings File.\n",
        Want::Count(1),
        true,
    ),
    (
        "a name that is not in the config",
        "1.11",
        "Open the report file.\n",
        Want::Count(0),
        true,
    ),
];

/// ste-cli runs these with a recorded parse; here the tagger reads them.
const SYNTAX_CASES: &[(&str, &str, &str, usize)] = &[
    (
        "a command verb starts the step",
        "5.3",
        "1. Open the valve.\n",
        0,
    ),
    (
        "one description in a list of steps",
        "5.3",
        "1. Open the valve.\n2. Start the pump.\n3. Installation of the pump is necessary.\n",
        1,
    ),
    (
        "a numbered list of requirements is not a procedure",
        "5.3",
        "1. Installation of the pump is necessary.\n2. Removal of the valve is necessary.\n",
        0,
    ),
    (
        "one item alone gives no majority",
        "5.3",
        "1. Installation of the pump is necessary.\n",
        0,
    ),
    (
        "a condition comes first, and the command follows",
        "5.3",
        "1. When the light comes on, set the switch.\n",
        0,
    ),
    (
        "descriptive text is not an instruction",
        "5.3",
        "The operator opens the valve.\n",
        0,
    ),
    (
        "three words are inside the limit",
        "2.1",
        "The pump control unit is on the left.\n",
        0,
    ),
    (
        "five words are more than the limit",
        "2.1",
        "The engine fuel pump control unit is here.\n",
        1,
    ),
    (
        "a name of many words is one unit",
        "2.1",
        "The Aerospace Security Defence Industries Association is here.\n",
        0,
    ),
    (
        "an \"-ing\" verb in a clause",
        "3.5",
        "Before starting the pump, open the valve.\n",
        1,
    ),
    (
        "an \"-ing\" word that modifies a noun",
        "3.5",
        "The operating manual is here.\n",
        0,
    ),
    (
        "an \"-ing\" noun with a determiner",
        "3.5",
        "Make each warning an error.\n",
        0,
    ),
    (
        "an \"-ing\" noun after a possessive",
        "3.5",
        "Stop the pump before its cleaning.\n",
        0,
    ),
    (
        "a progressive form belongs to the verb rule",
        "3.5",
        "The pump is running.\n",
        1,
    ),
];

#[test]
fn structure_cases() {
    let mut failures = Vec::new();
    for (name, rule, text, want, with_names) in STRUCTURE_CASES {
        let case = Case {
            options: CheckOptions {
                preferred_names: if *with_names { naming() } else { Vec::new() },
                ..CheckOptions::default()
            },
            ..Case::default()
        };
        let got: Vec<String> = findings(text, &case)
            .into_iter()
            .filter(|(r, _)| r == rule)
            .map(|(_, t)| t)
            .collect();
        let pass = match want {
            Want::Count(n) => got.len() == *n,
            Want::Text("") => got.is_empty(),
            Want::Text(t) => got == [*t],
        };
        if !pass {
            failures.push(format!("{name}: got {got:?}"));
        }
    }
    for (name, rule, text, want) in SYNTAX_CASES {
        let got: Vec<String> = findings(text, &Case::default())
            .into_iter()
            .filter(|(r, _)| r == rule)
            .map(|(_, t)| t)
            .collect();
        if got.len() != *want {
            failures.push(format!("{name}: got {got:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
