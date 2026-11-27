//! A reader for the small part of Python that the upstream prompt functions
//! use: string literals (with f-string fields), names, numbers and
//! operators, grouped into logical lines with their indentation.

use std::sync::LazyLock;

use regex::Regex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Token {
    Name(String),
    Str(Vec<StrPiece>),
    Num(String),
    Op(String),
}

impl Token {
    pub(crate) fn is_name(&self, name: &str) -> bool {
        matches!(self, Token::Name(n) if n == name)
    }

    pub(crate) fn is_op(&self, op: &str) -> bool {
        matches!(self, Token::Op(o) if o == op)
    }
}

/// A part of a string literal: text, or the expression of an f-string field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StrPiece {
    Text(String),
    Field(String),
}

/// A logical line: physical lines joined inside brackets, strings and after
/// a backslash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Line {
    /// Columns of indentation, tabs advancing to the next multiple of 8.
    pub indent: usize,
    pub tokens: Vec<Token>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Function {
    /// Parameter names in order, `self` included.
    pub params: Vec<String>,
    pub body: Vec<Line>,
}

/// The function `name` defined in `source`, at any nesting level.
pub(crate) fn function(source: &str, name: &str) -> Result<Function, String> {
    let pattern = format!(r"(?m)^[ \t]*def[ \t]+{}[ \t]*\(", regex::escape(name));
    let def = Regex::new(&pattern)
        .expect("escaped pattern is valid")
        .find(source)
        .ok_or_else(|| format!("no function {name}"))?;
    let mut lines = Lexer::new(&source[def.start()..]).lines()?.into_iter();
    let header = lines
        .next()
        .ok_or_else(|| format!("empty function {name}"))?;
    let params = parameters(&header.tokens)?;
    let body: Vec<Line> = lines.collect();
    if body.is_empty() {
        return Err(format!("function {name} has no body"));
    }
    Ok(Function { params, body })
}

/// Names of the parameters in a `def` line.
fn parameters(tokens: &[Token]) -> Result<Vec<String>, String> {
    let open = tokens
        .iter()
        .position(|t| t.is_op("("))
        .ok_or("a def line without parameters")?;
    let mut params = Vec::new();
    let mut depth = 0usize;
    let mut expect_name = true;
    for token in &tokens[open + 1..] {
        match token {
            Token::Op(o) if o == ")" && depth == 0 => return Ok(params),
            Token::Op(o) if matches!(o.as_str(), "(" | "[" | "{") => depth += 1,
            Token::Op(o) if matches!(o.as_str(), ")" | "]" | "}") => depth -= 1,
            Token::Op(o) if o == "," && depth == 0 => expect_name = true,
            Token::Name(n) if expect_name => {
                params.push(n.clone());
                expect_name = false;
            }
            _ => {}
        }
    }
    Err("unclosed parameter list".into())
}

struct Lexer<'a> {
    s: &'a str,
    pos: usize,
}

impl<'a> Lexer<'a> {
    fn new(s: &'a str) -> Self {
        Self { s, pos: 0 }
    }

    fn peek(&self) -> Option<char> {
        self.s[self.pos..].chars().next()
    }

    fn peek_at(&self, n: usize) -> Option<char> {
        self.s[self.pos..].chars().nth(n)
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    fn error(&self, message: &str) -> String {
        let line = self.s[..self.pos].matches('\n').count() + 1;
        format!("{message} on line {line} of the function")
    }

    /// Logical lines from the start up to the first line that is indented no
    /// deeper than the first one.
    fn lines(mut self) -> Result<Vec<Line>, String> {
        let mut lines: Vec<Line> = Vec::new();
        let mut current: Option<Line> = None;
        let mut depth = 0usize;
        while self.pos < self.s.len() {
            if current.is_none() {
                let indent = self.indentation();
                match self.peek() {
                    None => break,
                    Some('\n') => {
                        self.bump();
                        continue;
                    }
                    Some('#') => {
                        self.skip_comment();
                        continue;
                    }
                    Some(_) => {}
                }
                if lines.first().is_some_and(|first| indent <= first.indent) {
                    break;
                }
                current = Some(Line {
                    indent,
                    tokens: Vec::new(),
                });
            }
            let c = self.peek().expect("not at the end");
            let token = match c {
                ' ' | '\t' | '\r' | '\x0c' => {
                    self.bump();
                    continue;
                }
                '#' => {
                    self.skip_comment();
                    continue;
                }
                '\\' if self.peek_at(1) == Some('\n') => {
                    self.pos += 2;
                    continue;
                }
                '\n' => {
                    self.bump();
                    if depth == 0 {
                        lines.extend(current.take());
                    }
                    continue;
                }
                '"' | '\'' => self.string("")?,
                c if c.is_alphabetic() || c == '_' => {
                    let name = self.name();
                    let is_prefix = name.len() <= 2
                        && name.chars().all(|c| "rRbBuUfF".contains(c))
                        && matches!(self.peek(), Some('"' | '\''));
                    if is_prefix {
                        self.string(&name)?
                    } else {
                        Token::Name(name)
                    }
                }
                c if c.is_ascii_digit() => Token::Num(self.number()),
                _ => {
                    let op = self.operator();
                    match op.as_str() {
                        "(" | "[" | "{" => depth += 1,
                        ")" | "]" | "}" => {
                            depth = depth
                                .checked_sub(1)
                                .ok_or_else(|| self.error("unbalanced bracket"))?
                        }
                        _ => {}
                    }
                    Token::Op(op)
                }
            };
            current.as_mut().expect("a line is open").tokens.push(token);
        }
        lines.extend(current);
        Ok(lines)
    }

    fn indentation(&mut self) -> usize {
        let mut columns = 0;
        while let Some(c) = self.peek() {
            match c {
                ' ' => columns += 1,
                '\t' => columns = (columns / 8 + 1) * 8,
                '\r' | '\x0c' => {}
                _ => break,
            }
            self.bump();
        }
        columns
    }

    fn skip_comment(&mut self) {
        while self.peek().is_some_and(|c| c != '\n') {
            self.bump();
        }
    }

    fn name(&mut self) -> String {
        let start = self.pos;
        while self.peek().is_some_and(|c| c.is_alphanumeric() || c == '_') {
            self.bump();
        }
        self.s[start..self.pos].to_owned()
    }

    fn number(&mut self) -> String {
        let start = self.pos;
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
        {
            self.bump();
        }
        self.s[start..self.pos].to_owned()
    }

    fn operator(&mut self) -> String {
        static OPERATOR: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^(?:\*\*=?|//=?|->|:=|[=!<>]=|<<=?|>>=?|[-+*/%&|^@]=?|[()\[\]{},:.;=<>~])")
                .unwrap()
        });
        let rest = &self.s[self.pos..];
        let len = OPERATOR.find(rest).map_or_else(
            || rest.chars().next().map_or(0, char::len_utf8),
            |m| m.len(),
        );
        self.pos += len;
        rest[..len].to_owned()
    }

    /// A string literal starting at its opening quote.
    fn string(&mut self, prefix: &str) -> Result<Token, String> {
        let prefix = prefix.to_ascii_lowercase();
        let raw = prefix.contains('r');
        let formatted = prefix.contains('f');
        let quote = self.bump().expect("at a quote");
        let triple = self.peek() == Some(quote) && self.peek_at(1) == Some(quote);
        if triple {
            self.pos += 2;
        }

        let mut pieces = Vec::new();
        let mut text = String::new();
        loop {
            let c = self
                .bump()
                .ok_or_else(|| self.error("unterminated string"))?;
            match c {
                c if c == quote
                    && (!triple
                        || (self.peek() == Some(quote) && self.peek_at(1) == Some(quote))) =>
                {
                    if triple {
                        self.pos += 2;
                    }
                    break;
                }
                '\n' if !triple => return Err(self.error("unterminated string")),
                '\\' => {
                    let next = self
                        .bump()
                        .ok_or_else(|| self.error("unterminated string"))?;
                    if raw {
                        text.push('\\');
                        text.push(next);
                    } else {
                        self.escape(next, &mut text)?;
                    }
                }
                '{' if formatted && self.peek() == Some('{') => {
                    self.bump();
                    text.push('{');
                }
                '}' if formatted && self.peek() == Some('}') => {
                    self.bump();
                    text.push('}');
                }
                '{' if formatted => {
                    if !text.is_empty() {
                        pieces.push(StrPiece::Text(std::mem::take(&mut text)));
                    }
                    pieces.push(StrPiece::Field(self.field()?));
                }
                '}' if formatted => return Err(self.error("single '}' in an f-string")),
                c => text.push(c),
            }
        }
        if !text.is_empty() || pieces.is_empty() {
            pieces.push(StrPiece::Text(text));
        }
        Ok(Token::Str(pieces))
    }

    /// The expression of an f-string field, after its `{`.
    fn field(&mut self) -> Result<String, String> {
        let start = self.pos;
        let mut depth = 0usize;
        loop {
            match self.bump() {
                None => return Err(self.error("unterminated f-string field")),
                Some('{' | '(' | '[') => depth += 1,
                Some('}') if depth == 0 => break,
                Some('}' | ')' | ']') => depth = depth.saturating_sub(1),
                Some('\'' | '"') => return Err(self.error("a string inside an f-string field")),
                Some(_) => {}
            }
        }
        let expression = &self.s[start..self.pos - 1];
        if expression.contains(['!', ':']) {
            return Err(self.error("a conversion or format spec in an f-string field"));
        }
        Ok(expression.trim().to_owned())
    }

    /// Appends the character that the escape `\next` stands for.
    fn escape(&mut self, next: char, text: &mut String) -> Result<(), String> {
        let simple = match next {
            '\n' => return Ok(()),
            'n' => '\n',
            't' => '\t',
            'r' => '\r',
            '\\' => '\\',
            '\'' => '\'',
            '"' => '"',
            'a' => '\x07',
            'b' => '\x08',
            'f' => '\x0c',
            'v' => '\x0b',
            'x' | 'u' | 'U' => {
                let digits = match next {
                    'x' => 2,
                    'u' => 4,
                    _ => 8,
                };
                let hex: String = (0..digits).filter_map(|_| self.bump()).collect();
                let code = u32::from_str_radix(&hex, 16)
                    .ok()
                    .and_then(char::from_u32)
                    .ok_or_else(|| self.error("invalid escape"))?;
                text.push(code);
                return Ok(());
            }
            '0'..='7' => {
                let mut code = next.to_digit(8).expect("octal digit");
                for _ in 0..2 {
                    match self.peek().and_then(|c| c.to_digit(8)) {
                        Some(d) => {
                            code = code * 8 + d;
                            self.bump();
                        }
                        None => break,
                    }
                }
                text.push(char::from_u32(code).ok_or_else(|| self.error("invalid escape"))?);
                return Ok(());
            }
            'N' => return Err(self.error("named escapes are not supported")),
            other => {
                // Python keeps unknown escapes as they are.
                text.push('\\');
                other
            }
        };
        text.push(simple);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Token {
        Token::Str(vec![StrPiece::Text(s.into())])
    }

    #[test]
    fn reads_a_function() {
        let source = "x = 1\n\nclass A:\n    def f(self, mode=\"m\", n: int = 4) -> str:\n        \
                      \"\"\"Doc\n        string.\"\"\"\n        # comment\n        a = (\"one \"\n             \
                      'two\\n')\n        return f\"{n} {{x}}\\t\" + r'\\d' + a\n\n    def g(self):\n        pass\n";
        let function = function(source, "f").unwrap();
        assert_eq!(function.params, ["self", "mode", "n"]);
        assert_eq!(function.body.len(), 3);
        assert_eq!(function.body[0].tokens, [text("Doc\n        string.")]);
        assert_eq!(
            function.body[1].tokens,
            [
                Token::Name("a".into()),
                Token::Op("=".into()),
                Token::Op("(".into()),
                text("one "),
                text("two\n"),
                Token::Op(")".into()),
            ]
        );
        let ret = &function.body[2].tokens;
        assert_eq!(
            ret[1],
            Token::Str(vec![
                StrPiece::Field("n".into()),
                StrPiece::Text(" {x}\t".into())
            ])
        );
        assert_eq!(ret[3], text("\\d"));
        assert!(function.body.iter().all(|line| line.indent == 8));
    }

    #[test]
    fn rejects_what_it_cannot_read() {
        assert!(function("def f():\n    return \"open\n", "f").is_err());
        assert!(function("def f():\n    return f\"{x!r}\"\n", "f").is_err());
        assert!(function("def g():\n    pass\n", "f").is_err());
    }
}
