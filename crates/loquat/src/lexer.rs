//! Turns source text into tokens.

use std::rc::Rc;

use crate::diagnostic::{Diagnostic, Source, Span};

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Int(i64),
    Float(f64),
    /// A string literal, split into text and the `{...}` parts inside it.
    Str(Vec<StrPart>),
    Ident(Rc<str>),
    Keyword(Keyword),
    /// Punctuation and operators, such as `|>`.
    Sym(&'static str),
    Eof,
}

#[derive(Clone, Debug, PartialEq)]
pub enum StrPart {
    Text(String),
    /// The tokens between the braces, ending with `Eof`.
    Code(Vec<Token>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub tok: Tok,
    pub span: Span,
    /// Whether a line break separates this token from the one before it.
    pub newline_before: bool,
}

macro_rules! keywords {
    ($($variant:ident = $text:literal),* $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Keyword { $($variant),* }

        impl Keyword {
            pub const ALL: &'static [&'static str] = &[$($text),*];

            fn from_text(text: &str) -> Option<Keyword> {
                match text {
                    $($text => Some(Keyword::$variant),)*
                    _ => None,
                }
            }

            pub fn text(self) -> &'static str {
                match self {
                    $(Keyword::$variant => $text),*
                }
            }
        }
    };
}

keywords! {
    And = "and", As = "as", Assert = "assert", Break = "break", Catch = "catch",
    Continue = "continue", Else = "else", Enum = "enum", False = "false", Fn = "fn",
    For = "for", If = "if", Import = "import", In = "in", Let = "let", Match = "match",
    Nil = "nil", Not = "not", Or = "or", Return = "return", Struct = "struct",
    Test = "test", Throw = "throw", True = "true", Try = "try", Var = "var",
    While = "while", Yield = "yield",
}

/// Longest first, so that the first match is the right one.
const SYMBOLS: &[&str] = &[
    "**=", "//=", "..=", "==", "!=", "<=", ">=", "+=", "-=", "*=", "/=", "%=", "=>", "->", "|>",
    "..", "**", "//", "+", "-", "*", "/", "%", "=", "<", ">", "(", ")", "[", "]", "{", "}", ",",
    ".", ":", "|", ";", "?",
];

pub fn lex(source: &Rc<Source>) -> Result<Vec<Token>, Diagnostic> {
    let mut lexer = Lexer {
        source,
        text: &source.text,
        pos: 0,
    };
    lexer.tokens(false)
}

struct Lexer<'a> {
    source: &'a Rc<Source>,
    text: &'a str,
    pos: usize,
}

impl Lexer<'_> {
    fn peek(&self) -> Option<char> {
        self.text[self.pos..].chars().next()
    }

    fn byte(&self, ahead: usize) -> u8 {
        *self.text.as_bytes().get(self.pos + ahead).unwrap_or(&0)
    }

    fn error(&self, start: usize, message: impl Into<String>) -> Diagnostic {
        Diagnostic::new(self.source, Span::new(start, self.pos), message)
    }

    /// Reads tokens up to the end of the file or, inside a string, up to the
    /// `}` that closes the interpolation.
    fn tokens(&mut self, in_string: bool) -> Result<Vec<Token>, Diagnostic> {
        let mut tokens = Vec::new();
        let mut depth = 0;
        loop {
            let newline_before = self.skip_trivia();
            let start = self.pos;
            let tok = match self.peek() {
                None => Tok::Eof,
                Some('}') if in_string && depth == 0 => Tok::Eof,
                Some('"') => self.string()?,
                Some(c) if c.is_ascii_digit() => self.number()?,
                Some(c) if c.is_alphabetic() || c == '_' => self.word(),
                Some(c) => {
                    let rest = &self.text[self.pos..];
                    let Some(sym) = SYMBOLS.iter().copied().find(|s| rest.starts_with(s)) else {
                        self.pos += c.len_utf8();
                        let error = self.error(start, format!("unexpected character `{c}`"));
                        return Err(match c {
                            '&' => error.with_hint("use `and` for logical and"),
                            '!' => error.with_hint("use `not` for logical not"),
                            '\'' => error.with_hint("strings use double quotes"),
                            _ => error,
                        });
                    };
                    self.pos += sym.len();
                    match sym {
                        "{" => depth += 1,
                        "}" => depth -= 1,
                        _ => {}
                    }
                    Tok::Sym(sym)
                }
            };
            let done = tok == Tok::Eof;
            tokens.push(Token {
                tok,
                span: Span::new(start, self.pos),
                newline_before,
            });
            if done {
                return Ok(tokens);
            }
        }
    }

    /// Skips spaces and `#` comments. Returns whether a line break was skipped.
    fn skip_trivia(&mut self) -> bool {
        let mut newline = false;
        while let Some(c) = self.peek() {
            if c == '#' {
                let rest = &self.text[self.pos..];
                self.pos += rest.find('\n').unwrap_or(rest.len());
            } else if c.is_whitespace() {
                newline |= c == '\n';
                self.pos += c.len_utf8();
            } else {
                break;
            }
        }
        newline
    }

    fn word(&mut self) -> Tok {
        let rest = &self.text[self.pos..];
        let len = rest
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .unwrap_or(rest.len());
        let word = &rest[..len];
        self.pos += len;
        match Keyword::from_text(word) {
            Some(keyword) => Tok::Keyword(keyword),
            None => Tok::Ident(word.into()),
        }
    }

    fn digits(&mut self) {
        while self.byte(0).is_ascii_alphanumeric() || self.byte(0) == b'_' {
            self.pos += 1;
        }
    }

    fn number(&mut self) -> Result<Tok, Diagnostic> {
        let start = self.pos;
        let radix = match (self.byte(0), self.byte(1)) {
            (b'0', b'x') => 16,
            (b'0', b'b') => 2,
            _ => 10,
        };
        if radix != 10 {
            self.pos += 2;
            self.digits();
            let text = self.text[start + 2..self.pos].replace('_', "");
            return i64::from_str_radix(&text, radix)
                .map(Tok::Int)
                .map_err(|_| self.error(start, "invalid number"));
        }

        self.digits();
        // `1..5` is a range and `1.max(2)` is a method call, so a dot belongs
        // to the number only when a digit follows it.
        let mut float = false;
        if self.byte(0) == b'.' && self.byte(1).is_ascii_digit() {
            float = true;
            self.pos += 1;
            self.digits();
        }
        let has_exponent = self.text[start..self.pos].ends_with(['e', 'E']);
        if has_exponent && matches!(self.byte(0), b'+' | b'-') {
            self.pos += 1;
            self.digits();
        }
        let text = self.text[start..self.pos].replace('_', "");
        float |= text.contains(['e', 'E']);
        if float {
            return text
                .parse()
                .map(Tok::Float)
                .map_err(|_| self.error(start, "invalid number"));
        }
        text.parse().map(Tok::Int).map_err(|_| {
            if text.bytes().all(|b| b.is_ascii_digit()) {
                self.error(start, "this integer does not fit in 64 bits")
                    .with_hint("add `.0` to make it a float")
            } else {
                self.error(start, "invalid number")
            }
        })
    }

    fn string(&mut self) -> Result<Tok, Diagnostic> {
        let start = self.pos;
        self.pos += 1;
        let mut parts = Vec::new();
        let mut text = String::new();
        loop {
            let at = self.pos;
            let Some(c) = self.peek() else {
                let mut error = self.error(start, "this string is never closed");
                error.span.end = error.span.start + 1;
                error.incomplete = true;
                return Err(error);
            };
            self.pos += c.len_utf8();
            match c {
                '"' => break,
                '\\' => text.push(self.escape(at)?),
                '{' => {
                    if !text.is_empty() {
                        parts.push(StrPart::Text(std::mem::take(&mut text)));
                    }
                    let tokens = self.tokens(true)?;
                    if self.peek() != Some('}') {
                        let mut error = self.error(at, "this `{` is never closed");
                        error.span.end = error.span.start + 1;
                        return Err(error.with_hint("write `\\{` for a literal brace"));
                    }
                    self.pos += 1;
                    if tokens.len() == 1 {
                        return Err(self
                            .error(at, "expected an expression between the braces")
                            .with_hint("write `\\{` for a literal brace"));
                    }
                    parts.push(StrPart::Code(tokens));
                }
                c => text.push(c),
            }
        }
        if !text.is_empty() || parts.is_empty() {
            parts.push(StrPart::Text(text));
        }
        Ok(Tok::Str(parts))
    }

    fn escape(&mut self, at: usize) -> Result<char, Diagnostic> {
        let c = self.peek().unwrap_or('\0');
        if c != '\0' {
            self.pos += c.len_utf8();
        }
        Ok(match c {
            'n' => '\n',
            't' => '\t',
            'r' => '\r',
            '0' => '\0',
            'e' => '\x1b',
            '\\' | '"' | '{' | '}' => c,
            'u' if self.peek() == Some('{') => {
                let digits = self.pos + 1;
                let len = self.text[digits..].find('}').unwrap_or(0);
                let parsed = u32::from_str_radix(&self.text[digits..digits + len], 16);
                self.pos = digits + len;
                let c = parsed.ok().and_then(char::from_u32);
                let Some(c) = c else {
                    return Err(self.error(at, "invalid unicode escape"));
                };
                self.pos += 1;
                c
            }
            _ => return Err(self.error(at, "unknown escape sequence")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(text: &str) -> Vec<Tok> {
        let tokens = lex(&Source::new("t", text)).unwrap();
        tokens.into_iter().map(|t| t.tok).collect()
    }

    #[test]
    fn numbers_ranges_and_methods() {
        assert_eq!(
            toks("1..5 2.5 1_000 0xff 1e3 1.max"),
            vec![
                Tok::Int(1),
                Tok::Sym(".."),
                Tok::Int(5),
                Tok::Float(2.5),
                Tok::Int(1000),
                Tok::Int(255),
                Tok::Float(1000.0),
                Tok::Int(1),
                Tok::Sym("."),
                Tok::Ident("max".into()),
                Tok::Eof,
            ]
        );
    }

    #[test]
    fn nested_interpolation() {
        let toks = toks(r#""a{ {"k": "}"} }b""#);
        let Tok::Str(parts) = &toks[0] else { panic!() };
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[2], StrPart::Text("b".into()));
    }

    #[test]
    fn errors() {
        for text in [
            "\"abc",
            "\"{1\"",
            "99999999999999999999",
            "12abc",
            "$",
            "\"\\u{zz}\"",
        ] {
            assert!(lex(&Source::new("t", text)).is_err(), "{text}");
        }
    }
}
