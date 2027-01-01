//! Lays out programs in one style.
//!
//! The formatter works on tokens and keeps the line breaks of the author. It
//! decides everything else: indentation, the spaces in a line and how many
//! blank lines there are. Comments and strings stay as they are.

use std::rc::Rc;

use crate::diagnostic::{Diagnostic, Source, Span};
use crate::lexer::{lex, Keyword, Tok, Token};
use crate::parser::parse;

const INDENT: &str = "    ";

/// Returns the program in the standard layout. A program with a mistake in its
/// syntax is an error.
pub fn format(source: &Rc<Source>) -> Result<String, Diagnostic> {
    parse(source)?;
    let tokens = lex(source)?;
    let text = Formatter::new(&source.text, &tokens).run();
    if !same_program(&tokens, &text) {
        let message = "the formatter would change this program, which is a bug in the formatter";
        return Err(Diagnostic::new(source, Span::new(0, 0), message));
    }
    Ok(text)
}

/// Whether the text has the same tokens, with line breaks in the same places.
fn same_program(tokens: &[Token], text: &str) -> bool {
    let Ok(new) = lex(&Source::new("formatted", text)) else {
        return false;
    };
    // The first token of a file can lose the empty lines before it.
    let key = |(i, t): (usize, &Token)| (t.tok.clone(), t.newline_before && i > 0);
    let without_end = |tokens: &[Token]| -> Vec<_> {
        let tokens = &tokens[..tokens.len() - 1];
        tokens.iter().enumerate().map(key).collect()
    };
    without_end(tokens) == without_end(&new)
}

/// An open bracket.
struct Bracket {
    /// The indentation of the line that it is on.
    indent: usize,
    /// Whether there are spaces inside the braces, as in `{ x }`.
    spaced: bool,
}

struct Formatter<'a> {
    text: &'a str,
    tokens: &'a [Token],
    out: String,
    open: Vec<Bracket>,
    /// The indentation of the current line.
    indent: usize,
}

impl<'a> Formatter<'a> {
    fn new(text: &'a str, tokens: &'a [Token]) -> Self {
        Formatter {
            text,
            tokens,
            out: String::with_capacity(text.len()),
            open: Vec::new(),
            indent: 0,
        }
    }

    fn run(mut self) -> String {
        for i in 0..self.tokens.len() {
            let token = &self.tokens[i];
            let start = match i {
                0 => 0,
                _ => self.tokens[i - 1].span.end as usize,
            };
            let gap = &self.text[start..token.span.start as usize];
            self.gap(i, gap);

            let text = &self.text[token.span.start as usize..token.span.end as usize];
            self.out.push_str(text);
            if is_opening(&token.tok) {
                let end = token.span.end as usize;
                self.open.push(Bracket {
                    indent: self.indent,
                    spaced: self.text[end..].starts_with(char::is_whitespace),
                });
            } else if is_closing(&token.tok) {
                self.open.pop();
            }
        }
        let len = self.out.trim_end().len();
        self.out.truncate(len);
        if len > 0 {
            self.out.push('\n');
        }
        self.out
    }

    /// Writes what belongs between a token and the one before it.
    fn gap(&mut self, i: usize, gap: &str) {
        let token = &self.tokens[i];
        let mut lines = gap.split('\n');

        // The rest of the line of the previous token.
        let rest = lines.next().unwrap_or_default();
        let comment = rest.trim();
        if !comment.is_empty() {
            // Comments keep their distance, because people line them up.
            let space = rest.len() - rest.trim_start().len();
            if i > 0 {
                self.out.push_str(&" ".repeat(space.max(1)));
            }
            self.out.push_str(comment);
        } else if !gap.contains('\n') {
            if i > 0 && self.space_before(i) {
                self.out.push(' ');
            }
            return;
        }

        let inside = self.open.last().map_or(0, |b| b.indent + 1);
        let indent = match self.open.last() {
            Some(bracket) if is_closing(&token.tok) => bracket.indent,
            _ => inside + usize::from(self.continues(i)),
        };
        let for_comments = indent.max(inside);

        let starts_block = i > 0 && is_opening(&self.tokens[i - 1].tok);
        // Blocks do not start with an empty line.
        let mut may_skip = !(starts_block && comment.is_empty());
        let mut blank = false;
        let mut lines = lines.peekable();
        while let Some(line) = lines.next() {
            let comment = line.trim();
            if comment.is_empty() {
                blank |= lines.peek().is_some();
                continue;
            }
            self.start_line(for_comments, blank && may_skip);
            self.out.push_str(comment);
            blank = false;
            may_skip = true;
        }
        if token.tok != Tok::Eof {
            self.start_line(indent, blank && may_skip && !is_closing(&token.tok));
        }
        self.indent = indent;
    }

    fn start_line(&mut self, indent: usize, blank: bool) {
        if !self.out.is_empty() {
            self.out.push('\n');
            if blank {
                self.out.push('\n');
            }
        }
        self.out.push_str(&INDENT.repeat(indent));
    }

    /// Whether a token at the start of a line continues the line before it.
    fn continues(&self, i: usize) -> bool {
        let starts = matches!(
            self.tokens[i].tok,
            Tok::Sym("|>") | Tok::Keyword(Keyword::And | Keyword::Or)
        );
        let previous = i.checked_sub(1).map(|i| &self.tokens[i].tok);
        starts || previous.is_some_and(is_operator)
    }

    /// Whether there is a space between two tokens on the same line.
    fn space_before(&self, i: usize) -> bool {
        let (left, right) = (&self.tokens[i - 1].tok, &self.tokens[i].tok);
        let had_space = self.tokens[i - 1].span.end < self.tokens[i].span.start;
        match (left, right) {
            (Tok::Sym("{"), Tok::Sym("}")) => false,
            (Tok::Sym("{"), _) | (_, Tok::Sym("}")) => self.open.last().is_some_and(|b| b.spaced),
            (_, Tok::Sym("," | ";" | ":" | ")" | "]" | "." | "?")) => false,
            (Tok::Sym("(" | "[" | "."), _) => false,
            (Tok::Sym("," | ";" | ":"), _) => true,
            (Tok::Sym(".." | "..="), _) => false,
            (Tok::Keyword(keyword), Tok::Sym(".." | "..=")) => !is_value(*keyword),
            (_, Tok::Sym(".." | "..=")) => is_operator(left),
            (Tok::Sym("-"), _) if self.is_sign(i - 1) => false,
            // `fn +(self, other)` defines an operator.
            (Tok::Sym(_), Tok::Sym("(")) if self.names_operator(i - 1) => false,
            (Tok::Keyword(Keyword::Fn), Tok::Sym("(")) => false,
            (Tok::Ident(_) | Tok::Sym(")" | "]") | Tok::Str(_), Tok::Sym("(" | "[")) => false,
            (Tok::Sym("}"), Tok::Sym("(" | "[")) => had_space,
            _ => true,
        }
    }

    fn names_operator(&self, i: usize) -> bool {
        i > 0 && self.tokens[i - 1].tok == Tok::Keyword(Keyword::Fn)
    }

    /// Whether the minus at `i` belongs to the number or name after it.
    fn is_sign(&self, i: usize) -> bool {
        if i == 0 || self.tokens[i].newline_before {
            return true;
        }
        match &self.tokens[i - 1].tok {
            Tok::Keyword(keyword) => !is_value(*keyword),
            Tok::Sym(")" | "]" | "}") => false,
            Tok::Sym(_) => true,
            _ => false,
        }
    }
}

fn is_opening(tok: &Tok) -> bool {
    matches!(tok, Tok::Sym("(" | "[" | "{"))
}

fn is_closing(tok: &Tok) -> bool {
    matches!(tok, Tok::Sym(")" | "]" | "}"))
}

/// Keywords that stand for a value, and so can be on the left of an operator.
fn is_value(keyword: Keyword) -> bool {
    matches!(keyword, Keyword::Nil | Keyword::True | Keyword::False)
}

/// Whether something has to follow on the right.
fn is_operator(tok: &Tok) -> bool {
    match tok {
        Tok::Sym(sym) => !matches!(
            *sym,
            "(" | ")" | "[" | "]" | "{" | "}" | "," | ";" | ":" | "." | ".." | "..=" | "?"
        ),
        Tok::Keyword(keyword) => {
            matches!(
                keyword,
                Keyword::And | Keyword::Or | Keyword::Not | Keyword::In
            )
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn formatted(text: &str) -> String {
        format(&Source::new("test", text)).unwrap_or_else(|e| panic!("{}", e.render(false)))
    }

    #[test]
    fn spaces_in_a_line() {
        for (before, after) in [
            ("let x=1+2*-3", "let x = 1 + 2 * -3"),
            ("print ( a [ 0 ] , - b )", "print(a[0], -b)"),
            ("xs|>map( fn (x)=>x-1 )", "xs |> map(fn(x) => x - 1)"),
            ("for i in 0 .. len(xs)-1 {}", "for i in 0..len(xs) - 1 {}"),
            ("let m={a:1,b : 2}", "let m = {a: 1, b: 2}"),
            ("if a {1} else { 2 }", "if a {1} else { 2 }"),
            ("return_it(- 1)-1", "return_it(-1) - 1"),
            ("let [a,..rest]=xs [1 .. 2]", "let [a, ..rest] = xs[1..2]"),
            ("print(\"{ a+b }\")", "print(\"{ a+b }\")"),
            ("x+=1;y=(1+2)*3", "x += 1; y = (1 + 2) * 3"),
            ("if (a) { b }", "if (a) { b }"),
            (
                "fn f(a:int,b : [float] ?=nil)->[ int ]{}",
                "fn f(a: int, b: [float]? = nil) -> [int] {}",
            ),
            ("var x:float=-1", "var x: float = -1"),
            (
                "struct V(x){fn -(self,o)=>V(self . x-o.x)}",
                "struct V(x) {fn -(self, o) => V(self.x - o.x)}",
            ),
        ] {
            assert_eq!(formatted(before), format!("{after}\n"));
        }
    }

    #[test]
    fn indentation() {
        let before = "\n\nfn f(xs) {\n\n  let ys = xs\n   |> filter(fn(x) {\n x > 1 and\n x < 9 # both\n })\n  # kept\n\n\n\n  print(\n ys,\n  1)\n\n}\n   # end\n\n";
        let after = "fn f(xs) {\n    let ys = xs\n        |> filter(fn(x) {\n            x > 1 and\n                x < 9 # both\n        })\n    # kept\n\n    print(\n        ys,\n        1)\n}\n# end\n";
        assert_eq!(formatted(before), after);
    }

    #[test]
    fn comments_stay_in_their_block() {
        let text = "if a {\n    b # one\n    # two\n}\n";
        assert_eq!(formatted(text), text);
        assert_eq!(formatted("# only\n"), "# only\n");
        assert_eq!(formatted(""), "");
    }

    #[test]
    fn mistakes_are_reported() {
        assert!(format(&Source::new("test", "let = 1")).is_err());
    }
}
