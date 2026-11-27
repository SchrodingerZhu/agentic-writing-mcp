//! Prompts per review mode.
//!
//! The model was fine-tuned on the system prompts of its authors' reference
//! implementation, so reviews must use them word for word. This repository
//! does not carry them: [`PromptSource`] fetches the reference source file at
//! a pinned commit, checks its hash, and [`PromptSet::from_upstream_source`]
//! reads the prompts out of its `_generate_system_prompt` function, and the
//! layout of the second Best-mode pass's user turn out of its
//! `get_question_and_answer_text` function.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use awm_core::{Answer, FollowUp, Question, ReviewMode};

use crate::client::{ChatMessage, Role};
use crate::pysrc::{self, Line, StrPiece, Token};
use crate::{Result, ReviewError};

/// Sampling temperature of every pass.
pub const TEMPERATURE: f32 = 0.4;
pub const TOP_P: f32 = 0.95;

/// The repository of the reference implementation.
pub const UPSTREAM_REPOSITORY: &str = "zhu-minjun/Researcher";
/// The commit whose prompts are used.
pub const UPSTREAM_COMMIT: &str = "f07184701ee722575f144ecfbf753460a7e45160";
/// The file, within the repository, that defines the prompts.
pub const UPSTREAM_FILE: &str = "ai_researcher/deep_reviewer.py";
/// BLAKE3 hash of that file at that commit.
pub const UPSTREAM_BLAKE3: &str =
    "08306ffc4e3407aac49457c634aedc59774efce966c1bcafec9099dfffd13f05";

/// Where to download the pinned file.
pub fn upstream_url() -> String {
    format!(
        "https://raw.githubusercontent.com/{UPSTREAM_REPOSITORY}/{UPSTREAM_COMMIT}/{UPSTREAM_FILE}"
    )
}

/// Checks that `source` is the pinned file.
pub fn verify_upstream_source(source: &[u8]) -> Result<()> {
    let expected = blake3::Hash::from_hex(UPSTREAM_BLAKE3).expect("the pinned hash is valid hex");
    if blake3::hash(source) == expected {
        Ok(())
    } else {
        Err(ReviewError::Prompts(format!(
            "{UPSTREAM_FILE} does not match the pinned hash"
        )))
    }
}

/// The pinned reference file in a cache directory.
#[derive(Debug, Clone)]
pub struct PromptSource {
    dir: PathBuf,
}

/// Largest download accepted for the reference file.
const MAX_SOURCE_BYTES: usize = 1 << 20;

impl PromptSource {
    /// A source that keeps its file under `cache_dir`.
    pub fn new(cache_dir: &Path) -> Self {
        Self {
            dir: cache_dir.join("deepreviewer-prompts"),
        }
    }

    /// The cached copy of the pinned file.
    pub fn path(&self) -> PathBuf {
        self.dir.join(format!("{UPSTREAM_COMMIT}.py"))
    }

    /// The prompts from the cached file, or `None` when it is missing or
    /// does not match the pinned hash.
    pub async fn load_cached(&self) -> Result<Option<PromptSet>> {
        let bytes = match tokio::fs::read(self.path()).await {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error(&self.path(), error)),
        };
        if verify_upstream_source(&bytes).is_err() {
            return Ok(None);
        }
        PromptSet::from_bytes(&bytes).map(Some)
    }

    /// The prompts from the cached file, downloading and caching it first
    /// when needed.
    #[tracing::instrument(skip_all)]
    pub async fn load(&self, http: &reqwest::Client) -> Result<PromptSet> {
        if let Some(prompts) = self.load_cached().await? {
            return Ok(prompts);
        }
        self.download(http, &upstream_url()).await
    }

    async fn download(&self, http: &reqwest::Client, url: &str) -> Result<PromptSet> {
        tracing::info!(url, "downloading the reviewer prompts");
        let bytes = http
            .get(url)
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await?;
        if bytes.len() > MAX_SOURCE_BYTES {
            return Err(ReviewError::Prompts(format!(
                "{url} is larger than {MAX_SOURCE_BYTES} bytes"
            )));
        }
        verify_upstream_source(&bytes)?;
        let prompts = PromptSet::from_bytes(&bytes)?;

        tokio::fs::create_dir_all(&self.dir)
            .await
            .map_err(|e| io_error(&self.dir, e))?;
        let path = self.path();
        let partial = path.with_extension(format!("partial-{}", std::process::id()));
        tokio::fs::write(&partial, &bytes)
            .await
            .map_err(|e| io_error(&partial, e))?;
        tokio::fs::rename(&partial, &path)
            .await
            .map_err(|e| io_error(&path, e))?;
        Ok(prompts)
    }
}

fn io_error(path: &Path, error: std::io::Error) -> ReviewError {
    ReviewError::Prompts(format!("{}: {error}", path.display()))
}

/// A piece of a prompt template.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Text(String),
    ReviewerNum,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Template(Vec<Piece>);

impl Template {
    fn push_text(&mut self, text: &str) {
        match self.0.last_mut() {
            Some(Piece::Text(last)) => last.push_str(text),
            _ => self.0.push(Piece::Text(text.to_owned())),
        }
    }

    fn append(&mut self, other: &Template) {
        for piece in &other.0 {
            match piece {
                Piece::Text(text) => self.push_text(text),
                Piece::ReviewerNum => self.0.push(Piece::ReviewerNum),
            }
        }
    }

    fn render(&self, reviewer_num: u32) -> String {
        self.0
            .iter()
            .map(|piece| match piece {
                Piece::Text(text) => text.clone(),
                Piece::ReviewerNum => reviewer_num.to_string(),
            })
            .collect()
    }
}

/// The system prompts of the three modes and the layout of the answers turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptSet {
    fast: Template,
    standard: Template,
    best: Template,
    answers: AnswersLayout,
}

impl PromptSet {
    /// Reads the prompts from the reference source file. Does not check the
    /// file's hash; see [`verify_upstream_source`].
    pub fn from_upstream_source(source: &str) -> Result<Self> {
        let prompt_fn = pysrc::function(source, "_generate_system_prompt").map_err(prompt_error)?;
        let answers_fn =
            pysrc::function(source, "get_question_and_answer_text").map_err(prompt_error)?;
        let reader = SystemPromptReader::new(&prompt_fn)?;
        Ok(Self {
            fast: reader.prompt(ReviewMode::Fast)?,
            standard: reader.prompt(ReviewMode::Standard)?,
            best: reader.prompt(ReviewMode::Best)?,
            answers: AnswersLayout::read(&answers_fn)?,
        })
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let source = std::str::from_utf8(bytes)
            .map_err(|_| ReviewError::Prompts(format!("{UPSTREAM_FILE} is not UTF-8")))?;
        Self::from_upstream_source(source)
    }

    /// The system prompt of `mode`.
    pub fn system_prompt(&self, mode: ReviewMode, reviewer_num: u32) -> Result<String> {
        if reviewer_num == 0 && mode != ReviewMode::Fast {
            return Err(ReviewError::InvalidInput(
                "reviewer_num must be at least 1".into(),
            ));
        }
        let template = match mode {
            ReviewMode::Fast => &self.fast,
            ReviewMode::Standard => &self.standard,
            ReviewMode::Best => &self.best,
        };
        Ok(template.render(reviewer_num))
    }

    /// The conversation of a pass: the system prompt, then the paper as the
    /// user turn, then for a second pass the first pass and the caller's
    /// answers.
    pub fn messages(
        &self,
        mode: ReviewMode,
        reviewer_num: u32,
        paper: &str,
        follow_up: Option<&FollowUp>,
    ) -> Result<Vec<ChatMessage>> {
        let mut messages = vec![
            ChatMessage::new(Role::System, self.system_prompt(mode, reviewer_num)?),
            ChatMessage::new(Role::User, paper),
        ];
        if let Some(follow_up) = follow_up {
            if mode != ReviewMode::Best {
                return Err(ReviewError::InvalidInput(
                    "only Best-mode reviews have a second pass".into(),
                ));
            }
            let first_output = follow_up.first_pass.raw_text.as_deref().ok_or_else(|| {
                ReviewError::InvalidInput("the second pass needs the first pass's output".into())
            })?;
            messages.push(ChatMessage::new(Role::Assistant, first_output));
            messages.push(self.answers_turn(follow_up));
        }
        Ok(messages)
    }

    /// The user turn that gives the caller's answers to the second pass. The
    /// reference fills it from a search service that returns several parts
    /// per question; the caller's answer takes the place of the last part,
    /// and the other parts get the reference's defaults.
    pub fn answers_turn(&self, follow_up: &FollowUp) -> ChatMessage {
        ChatMessage::new(
            Role::User,
            self.answers
                .render(&follow_up.first_pass.questions, &follow_up.answers),
        )
    }
}

fn prompt_error(message: String) -> ReviewError {
    ReviewError::Prompts(format!(
        "cannot read the prompts from {UPSTREAM_FILE}: {message}"
    ))
}

/// Statements of the system-prompt function.
enum Stmt {
    Assign(String, Vec<Token>),
    Return(Vec<Token>),
    /// `if` or `elif` comparing the mode parameter with a string.
    Branch {
        first: bool,
        value: String,
    },
    Else,
    /// A docstring.
    Skip,
}

/// Evaluates the system-prompt function for each mode: assignments of
/// string expressions, `if`/`elif` chains on the mode parameter, and returns.
struct SystemPromptReader {
    mode_param: String,
    count_param: String,
    stmts: Vec<(usize, Stmt)>,
}

impl SystemPromptReader {
    fn new(function: &pysrc::Function) -> Result<Self> {
        let [_, mode_param, count_param, ..] = &function.params[..] else {
            return Err(prompt_error(
                "the prompt function lacks the mode and reviewer count parameters".into(),
            ));
        };
        let stmts = function
            .body
            .iter()
            .map(|line| Ok((line.indent, Self::classify(line, mode_param)?)))
            .collect::<Result<_>>()?;
        Ok(Self {
            mode_param: mode_param.clone(),
            count_param: count_param.clone(),
            stmts,
        })
    }

    fn classify(line: &Line, mode_param: &str) -> Result<Stmt> {
        let t = &line.tokens[..];
        match t {
            [Token::Str(_), ..] if t.iter().all(|t| matches!(t, Token::Str(_))) => Ok(Stmt::Skip),
            [Token::Name(n), rest @ ..] if n == "return" => Ok(Stmt::Return(rest.to_vec())),
            [Token::Name(n), Token::Op(colon)] if n == "else" && colon == ":" => Ok(Stmt::Else),
            [Token::Name(n), lhs, Token::Op(eq), rhs, Token::Op(colon)]
                if (n == "if" || n == "elif") && eq == "==" && colon == ":" =>
            {
                let value = match (lhs, rhs) {
                    (Token::Name(p), Token::Str(s)) | (Token::Str(s), Token::Name(p))
                        if p == mode_param =>
                    {
                        plain_text(s)
                    }
                    _ => None,
                };
                let value = value.ok_or_else(|| {
                    prompt_error("a condition that does not compare the mode with a string".into())
                })?;
                Ok(Stmt::Branch {
                    first: n == "if",
                    value,
                })
            }
            [Token::Name(name), Token::Op(eq), rest @ ..] if eq == "=" => {
                Ok(Stmt::Assign(name.clone(), rest.to_vec()))
            }
            _ => Err(prompt_error(format!(
                "an unexpected statement in the prompt function: {t:?}"
            ))),
        }
    }

    /// The prompt that the function returns for `mode`. The branch is the
    /// one whose mode string starts with the mode's name, as in "Fast …".
    fn prompt(&self, mode: ReviewMode) -> Result<Template> {
        let word = match mode {
            ReviewMode::Fast => "fast",
            ReviewMode::Standard => "standard",
            ReviewMode::Best => "best",
        };
        let matches = |value: &str| {
            value
                .split_whitespace()
                .next()
                .is_some_and(|first| first.eq_ignore_ascii_case(word))
        };
        let mut env = HashMap::new();
        self.run(&self.stmts, &mut env, &matches)?
            .ok_or_else(|| prompt_error(format!("no branch for the {word} mode")))
    }

    fn run(
        &self,
        stmts: &[(usize, Stmt)],
        env: &mut HashMap<String, Template>,
        matches: &dyn Fn(&str) -> bool,
    ) -> Result<Option<Template>> {
        let mut i = 0;
        while i < stmts.len() {
            let indent = stmts[i].0;
            match &stmts[i].1 {
                Stmt::Skip => i += 1,
                Stmt::Assign(name, expr) => {
                    let value = self.eval(expr, env)?;
                    env.insert(name.clone(), value);
                    i += 1;
                }
                Stmt::Return(expr) => return self.eval(expr, env).map(Some),
                Stmt::Branch { first: true, .. } => {
                    let mut chosen = None;
                    let mut j = i;
                    while j < stmts.len() && stmts[j].0 == indent {
                        let value = match &stmts[j].1 {
                            Stmt::Branch { first, value } if *first == (j == i) => Some(value),
                            Stmt::Else if j > i => None,
                            _ => break,
                        };
                        let body_end = j
                            + 1
                            + stmts[j + 1..]
                                .iter()
                                .take_while(|(level, _)| *level > indent)
                                .count();
                        // The `else` branch serves unknown modes, which a
                        // review never asks for.
                        if chosen.is_none() && value.is_some_and(|v| matches(v)) {
                            chosen = Some(j + 1..body_end);
                        }
                        let is_else = value.is_none();
                        j = body_end;
                        if is_else {
                            break;
                        }
                    }
                    if let Some(body) = chosen
                        && let Some(result) = self.run(&stmts[body], env, matches)?
                    {
                        return Ok(Some(result));
                    }
                    i = j;
                }
                Stmt::Branch { .. } | Stmt::Else => {
                    return Err(prompt_error("an elif or else without an if".into()));
                }
            }
        }
        Ok(None)
    }

    /// A sum of string literals, names and parenthesized sums.
    fn eval(&self, tokens: &[Token], env: &HashMap<String, Template>) -> Result<Template> {
        let mut result = Template::default();
        let mut depth = 0usize;
        let mut term_start = 0;
        for (i, token) in tokens.iter().enumerate() {
            match token {
                Token::Op(o) if o == "(" => depth += 1,
                Token::Op(o) if o == ")" => depth = depth.saturating_sub(1),
                Token::Op(o) if o == "+" && depth == 0 => {
                    result.append(&self.term(&tokens[term_start..i], env)?);
                    term_start = i + 1;
                }
                _ => {}
            }
        }
        result.append(&self.term(&tokens[term_start..], env)?);
        Ok(result)
    }

    fn term(&self, tokens: &[Token], env: &HashMap<String, Template>) -> Result<Template> {
        match tokens {
            [Token::Op(open), inner @ .., Token::Op(close)] if open == "(" && close == ")" => {
                self.eval(inner, env)
            }
            [Token::Name(name)] if name != &self.mode_param => env
                .get(name)
                .cloned()
                .ok_or_else(|| prompt_error(format!("{name} is used before it is assigned"))),
            [] => Err(prompt_error("an empty expression".into())),
            strings => {
                let mut template = Template::default();
                for token in strings {
                    let Token::Str(pieces) = token else {
                        return Err(prompt_error(format!(
                            "an unexpected expression: {tokens:?}"
                        )));
                    };
                    for piece in pieces {
                        match piece {
                            StrPiece::Text(text) => template.push_text(text),
                            StrPiece::Field(field) if *field == self.count_param => {
                                template.0.push(Piece::ReviewerNum)
                            }
                            StrPiece::Field(field) => {
                                return Err(prompt_error(format!("an unknown field {{{field}}}")));
                            }
                        }
                    }
                }
                Ok(template)
            }
        }
    }
}

/// The text of a string literal without fields.
fn plain_text(pieces: &[StrPiece]) -> Option<String> {
    pieces
        .iter()
        .map(|piece| match piece {
            StrPiece::Text(text) => Some(text.as_str()),
            StrPiece::Field(_) => None,
        })
        .collect()
}

/// A piece of the answers turn.
#[derive(Debug, Clone, PartialEq, Eq)]
enum AnswerPiece {
    Text(String),
    /// The 1-based number of the question.
    Number,
    Question,
    Answer,
}

/// The parts that the answers turn has for each question, joined by a
/// separator.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AnswersLayout {
    header: Vec<Vec<AnswerPiece>>,
    answered: Vec<Vec<AnswerPiece>>,
    unanswered: Vec<String>,
    trailer: Vec<String>,
    separator: String,
}

impl AnswersLayout {
    /// Reads the reference function's shape: a loop over the questions that
    /// appends parts to a list, an `if` for questions with a search result
    /// and an `else` for those without, and a `return` that joins the list.
    fn read(function: &pysrc::Function) -> Result<Self> {
        let body = &function.body;
        let loop_at = body
            .iter()
            .position(|l| l.tokens.first().is_some_and(|t| t.is_name("for")))
            .ok_or_else(|| prompt_error("the answers function has no loop".into()))?;
        let (index_var, question_var) = match &body[loop_at].tokens[..] {
            [
                _,
                Token::Name(index),
                Token::Op(comma),
                Token::Name(item),
                Token::Name(kw),
                ..,
            ] if comma == "," && kw == "in" => (index.clone(), item.clone()),
            _ => {
                return Err(prompt_error(
                    "an unexpected loop in the answers function".into(),
                ));
            }
        };
        let loop_indent = body[loop_at].indent;
        let loop_end = loop_at
            + 1
            + body[loop_at + 1..]
                .iter()
                .take_while(|l| l.indent > loop_indent)
                .count();
        let loop_body = &body[loop_at + 1..loop_end];
        let inner_indent = loop_body
            .first()
            .ok_or_else(|| prompt_error("the answers loop is empty".into()))?
            .indent;

        let mut layout = Self {
            header: Vec::new(),
            answered: Vec::new(),
            unanswered: Vec::new(),
            trailer: Vec::new(),
            separator: String::new(),
        };
        let mut defaults: HashMap<String, String> = HashMap::new();
        let mut answered_raw: Vec<Vec<StrPiece>> = Vec::new();
        // 0: before the `if`, 1: inside it, 2: inside the `else`, 3: after.
        let mut stage = 0;
        for line in loop_body {
            let t = &line.tokens[..];
            if line.indent == inner_indent {
                if t.first().is_some_and(|t| t.is_name("if")) && stage == 0 {
                    stage = 1;
                    continue;
                }
                if t.first().is_some_and(|t| t.is_name("else")) && stage == 1 {
                    stage = 2;
                    continue;
                }
                if stage > 0 {
                    stage = 3;
                }
            }
            if let Some((var, default)) = get_with_default(t) {
                defaults.insert(var, default);
                continue;
            }
            let Some(pieces) = appended_string(t) else {
                continue;
            };
            match stage {
                0 => layout
                    .header
                    .push(header_pieces(&pieces, &index_var, &question_var)?),
                1 => answered_raw.push(pieces),
                2 => layout.unanswered.push(
                    plain_text(&pieces)
                        .ok_or_else(|| prompt_error("a field in an unanswered part".into()))?,
                ),
                _ => layout.trailer.push(
                    plain_text(&pieces)
                        .ok_or_else(|| prompt_error("a field after the answer".into()))?,
                ),
            }
        }

        let last = answered_raw.len().saturating_sub(1);
        for (i, pieces) in answered_raw.iter().enumerate() {
            let mut part = Vec::new();
            for piece in pieces {
                part.push(match piece {
                    StrPiece::Text(text) => AnswerPiece::Text(text.clone()),
                    StrPiece::Field(_) if i == last => AnswerPiece::Answer,
                    StrPiece::Field(field) => {
                        AnswerPiece::Text(defaults.get(field).cloned().ok_or_else(|| {
                            prompt_error(format!("no default for the field {{{field}}}"))
                        })?)
                    }
                });
            }
            layout.answered.push(part);
        }

        layout.separator = body[loop_end..]
            .iter()
            .find_map(|line| match &line.tokens[..] {
                [ret, Token::Str(sep), dot, join, ..]
                    if ret.is_name("return") && dot.is_op(".") && join.is_name("join") =>
                {
                    plain_text(sep)
                }
                _ => None,
            })
            .ok_or_else(|| prompt_error("the answers function does not join its parts".into()))?;

        let has_answer = layout
            .answered
            .iter()
            .flatten()
            .any(|p| *p == AnswerPiece::Answer);
        if layout.header.is_empty() || !has_answer || layout.unanswered.is_empty() {
            return Err(prompt_error(
                "the answers function lacks a question, answer or fallback part".into(),
            ));
        }
        Ok(layout)
    }

    fn render(&self, questions: &[Question], answers: &[Answer]) -> String {
        let mut parts = Vec::new();
        for (i, question) in questions.iter().enumerate() {
            let fill = |pieces: &[AnswerPiece], answer: &str| -> String {
                pieces
                    .iter()
                    .map(|piece| match piece {
                        AnswerPiece::Text(text) => text.clone(),
                        AnswerPiece::Number => (i + 1).to_string(),
                        AnswerPiece::Question => question.text.clone(),
                        AnswerPiece::Answer => answer.to_owned(),
                    })
                    .collect()
            };
            parts.extend(self.header.iter().map(|p| fill(p, "")));
            match answers.iter().find(|a| a.id == question.id) {
                Some(answer) => parts.extend(self.answered.iter().map(|p| fill(p, &answer.text))),
                None => parts.extend(self.unanswered.iter().cloned()),
            }
            parts.extend(self.trailer.iter().cloned());
        }
        parts.join(&self.separator)
    }
}

/// `var = obj.get("key", "default")`
fn get_with_default(tokens: &[Token]) -> Option<(String, String)> {
    match tokens {
        [
            Token::Name(var),
            eq,
            Token::Name(_),
            dot,
            get,
            open,
            Token::Str(_),
            comma,
            Token::Str(default),
            close,
        ] if eq.is_op("=")
            && dot.is_op(".")
            && get.is_name("get")
            && open.is_op("(")
            && comma.is_op(",")
            && close.is_op(")") =>
        {
            Some((var.clone(), plain_text(default)?))
        }
        _ => None,
    }
}

/// The string of `list.append("...")`, adjacent literals joined.
fn appended_string(tokens: &[Token]) -> Option<Vec<StrPiece>> {
    match tokens {
        [Token::Name(_), dot, append, open, strings @ .., close]
            if dot.is_op(".")
                && append.is_name("append")
                && open.is_op("(")
                && close.is_op(")") =>
        {
            let mut pieces = Vec::new();
            for token in strings {
                let Token::Str(p) = token else {
                    return None;
                };
                pieces.extend(p.iter().cloned());
            }
            (!pieces.is_empty()).then_some(pieces)
        }
        _ => None,
    }
}

fn header_pieces(pieces: &[StrPiece], index: &str, question: &str) -> Result<Vec<AnswerPiece>> {
    let number = format!("{index}+1");
    pieces
        .iter()
        .map(|piece| match piece {
            StrPiece::Text(text) => Ok(AnswerPiece::Text(text.clone())),
            StrPiece::Field(field) if field == question => Ok(AnswerPiece::Question),
            StrPiece::Field(field) if field.replace(' ', "") == number => Ok(AnswerPiece::Number),
            StrPiece::Field(field) => Err(prompt_error(format!(
                "an unknown field {{{field}}} in the question part"
            ))),
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use awm_core::REVIEW_LABEL;
    use awm_core::ReviewResult;
    use awm_core::report::{Ratings, ReviewPass, ReviewText};

    /// A made-up source file with the shape of the reference file.
    pub(crate) const FAKE_SOURCE: &str = r#"import re


def get_question_and_answer_text(questions: list[str], results: list[dict]) -> str:
    """Formats the answers."""
    parts = []
    for n, q in enumerate(questions):
        parts.append(f"Q{n + 1}: {q}")
        if n < len(results) and results[n]:
            r = results[n]
            context = r.get("context", "none")
            reply = r.get("reply", "none")
            parts.append(f"Context: {context}")
            parts.append(f"Reply: {reply}")
        else:
            parts.append("Context: missing")
            parts.append("Reply: missing")
        parts.append("--")  # end of one question
    return "\n".join(parts)


class Reviewer:
    def _generate_system_prompt(self, mode="standard review", reviewer_num=4):
        """
        Picks the prompt.
        """
        order = "Keep the usual order."

        if mode == "best review":
            prompt = f"""Best: ask, then simulate {reviewer_num} reviewers."""
            return prompt + order
        elif mode == "standard review":
            prompt = f"Standard: simulate {reviewer_num} reviewers. "
            return prompt + order
        elif mode == "fast review":
            return "Fast: " 'review quickly.'
        else:
            return "Generic."
"#;

    pub(crate) fn fake_prompts() -> PromptSet {
        PromptSet::from_upstream_source(FAKE_SOURCE).unwrap()
    }

    #[test]
    fn reads_the_system_prompts() {
        let prompts = fake_prompts();
        assert_eq!(
            prompts.system_prompt(ReviewMode::Fast, 4).unwrap(),
            "Fast: review quickly."
        );
        assert_eq!(
            prompts.system_prompt(ReviewMode::Standard, 3).unwrap(),
            "Standard: simulate 3 reviewers. Keep the usual order."
        );
        assert_eq!(
            prompts.system_prompt(ReviewMode::Best, 5).unwrap(),
            "Best: ask, then simulate 5 reviewers.Keep the usual order."
        );
        assert!(prompts.system_prompt(ReviewMode::Standard, 0).is_err());
    }

    #[test]
    fn rejects_unexpected_shapes() {
        let without_fast = FAKE_SOURCE.replace("\"fast review\"", "\"quick review\"");
        assert!(PromptSet::from_upstream_source(&without_fast).is_err());
        let unknown_field =
            FAKE_SOURCE.replace("{reviewer_num} reviewers. ", "{count} reviewers. ");
        assert!(PromptSet::from_upstream_source(&unknown_field).is_err());
        let call = FAKE_SOURCE.replace("return prompt + order", "return build(prompt)");
        assert!(PromptSet::from_upstream_source(&call).is_err());
    }

    #[test]
    fn answers_layout() {
        let first_pass = ReviewResult {
            label: REVIEW_LABEL.into(),
            mode: ReviewMode::Best,
            pass: ReviewPass::First,
            meta_review: ReviewText::default(),
            reviews: vec![],
            decision: None,
            ratings: Ratings::default(),
            removed_sections: vec![],
            questions: vec![
                Question {
                    id: "q1".into(),
                    text: "Is X new?".into(),
                },
                Question {
                    id: "q2".into(),
                    text: "Does Y hold?".into(),
                },
            ],
            raw_text: Some("first".into()),
        };
        let follow_up = FollowUp {
            first_pass,
            answers: vec![Answer {
                id: "q1".into(),
                text: "Yes, see [3].".into(),
            }],
        };
        assert_eq!(
            fake_prompts().answers_turn(&follow_up).content,
            "Q1: Is X new?\nContext: none\nReply: Yes, see [3].\n--\n\
             Q2: Does Y hold?\nContext: missing\nReply: missing\n--"
        );
        let messages = fake_prompts()
            .messages(ReviewMode::Best, 4, "paper", Some(&follow_up))
            .unwrap();
        assert_eq!(messages.len(), 4);
        assert_eq!(messages[2].content, "first");
        assert!(
            fake_prompts()
                .messages(ReviewMode::Fast, 4, "paper", Some(&follow_up))
                .is_err()
        );
    }

    #[tokio::test]
    async fn rejects_a_download_that_does_not_match() {
        let server =
            crate::client::tests::fake_server(vec![crate::client::tests::json_response(200, "x")])
                .await;
        let dir = tempfile::tempdir().unwrap();
        let source = PromptSource::new(dir.path());
        let error = source
            .download(&reqwest::Client::new(), &format!("{}/file.py", server.url))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("pinned hash"), "{error}");
        assert!(!source.path().exists());
        assert!(source.load_cached().await.unwrap().is_none());
    }

    /// Runs when `AWM_DEEPREVIEWER_SOURCE` names a copy of the pinned file.
    #[test]
    fn reads_the_pinned_file() {
        let Ok(path) = std::env::var("AWM_DEEPREVIEWER_SOURCE") else {
            return;
        };
        let bytes = std::fs::read(path).unwrap();
        verify_upstream_source(&bytes).unwrap();
        let prompts = PromptSet::from_bytes(&bytes).unwrap();
        let fast = prompts.system_prompt(ReviewMode::Fast, 4).unwrap();
        let standard = prompts.system_prompt(ReviewMode::Standard, 7).unwrap();
        let best = prompts.system_prompt(ReviewMode::Best, 7).unwrap();
        assert!(!fast.contains('7') && standard.contains(" 7 ") && best.contains(" 7 "));
        assert!(fast.len() < standard.len() && standard.len() < best.len());
        assert_eq!(prompts.answers.header.len(), 1);
        assert_eq!(prompts.answers.answered.len(), 2);
    }
}
