# ASD-STE100 check

ASD-STE100 Simplified Technical English is a controlled language for
technical documentation. It has two parts: a dictionary, which approves a
small set of general words, each with one part of speech and one meaning,
and writing rules, which limit sentence length, verb forms, the structure of
procedures and more. The check reports where a text breaks the dictionary
or a rule that a program can test, and gives the approved alternatives.

The specification is copyrighted and is not part of this project. The check
reads the dictionary, the rule numbers and the rule titles from your copy of
the Issue 9 PDF. Findings cite rules by number; read the rule in your copy for
its full text.

## How the dictionary is read

The server sends the PDF to the CPU workers, which read the dictionary table
from it: each entry's word, its part of speech, whether it is approved, its
approved meaning or the approved words to use instead, and the examples. The
PDF states how many approved and non-approved words the dictionary has, and
the extraction fails if its counts differ. The extracted dictionary is cached
by the hash of the PDF and the version of the extractor.

## How a text is checked

1. **Prose.** Markdown and LaTeX are reduced to prose. Commands, comments,
   code blocks, HTML and link targets are left out; inline code, math and
   citations hold a place in their sentence. Every character keeps its
   position in the source, so each finding points at a line and column of the
   file you submitted.
2. **Units.** The prose is split into paragraphs, lists, headings and
   tables. Each unit is checked on its own, and its findings are cached by the
   hash of the unit, the dictionary and the request's options. After an edit,
   only the changed units are checked again.
3. **Sentences and parts of speech.** Each unit is split into sentences and
   each word is tagged with its part of speech by the rule-based tagger of the
   Harper grammar checker. A word may take only the parts of speech that
   Harper's word list or the STE dictionary gives it; a word that neither
   knows, such as the name of a tool, is tagged from its context and its
   ending.
4. **Checks.** The checks below read the words, their tags and their order.
   Each finding has a confidence; findings below 0.6 are left out.

The report lists the issues in text order, with the rule, the span, a
message, a suggestion and the approved alternatives. It also counts the
issues per rule and gives sentence-length statistics and the share of
sentences without an issue.

## What is checked

| Rule | What the check finds |
|---|---|
| 1.1 | Words and word groups that the dictionary does not approve, with the approved words to use instead. |
| 1.2 | An approved word used as a part of speech that the dictionary does not approve for it. |
| 1.3 | Words that the dictionary approves with one meaning only, while they also have other common meanings. These are reported for you to verify, with the approved meaning attached. |
| 1.4 | Comparative and superlative forms of an adjective that its entry does not list. |
| 1.7 | A technical noun of your glossary used as a verb. |
| 1.13 | A technical verb of your glossary used as a noun. |
| 1.14 | British spellings, including those that depend on the part of speech, such as the noun "licence". |
| 2.1 | Noun clusters of more than three words. |
| 3.1 | Verb forms that the verb's entry does not list. |
| 3.2 | Modal constructions that make a verb form outside the approved tenses, such as a conditional with "would". |
| 3.3 | A past participle used as the verb of a shortened clause, as in "the file created by the tool". |
| 3.4 | Perfect tenses, such as "has been sent". |
| 3.5 | "-ing" verb forms: progressive tenses and "-ing" words that start a clause. |
| 3.6 | The passive voice. |
| 3.7 | A noun for an action with an empty verb, such as "perform an installation" for "install". |
| 4.2 | Contracted verb forms. |
| 4.3 | Items of a vertical list that start in different ways. |
| 5.1 | Sentences longer than 20 words (procedural writing) or 25 words (descriptive writing), and text in parentheses longer than that. |
| 5.2 | A step that gives more than one instruction. |
| 5.3 | A step that is not a command, in a procedure whose other steps are commands. |
| 5.4 | A step that gives its condition after the command. |
| 5.5 | A note that gives an instruction. |
| 6.6 | Paragraphs of more than six sentences. |
| 7.1 | A risk under a safety label that gives no level of risk, or a lower one. |
| 7.2 | A safety instruction that starts with a description instead of a command. |
| 7.3 | A safety instruction that does not say what the risk is. |
| 8.1 | Semicolons. |
| 8.2 | Two words that modify a noun as one unit without a hyphen. |
| 9.3 | Phrasal verbs, joined or split by their object, such as "turn the pump off". |
| GR-6 | Latin abbreviations such as "e.g." and "i.e.". |

The writing type sets the length limit of rule 5.1. `procedural` applies 20
words to every sentence, `descriptive` applies 25, and `auto` (the default)
applies 20 to instructions outside notes and 25 to the other sentences. A name of
several words counts as one word.

Two checks are present but report nothing yet, because requests do not carry
their settings: rule 1.9, which needs a limit on the number of words in a
technical name, and rule 1.11, which needs the preferred name of each item.
The check for an omitted article (also rule 4.2) is left out by the minimum
confidence, because its precision on real text was below 0.9.

## What is left to the reader

Many rules are about meaning, intent and organisation, which a program cannot
judge from the words: whether a word is used in its approved meaning, whether
a technical name is the right one, whether a description puts the most
important information first, or whether a text is clear to its readers. The
check does not report these rules. Read them in your copy of the
specification and apply them yourself.

The checks that the table lists also depend on the part-of-speech tags, and
some sentences are tagged wrongly, so a finding can be wrong and a break of a
rule can go unreported. Each finding carries a confidence, a rough estimate
of how often that kind of finding is right. Rule 1.3 findings say only that a
word has a restricted meaning; you decide whether the text uses that meaning.

## Glossaries

The dictionary approves general words only. Every field also needs its own
technical nouns and verbs, which the specification lets you add. Pass them
with each request: `technical_nouns` and `technical_verbs` in `check_ste`, or
`--noun` and `--verb` with `awm submit ste`. A glossary entry can be a word
group, such as "pressure gauge", and matches in any case.

Glossary words are accepted by rule 1.1. Rules 1.7 and 1.13 then check that
each one is used as its part of speech: a technical noun as a noun, a
technical verb as a verb. When the check reports a technical word of your
field as not approved, add it to the glossary rather than rewriting the
sentence around it.

## Evaluation

The specification gives examples of each rule in pairs: a text that does not
follow the rule and the same text in STE. A test reads these examples from
your copy of the PDF, checks both sides and prints how often each side gets a
finding, per rule. It runs only when the environment variable `AWM_STE_PDF`
names the PDF:

```sh
AWM_STE_PDF=/path/to/ASD-STE100.pdf \
  nix develop -c cargo test -p awm-ste --test check_evaluation -- --nocapture
```
