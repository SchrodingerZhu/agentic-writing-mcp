//! Word tables of the checks. They are English word lists of this project,
//! not the ASD-STE100 dictionary, which the user supplies.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

type Set = LazyLock<HashSet<&'static str>>;
type Map = LazyLock<HashMap<&'static str, &'static str>>;

macro_rules! set {
    ($($word:literal),* $(,)?) => {
        LazyLock::new(|| HashSet::from([$($word),*]))
    };
}

macro_rules! map {
    ($($key:literal => $value:literal),* $(,)?) => {
        LazyLock::new(|| HashMap::from([$(($key, $value)),*]))
    };
}

pub static BE_FORMS: Set = set!["be", "was", "were", "are", "is", "am", "being", "been"];

pub static PERFECT_AUX: Set = set!["had", "has", "have"];

pub static INTERRUPTERS: Set = set![
    "again", "already", "also", "always", "even", "ever", "just", "never", "not", "now", "often",
    "only", "soon", "still", "then", "yet",
];

pub static IRREGULAR_PARTICIPLES: Map = map![
    "been" => "be", "begun" => "begin", "bent" => "bend", "bought" => "buy", "bound" => "bind",
    "broken" => "break", "brought" => "bring", "built" => "build", "caught" => "catch",
    "chosen" => "choose", "come" => "come", "cut" => "cut", "done" => "do", "drawn" => "draw",
    "driven" => "drive", "eaten" => "eat", "fallen" => "fall", "fed" => "feed", "felt" => "feel",
    "flown" => "fly", "forgotten" => "forget", "found" => "find", "given" => "give",
    "gone" => "go", "got" => "get", "gotten" => "get", "grown" => "grow", "held" => "hold",
    "hidden" => "hide", "hit" => "hit", "kept" => "keep", "known" => "know", "laid" => "lay",
    "led" => "lead", "left" => "leave", "lent" => "lend", "lost" => "lose", "made" => "make",
    "meant" => "mean", "met" => "meet", "paid" => "pay", "put" => "put", "read" => "read",
    "rebuilt" => "rebuild", "rewritten" => "rewrite", "run" => "run", "said" => "say",
    "seen" => "see", "sent" => "send", "set" => "set", "shown" => "show", "shut" => "shut",
    "sold" => "sell", "spent" => "spend", "split" => "split", "spoken" => "speak",
    "stolen" => "steal", "struck" => "strike", "sunk" => "sink", "taken" => "take",
    "taught" => "teach", "thought" => "think", "thrown" => "throw", "told" => "tell",
    "torn" => "tear", "understood" => "understand", "withdrawn" => "withdraw", "won" => "win",
    "worn" => "wear", "written" => "write",
];

pub static ADJECTIVAL_PARTICIPLES: Set = set![
    "allowed",
    "authorized",
    "based",
    "called",
    "closed",
    "configured",
    "connected",
    "damaged",
    "deprecated",
    "disabled",
    "disconnected",
    "documented",
    "enabled",
    "expected",
    "finished",
    "gone",
    "installed",
    "intended",
    "involved",
    "known",
    "limited",
    "located",
    "locked",
    "named",
    "needed",
    "permitted",
    "prepared",
    "protected",
    "related",
    "required",
    "reserved",
    "restricted",
    "supported",
    "unlocked",
    "used",
];

pub static ADJECTIVAL_ING: Set = set![
    "anything",
    "challenging",
    "confusing",
    "corresponding",
    "during",
    "engineering",
    "everything",
    "existing",
    "following",
    "interesting",
    "leading",
    "meaning",
    "misleading",
    "missing",
    "morning",
    "nothing",
    "outstanding",
    "pending",
    "promising",
    "remaining",
    "something",
    "spring",
    "string",
    "surprising",
    "thing",
    "willing",
];

/// The forms of the verbs of [`PHRASAL_VERBS`].
pub static VERB_FORMS: LazyLock<HashMap<&'static str, &'static [&'static str]>> =
    LazyLock::new(|| {
        HashMap::from([
            ("back", &["back", "backs", "backed", "backing"][..]),
            ("boot", &["boot", "boots", "booted", "booting"]),
            ("break", &["break", "breaks", "broke", "broken", "breaking"]),
            ("bring", &["bring", "brings", "brought", "bringing"]),
            ("carry", &["carry", "carries", "carried", "carrying"]),
            ("check", &["check", "checks", "checked", "checking"]),
            ("clean", &["clean", "cleans", "cleaned", "cleaning"]),
            ("come", &["come", "comes", "came", "coming"]),
            ("end", &["end", "ends", "ended", "ending"]),
            ("fall", &["fall", "falls", "fell", "fallen", "falling"]),
            ("figure", &["figure", "figures", "figured", "figuring"]),
            ("fill", &["fill", "fills", "filled", "filling"]),
            ("find", &["find", "finds", "found", "finding"]),
            ("free", &["free", "frees", "freed", "freeing"]),
            ("get", &["get", "gets", "got", "gotten", "getting"]),
            ("give", &["give", "gives", "gave", "given", "giving"]),
            ("go", &["go", "goes", "went", "gone", "going"]),
            ("hold", &["hold", "holds", "held", "holding"]),
            ("hook", &["hook", "hooks", "hooked", "hooking"]),
            ("keep", &["keep", "keeps", "kept", "keeping"]),
            ("look", &["look", "looks", "looked", "looking"]),
            ("make", &["make", "makes", "made", "making"]),
            ("pick", &["pick", "picks", "picked", "picking"]),
            ("point", &["point", "points", "pointed", "pointing"]),
            ("put", &["put", "puts", "putting"]),
            ("roll", &["roll", "rolls", "rolled", "rolling"]),
            ("run", &["run", "runs", "ran", "running"]),
            ("set", &["set", "sets", "setting"]),
            ("show", &["show", "shows", "showed", "shown", "showing"]),
            ("shut", &["shut", "shuts", "shutting"]),
            ("slow", &["slow", "slows", "slowed", "slowing"]),
            ("speed", &["speed", "speeds", "sped", "speeded", "speeding"]),
            ("spin", &["spin", "spins", "spun", "spinning"]),
            ("take", &["take", "takes", "took", "taken", "taking"]),
            ("tear", &["tear", "tears", "tore", "torn", "tearing"]),
            ("throw", &["throw", "throws", "threw", "thrown", "throwing"]),
            ("try", &["try", "tries", "tried", "trying"]),
            ("turn", &["turn", "turns", "turned", "turning"]),
            ("work", &["work", "works", "worked", "working"]),
            ("write", &["write", "writes", "wrote", "written", "writing"]),
        ])
    });

pub static BANNED_WORDS: Map = map![
    "additional" => "more", "aforementioned" => "the (name the item again)",
    "approximately" => "about", "ascertain" => "find", "assist" => "help", "attempt" => "try",
    "commence" => "start", "commences" => "starts", "comprise" => "have",
    "demonstrate" => "show", "endeavor" => "try", "endeavour" => "try", "facilitate" => "help",
    "initiate" => "start", "initiates" => "starts", "leverage" => "use", "numerous" => "many",
    "obtain" => "get", "possess" => "have", "purchase" => "buy", "sufficient" => "enough",
    "terminate" => "stop", "terminates" => "stops", "utilise" => "use", "utilization" => "use",
    "utilize" => "use", "utilizes" => "uses",
];

pub static DETERMINERS: Set = set![
    "a", "all", "an", "another", "any", "both", "current", "each", "empty", "every", "first",
    "full", "her", "his", "its", "last", "my", "new", "next", "no", "old", "one", "other", "our",
    "same", "some", "that", "the", "their", "these", "this", "those", "what", "which", "your",
];

pub static PHRASE_STOPPERS: Set = set![
    "also", "always", "and", "are", "be", "been", "being", "but", "can", "cannot", "could", "did",
    "do", "does", "if", "is", "may", "might", "must", "never", "not", "or", "please", "shall",
    "should", "then", "to", "was", "were", "when", "will", "would",
];

pub static CONTRACTION_EXPANSIONS: Map = map![
    "aren't" => "are not", "can't" => "cannot", "couldn't" => "could not",
    "didn't" => "did not", "doesn't" => "does not", "don't" => "do not", "hadn't" => "had not",
    "hasn't" => "has not", "haven't" => "have not", "here's" => "here is", "i'm" => "I am",
    "i've" => "I have", "isn't" => "is not", "it'll" => "it will", "it's" => "it is",
    "let's" => "let us", "mustn't" => "must not", "shouldn't" => "should not",
    "that's" => "that is", "there's" => "there is", "they'll" => "they will",
    "they're" => "they are", "they've" => "they have", "wasn't" => "was not",
    "we'll" => "we will", "we're" => "we are", "we've" => "we have", "weren't" => "were not",
    "what's" => "what is", "won't" => "will not", "wouldn't" => "would not",
    "you'll" => "you will", "you're" => "you are", "you've" => "you have",
];

pub static S_CONTRACTIONS: Set = set![
    "he's", "here's", "how's", "it's", "let's", "she's", "that's", "there's", "what's", "where's",
    "who's",
];

pub static CONDITION_WORDS: Set = set!["unless", "when", "if"];

pub static CLAUSE_VERBS: Set = set![
    "ask",
    "check",
    "confirm",
    "decide",
    "determine",
    "examine",
    "find",
    "identify",
    "know",
    "see",
    "tell",
    "test",
    "verify",
];

pub static CLAUSE_MARKERS: Set = set![
    "are", "be", "can", "comes", "did", "do", "does", "had", "has", "have", "is", "it", "must",
    "they", "was", "were", "will", "you",
];

pub static INSTRUCTION_WORDS: Set = set!["always", "do", "shall", "never", "must"];

pub static SAFETY_WORDS: Set = set!["danger", "warning", "caution"];

pub static RISK_WORDS: Set = set![
    "corrupt",
    "corruption",
    "corrupts",
    "damage",
    "damages",
    "dangerous",
    "death",
    "destroy",
    "destroys",
    "fatal",
    "hazard",
    "hazardous",
    "injure",
    "injuries",
    "injury",
];

/// The words of a risk to a person. "fatal" and "kill" are not here, because
/// software text uses them for an error and for a process.
pub static INJURY_WORDS: Set = set![
    "death", "deaths", "injure", "injured", "injures", "injuries", "injury", "lethal",
];

pub static BRITISH_SPELLINGS: Map = map![
    "aluminium" => "aluminum", "analyse" => "analyze", "analysed" => "analyzed",
    "analyses" => "analyzes", "behaviour" => "behavior", "behaviours" => "behaviors",
    "cancelled" => "canceled", "cancelling" => "canceling", "catalogue" => "catalog",
    "centre" => "center", "centred" => "centered", "centres" => "centers", "colour" => "color",
    "coloured" => "colored", "colours" => "colors", "customise" => "customize",
    "customised" => "customized", "defence" => "defense", "dialogue" => "dialog",
    "favour" => "favor", "favourite" => "favorite", "favours" => "favors", "fibre" => "fiber",
    "fibres" => "fibers", "grey" => "gray", "honour" => "honor", "initialise" => "initialize",
    "initialised" => "initialized", "jewellery" => "jewelry", "kerb" => "curb",
    "labelled" => "labeled", "labour" => "labor", "litre" => "liter", "litres" => "liters",
    "metre" => "meter", "metres" => "meters", "modelled" => "modeled",
    "modelling" => "modeling", "mould" => "mold", "neighbour" => "neighbor",
    "offence" => "offense", "organise" => "organize", "organised" => "organized",
    "programme" => "program", "recognise" => "recognize", "recognised" => "recognized",
    "signalled" => "signaled", "storey" => "story", "sulphur" => "sulfur",
    "theatre" => "theater", "travelled" => "traveled", "travelling" => "traveling",
    "tyre" => "tire", "tyres" => "tires",
];

/// British spellings that are correct for one part of speech only, with that
/// part of speech and the American form.
pub static POS_SPELLINGS: LazyLock<HashMap<&'static str, (Pos, &'static str)>> =
    LazyLock::new(|| {
        HashMap::from([
            ("licence", (Pos::Noun, "license")),
            ("licences", (Pos::Noun, "licenses")),
            ("practise", (Pos::Verb, "practice")),
            ("practised", (Pos::Verb, "practiced")),
            ("practises", (Pos::Verb, "practices")),
            ("practising", (Pos::Verb, "practicing")),
            ("dependant", (Pos::Noun, "dependent")),
            ("dependants", (Pos::Noun, "dependents")),
        ])
    });

/// An open word class that a check compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Pos {
    Noun,
    Verb,
    Adjective,
}

impl Pos {
    pub fn name(self) -> &'static str {
        match self {
            Pos::Noun => "noun",
            Pos::Verb => "verb",
            Pos::Adjective => "adjective",
        }
    }

    pub fn with_article(self) -> &'static str {
        match self {
            Pos::Noun => "a noun",
            Pos::Verb => "a verb",
            Pos::Adjective => "an adjective",
        }
    }
}

pub static LATIN_ABBREVIATIONS: Map = map![
    "cf" => "compare", "e.g" => "for example", "et.al" => "and others",
    "etc" => "and so on, or the full list", "i.e" => "that is", "n.b" => "note",
    "viz" => "namely", "vs" => "compared to",
];

pub static BANNED_PHRASES: &[(&[&str], &str)] = &[
    (&["in", "order", "to"], "to"),
    (&["prior", "to"], "before"),
    (&["subsequent", "to"], "after"),
    (&["due", "to", "the", "fact", "that"], "because"),
    (&["at", "this", "point", "in", "time"], "now"),
    (&["in", "the", "event", "that"], "if"),
    (&["with", "regard", "to"], "about"),
    (&["in", "conjunction", "with"], "with"),
    (&["a", "number", "of"], "some, or the exact number"),
    (&["is", "able", "to"], "can"),
    (&["are", "able", "to"], "can"),
];

pub static NOMINALIZATIONS: &[(&[&str], &str)] = &[
    (&["do", "a", "check", "of"], "check"),
    (&["do", "an", "inspection", "of"], "inspect"),
    (&["do", "a", "calculation", "of"], "calculate"),
    (&["do", "an", "analysis", "of"], "analyze"),
    (&["make", "an", "adjustment", "of"], "adjust"),
    (&["make", "an", "adjustment", "to"], "adjust"),
    (&["make", "a", "comparison", "of"], "compare"),
    (&["make", "a", "decision", "about"], "decide"),
    (&["make", "a", "selection", "of"], "select"),
    (&["make", "an", "examination", "of"], "examine"),
    (&["make", "use", "of"], "use"),
    (&["give", "an", "indication", "of"], "show"),
    (&["give", "an", "explanation", "of"], "explain"),
    (&["give", "a", "description", "of"], "describe"),
    (&["perform", "a", "test", "of"], "test"),
    (&["perform", "an", "installation", "of"], "install"),
    (&["is", "in", "operation"], "operates"),
];

/// A phrasal verb: its base, its particles, and the suggestion.
pub static PHRASAL_VERBS: &[(&str, &[&str], &str)] = &[
    ("back", &["up"], "Write \"make a backup\"."),
    ("boot", &["up"], "Write \"start\"."),
    ("break", &["down"], "Write \"stop\" or \"divide\"."),
    ("bring", &["up"], "Write \"start\" or \"show\"."),
    ("carry", &["out"], "Write \"do\" or \"obey\"."),
    ("check", &["out"], "Write \"examine\"."),
    ("clean", &["up"], "Write \"clean\" or \"remove\"."),
    ("come", &["back"], "Write \"return\"."),
    ("come", &["up", "with"], "Write \"make\" or \"find\"."),
    ("end", &["up"], "Write \"become\"."),
    (
        "fall",
        &["back"],
        "Write \"use\", and name the alternative.",
    ),
    ("figure", &["out"], "Write \"calculate\" or \"find\"."),
    ("fill", &["in"], "Write \"complete\" or \"write\"."),
    ("fill", &["out"], "Write \"complete\"."),
    ("find", &["out"], "Write \"find\" or \"learn\"."),
    ("free", &["up"], "Write \"release\"."),
    ("get", &["rid", "of"], "Write \"remove\"."),
    ("give", &["up"], "Write \"stop\"."),
    ("go", &["back"], "Write \"return\"."),
    ("go", &["down"], "Write \"decrease\" or \"stop\"."),
    ("go", &["through"], "Write \"examine\" or \"do\"."),
    ("go", &["up"], "Write \"increase\"."),
    ("hold", &["on"], "Write \"wait\"."),
    ("hook", &["up"], "Write \"connect\"."),
    ("keep", &["on"], "Write \"continue\"."),
    ("look", &["into"], "Write \"examine\"."),
    ("look", &["up"], "Write \"find\"."),
    ("make", &["up"], "Write \"assemble\" or \"prepare\"."),
    ("pick", &["up"], "Write \"lift\" or \"get\"."),
    ("point", &["out"], "Write \"show\"."),
    ("put", &["back"], "Write \"install\" or \"replace\"."),
    ("put", &["on"], "Write \"install\"."),
    ("roll", &["back"], "Write \"restore\"."),
    ("run", &["out", "of"], "Write \"use all\"."),
    (
        "set",
        &["up"],
        "Write \"install\", \"prepare\", or \"adjust\".",
    ),
    ("show", &["up"], "Write \"appear\"."),
    ("shut", &["down"], "Write \"stop\"."),
    ("shut", &["off"], "Write \"stop\"."),
    ("slow", &["down"], "Write \"decrease the speed\"."),
    ("speed", &["up"], "Write \"increase the speed\"."),
    ("spin", &["up"], "Write \"start\"."),
    ("take", &["off"], "Write \"remove\"."),
    ("take", &["out"], "Write \"remove\"."),
    ("tear", &["down"], "Write \"remove\"."),
    ("throw", &["away"], "Write \"discard\"."),
    ("throw", &["out"], "Write \"discard\"."),
    ("try", &["out"], "Write \"try\" or \"test\"."),
    ("turn", &["off"], "Write \"stop\" or \"de-energize\"."),
    ("turn", &["on"], "Write \"start\" or \"energize\"."),
    ("work", &["out"], "Write \"calculate\" or \"solve\"."),
    ("write", &["down"], "Write \"write\" or \"record\"."),
];

/// A noun that names an action, and the verb for the same action. A noun
/// that also names an item, such as "application", is not here.
pub static ACTION_NOUNS: Map = map![
    "activation" => "activate", "adjustment" => "adjust", "alignment" => "align",
    "analysis" => "analyze", "approval" => "approve", "assessment" => "assess",
    "authentication" => "authenticate", "calculation" => "calculate",
    "calibration" => "calibrate", "comparison" => "compare", "compilation" => "compile",
    "completion" => "complete", "confirmation" => "confirm", "connection" => "connect",
    "conversion" => "convert", "correction" => "correct", "creation" => "create",
    "deactivation" => "deactivate", "decision" => "decide", "deletion" => "delete",
    "deployment" => "deploy", "description" => "describe", "disassembly" => "disassemble",
    "disconnection" => "disconnect", "evaluation" => "evaluate", "examination" => "examine",
    "execution" => "execute", "explanation" => "explain", "extraction" => "extract",
    "implementation" => "implement", "improvement" => "improve", "indication" => "show",
    "initialization" => "initialize", "inspection" => "inspect", "installation" => "install",
    "investigation" => "investigate", "isolation" => "isolate", "lubrication" => "lubricate",
    "measurement" => "measure", "migration" => "migrate", "modification" => "modify",
    "notification" => "notify", "optimization" => "optimize", "preparation" => "prepare",
    "recommendation" => "recommend", "reduction" => "reduce", "registration" => "register",
    "reinstallation" => "reinstall", "removal" => "remove", "replacement" => "replace",
    "restoration" => "restore", "rotation" => "rotate", "selection" => "select",
    "synchronization" => "synchronize", "uninstallation" => "uninstall",
    "validation" => "validate", "verification" => "verify",
];

const COMMUNICATION: &[&str] = &[
    "approval",
    "confirmation",
    "description",
    "explanation",
    "indication",
    "notification",
    "recommendation",
];

/// A verb with little meaning of its own, and the action nouns it takes;
/// `None` means each action noun.
pub fn light_verb_nouns(verb: &str) -> Option<Option<&'static [&'static str]>> {
    Some(match verb {
        "accomplish" | "carry" | "conduct" | "do" | "effect" | "perform" | "undertake" => None,
        "give" | "provide" => Some(COMMUNICATION),
        "take" => Some(&["measurement", "decision"]),
        "make" => Some(&[
            "adjustment",
            "assessment",
            "calculation",
            "comparison",
            "connection",
            "correction",
            "decision",
            "deletion",
            "examination",
            "improvement",
            "inspection",
            "measurement",
            "modification",
            "recommendation",
            "reduction",
            "replacement",
            "selection",
        ]),
        _ => return None,
    })
}

/// Adjective and noun pairs that are usually one modifier before a noun.
pub static COMPOUND_PAIRS: LazyLock<HashSet<(&'static str, &'static str)>> = LazyLock::new(|| {
    let levels = [
        "pressure",
        "temperature",
        "level",
        "speed",
        "voltage",
        "power",
        "quality",
        "frequency",
        "resolution",
        "performance",
        "priority",
        "risk",
        "density",
        "availability",
        "latency",
        "bandwidth",
        "contrast",
    ];
    let mut pairs: HashSet<_> = ["high", "low"]
        .into_iter()
        .flat_map(|level| levels.into_iter().map(move |noun| (level, noun)))
        .collect();
    pairs.extend([
        ("real", "time"),
        ("open", "source"),
        ("third", "party"),
        ("first", "party"),
        ("long", "term"),
        ("short", "term"),
        ("full", "text"),
        ("full", "screen"),
        ("full", "stack"),
        ("full", "time"),
        ("part", "time"),
        ("top", "level"),
        ("first", "class"),
        ("single", "page"),
        ("general", "purpose"),
        ("special", "purpose"),
        ("large", "scale"),
        ("small", "scale"),
        ("fixed", "width"),
        ("fixed", "size"),
        ("variable", "length"),
        ("fixed", "length"),
        ("hot", "air"),
        ("cold", "weather"),
        ("left", "hand"),
        ("right", "hand"),
        ("multi", "user"),
        ("single", "user"),
        ("single", "phase"),
        ("cross", "platform"),
        ("wide", "area"),
        ("local", "area"),
        ("old", "style"),
        ("new", "style"),
        ("zero", "downtime"),
    ]);
    pairs
});

/// Adjectives and participles that make a modifier with the noun before
/// them, as in "user friendly".
pub static SECOND_WORDS: Set = set![
    "aware",
    "based",
    "compatible",
    "dependent",
    "driven",
    "free",
    "friendly",
    "intensive",
    "oriented",
    "proof",
    "ready",
    "related",
    "resistant",
    "safe",
    "sensitive",
    "specific",
];

/// Nouns that usually have no plural, and nouns of fixed expressions.
pub static MASS_NOUNS: Set = set![
    "access",
    "accuracy",
    "action",
    "advantage",
    "advice",
    "air",
    "attention",
    "authentication",
    "authorization",
    "automation",
    "bandwidth",
    "behavior",
    "behaviour",
    "boilerplate",
    "care",
    "chaos",
    "code",
    "coercion",
    "color",
    "colour",
    "comparison",
    "compliance",
    "compression",
    "concurrency",
    "config",
    "configuration",
    "consent",
    "content",
    "context",
    "control",
    "coverage",
    "credit",
    "damage",
    "data",
    "debt",
    "deployment",
    "development",
    "disablement",
    "documentation",
    "effect",
    "enablement",
    "encryption",
    "energy",
    "enforcement",
    "english",
    "equipment",
    "evidence",
    "execution",
    "fallback",
    "feedback",
    "fuel",
    "fun",
    "functionality",
    "grammar",
    "guidance",
    "hardware",
    "harm",
    "health",
    "heat",
    "help",
    "history",
    "inference",
    "information",
    "inheritance",
    "input",
    "insight",
    "integration",
    "interest",
    "knowledge",
    "latency",
    "light",
    "logic",
    "lookup",
    "love",
    "luck",
    "maintenance",
    "management",
    "markup",
    "memory",
    "metadata",
    "money",
    "news",
    "noise",
    "note",
    "oil",
    "output",
    "overhead",
    "ownership",
    "parallelism",
    "part",
    "percentage",
    "performance",
    "permission",
    "place",
    "power",
    "precedence",
    "precision",
    "pressure",
    "priority",
    "privacy",
    "progress",
    "prose",
    "punctuation",
    "quality",
    "recall",
    "removal",
    "research",
    "responsibility",
    "reuse",
    "revenue",
    "risk",
    "room",
    "safety",
    "scope",
    "security",
    "sense",
    "software",
    "space",
    "speed",
    "spelling",
    "storage",
    "stuff",
    "style",
    "support",
    "syntax",
    "temperature",
    "text",
    "throughput",
    "time",
    "track",
    "traffic",
    "traversal",
    "trouble",
    "usage",
    "validation",
    "water",
    "weather",
    "weight",
    "work",
];

/// Suffixes of abstract nouns that usually have no plural.
pub const MASS_SUFFIXES: &[&str] = &[
    "ing", "ness", "ity", "ism", "ics", "ware", "tion", "sion", "sis", "ency", "ance",
];

/// Nouns with an abstract suffix that are usually countable.
pub static COUNT_NOUNS: Set = set![
    "application",
    "collection",
    "condition",
    "connection",
    "definition",
    "dependency",
    "description",
    "exception",
    "expression",
    "extension",
    "function",
    "instance",
    "instruction",
    "notification",
    "option",
    "partition",
    "position",
    "question",
    "section",
    "session",
    "solution",
    "string",
    "thing",
    "transaction",
    "version",
];

/// Nouns that act as pronouns or belong to a fixed expression.
pub static PRONOUN_NOUNS: Set = set![
    "none",
    "nothing",
    "something",
    "everything",
    "anything",
    "nobody",
    "matter",
    "rest",
];

/// Words that tell a quantity, and thus take the place of an article.
pub static QUANTITY_WORDS: Set = set![
    "more", "less", "much", "enough", "little", "plenty", "most", "few", "many", "several",
];

/// Each modal that ASD-STE100 does not approve, and the suggestion.
pub static UNAPPROVED_MODALS: Map = map![
    "would" => "Write the simple present or \"will\".",
    "should" => "Write a command, or write \"must\".",
    "shall" => "Write \"must\", or write \"will\".",
    "may" => "Write \"can\".",
    "might" => "Write \"can\".",
];

pub static MODALS: Set = set![
    "can", "cannot", "could", "may", "might", "must", "shall", "should", "will", "would",
];

pub static SUBJECT_PRONOUNS: Set = set!["i", "you", "he", "she", "it", "we", "they", "there"];

pub static ABBREVIATIONS: Set = set![
    "e.g", "i.e", "etc", "vs", "fig", "no", "ref", "approx", "min", "max", "sec", "para", "ch",
    "al", "inc", "ltd", "dr", "mr", "mrs", "ms", "st", "vol", "cf", "ca", "dept", "eq", "sect",
];

pub static UNITS: Set = set![
    "mm", "cm", "m", "km", "in", "ft", "mg", "g", "kg", "lb", "lbs", "ml", "l", "gal", "ms", "s",
    "sec", "min", "h", "hr", "hrs", "day", "days", "week", "weeks", "month", "months", "year",
    "years", "hz", "khz", "mhz", "ghz", "b", "kb", "mb", "gb", "tb", "kib", "mib", "gib", "tib",
    "bit", "bits", "byte", "bytes", "v", "a", "ma", "w", "kw", "psi", "bar", "kpa", "mpa", "n",
    "nm", "px", "pt", "em", "rem", "dpi", "rpm", "c", "f", "k", "%",
];

pub static ADMONITIONS: Set = set![
    "warning",
    "caution",
    "danger",
    "note",
    "notes",
    "important",
    "attention",
    "tip",
    "info",
];

/// A quotation mark next to a word makes the word a mention, and not a verb.
pub const QUOTE_MARKS: [char; 7] = [
    '"', '\'', '`', '\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}',
];
