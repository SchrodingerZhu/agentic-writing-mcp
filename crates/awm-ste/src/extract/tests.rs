use super::*;

fn fixture() -> Dictionary {
    Dictionary::from_pdf(&fixture::specification_pdf()).expect("the fixture extracts")
}

fn entry<'a>(dictionary: &'a Dictionary, word: &str) -> &'a Entry {
    match dictionary.lookup(word) {
        [entry] => entry,
        other => panic!("expected one entry for {word:?}, found {other:?}"),
    }
}

fn example(ste: &str, non_ste: Option<&str>) -> Example {
    Example {
        ste: ste.into(),
        non_ste: non_ste.map(Into::into),
    }
}

#[test]
fn approved_verb_with_forms_meanings_and_help() {
    let dictionary = fixture();
    let flurb = entry(&dictionary, "Flurbed");
    assert_eq!(flurb.word, "flurb");
    assert_eq!(flurb.part_of_speech, PartOfSpeech::Verb);
    assert!(flurb.is_approved());
    assert_eq!(flurb.forms, ["flurbs", "flurbed"]);
    assert_eq!(flurb.help, ["No forms."]);
    assert_eq!(
        flurb.meanings,
        [
            Meaning {
                text: "To move a zorch with a glim".into(),
                examples: vec![example("FLURB THE ZORCH.", None)],
            },
            Meaning {
                text: "To be a flurb".into(),
                examples: vec![
                    example("THE GLIM FLURBS.", None),
                    example("THE ZORCH FLURBED", None),
                ],
            },
        ]
    );
}

#[test]
fn word_that_is_not_approved_with_alternatives_and_help() {
    let dictionary = fixture();
    let word = entry(&dictionary, "glimmerous");
    assert_eq!(word.status, Status::NotApproved);
    assert_eq!(word.part_of_speech, PartOfSpeech::Adjective);
    let alternatives: Vec<_> = word
        .alternatives
        .iter()
        .map(|a| (a.word.as_str(), a.part_of_speech, a.technical))
        .collect();
    assert_eq!(
        alternatives,
        [
            ("bright", Some(PartOfSpeech::Adjective), false),
            ("zorch", Some(PartOfSpeech::Noun), true),
        ]
    );
    assert_eq!(
        word.alternatives[0].examples,
        [example(
            "THE GLIM IS BRIGHT.",
            Some("The glim is glimmerous.")
        )]
    );
    assert_eq!(word.help, ["Be accurate."]);
    assert_eq!(
        word.examples,
        [example("GIVE THE VALUE.", Some("It is glimmerous."))]
    );
}

#[test]
fn alternatives_for_other_meanings_wrapped_words_and_phrases() {
    let dictionary = fixture();
    let zorch = entry(&dictionary, "zorch");
    assert_eq!(zorch.meanings.len(), 1);
    assert_eq!(zorch.alternatives.len(), 1);
    assert_eq!(zorch.alternatives[0].word, "glim");
    assert_eq!(zorch.help, ["For other meanings, use:"]);

    let wibble = entry(&dictionary, "wibble of");
    assert_eq!(wibble.part_of_speech, PartOfSpeech::Preposition);
    assert!(wibble.is_approved());

    let phrase = entry(&dictionary, "frob as");
    assert_eq!(phrase.part_of_speech, PartOfSpeech::Other);
    assert_eq!(phrase.status, Status::NotApproved);
    assert_eq!(phrase.alternatives[0].word, "for frob");

    let words: Vec<_> = dictionary.entries().map(|e| e.word.as_str()).collect();
    assert_eq!(
        words,
        ["flurb", "frob as", "glimmerous", "wibble of", "zorch"]
    );
}

#[test]
fn rule_index() {
    let dictionary = fixture();
    let rules: Vec<_> = dictionary
        .rules()
        .iter()
        .map(|r| (r.id.as_str(), r.title.as_str()))
        .collect();
    assert_eq!(
        rules,
        [
            (
                "1.1",
                "Flurb each zorch that is:\n- Glimmerous\n- Not wibbled."
            ),
            (
                "1.2",
                "Do not frob a zorch when you can flurb it, and do not wibble it."
            ),
            ("2.1", "Frob only on a word-for-word basis."),
        ]
    );
}

#[test]
fn serialization_round_trip() {
    let dictionary = fixture();
    let json = serde_json::to_string(&dictionary).expect("serializes");
    let back: Dictionary = serde_json::from_str(&json).expect("deserializes");
    assert_eq!(back, dictionary);
    assert_eq!(back.lookup("flurbs").len(), 1);
    let bytes = postcard::to_allocvec(&dictionary).expect("serializes");
    let back: Dictionary = postcard::from_bytes(&bytes).expect("deserializes");
    assert_eq!(back, dictionary);
}

#[test]
fn stated_totals() {
    assert!(check_total("words", 103, Some(100), 0.05).is_ok());
    assert!(matches!(
        check_total("words", 106, Some(100), 0.05),
        Err(ExtractError::CountMismatch {
            found: 106,
            stated: 100,
            ..
        })
    ));
    assert!(check_total("rules", 3, Some(3), 0.0).is_ok());
    assert!(check_total("rules", 2, Some(3), 0.0).is_err());
    assert!(matches!(
        check_total("rules", 3, None, 0.0),
        Err(ExtractError::Layout(_))
    ));
}

#[test]
fn not_a_pdf() {
    assert!(matches!(
        Dictionary::from_pdf(b"not a pdf"),
        Err(ExtractError::Pdf(_))
    ));
}

/// Extracts the user's copy of the specification, when `AWM_STE_PDF` names
/// it. The assertions check structure only, so that no text of the
/// specification is part of this crate.
#[test]
fn specification_pdf() {
    let Some(path) = std::env::var_os("AWM_STE_PDF") else {
        eprintln!("AWM_STE_PDF is not set; skipped");
        return;
    };
    let pdf = std::fs::read(&path).expect("AWM_STE_PDF is readable");
    // `from_pdf` fails when the counts do not agree with the stated totals.
    let dictionary = Dictionary::from_pdf(&pdf).expect("the specification extracts");

    let entries: Vec<_> = dictionary.entries().collect();
    let approved = entries.iter().filter(|e| e.is_approved()).count();
    eprintln!(
        "{approved} approved and {} not approved entries, {} rules",
        entries.len() - approved,
        dictionary.rules().len()
    );
    for entry in &entries {
        if entry.is_approved() {
            assert!(!entry.meanings.is_empty(), "no meaning: {}", entry.word);
        } else {
            assert!(
                !entry.alternatives.is_empty() || !entry.help.is_empty(),
                "no alternative or help: {}",
                entry.word
            );
        }
        assert!(entry.all_examples().all(|e| !e.ste.is_empty()));
        for form in &entry.forms {
            assert!(dictionary.lookup(form).contains(entry));
        }
    }
    let ids: std::collections::BTreeSet<_> = dictionary.rules().iter().map(|r| &r.id).collect();
    assert_eq!(ids.len(), dictionary.rules().len());
    assert!(dictionary.rules().iter().all(|r| !r.title.is_empty()));

    let json = serde_json::to_string(&dictionary).expect("serializes");
    let back: Dictionary = serde_json::from_str(&json).expect("deserializes");
    assert_eq!(back, dictionary);
}
