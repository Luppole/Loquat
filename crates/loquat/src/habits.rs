//! Hints for code that would be right in another language.
//!
//! People and language models mix up languages. An error that names the Loquat
//! way of doing the same gets them on with their work at once.

use crate::lexer::{Tok, Token};

/// A hint for a syntax error at the token `at`.
pub fn syntax_hint(tokens: &[Token], at: usize) -> Option<&'static str> {
    let text = |i: usize| match tokens.get(i).map(|token| &token.tok) {
        Some(Tok::Ident(name)) => &**name,
        Some(Tok::Keyword(keyword)) => keyword.text(),
        Some(Tok::Sym(sym)) => sym,
        _ => "",
    };
    let before = if at == 0 { "" } else { text(at - 1) };
    let first = match at {
        0 | 1 => "",
        _ => text(at - 2),
    };
    let is_string = matches!(tokens.get(at).map(|token| &token.tok), Some(Tok::Str(_)));
    Some(match (before, text(at)) {
        ("def" | "function" | "func", _) => {
            "a function is `fn name(x) { x + 1 }`, and its last expression is its result"
        }
        ("const" | "final" | "val", _) => "use `let`, or `var` for a variable that changes",
        ("mut", _) => "use `var` for a variable that changes",
        ("class", _) => "use `struct Name(field, other) { fn method(self) { ... } }`",
        ("from" | "import", _) => {
            "only files are imported, as in `import \"shapes.loq\"`. Functions such as `sqrt` are always there"
        }
        ("lambda", _) => "a function without a name is `fn(x) => x + 1`",
        ("raise", _) => "use `throw Error(\"message\")`",
        ("f" | "r" | "b", _) if is_string => {
            "strings need no prefix, and `\"{x}\"` always puts in a value"
        }
        ("for", "(") => "write `for i in 0..n { ... }`",
        ("+", "+") | ("-", "-") => "write `i += 1` or `i -= 1`",
        ("<", "<") | (">", ">") => "use `shift_left(a, b)` and `shift_right(a, b)`",
        (_, "||") | ("|", "|") | (_, "|") => "use `or` for logical or, and `bit_or(a, b)` for bits",
        (_, "//" | "/") => "comments start with `#`",
        (_, "except") => "use `try { ... } catch e { ... }`",
        (_, "is") => "compare with `==`",
        (_, "=>") if before == ")" => "a function without a name is `fn(x) => x + 1`",
        (_, "if" | "?") => "`if` comes first and is an expression: `if a > b { a } else { b }`",
        (_, "as") => "convert with `int(x)`, `float(x)` or `str(x)`",
        (":", ":") => "use `.`, as in `Shape.Circle`",
        ("[", ":") | (_, ":") if in_brackets(tokens, at) => "a part of a list is `xs[1..3]`",
        ("else" | "try", ":") | (_, ":") => "blocks are in braces: `if x > 0 { ... }`",
        (_, ",") if first == "(" || before == ")" || in_parens(tokens, at) => {
            "there are no tuples, use a list as in `[a, b]`, or a struct"
        }
        _ => return None,
    })
}

/// The bracket that is open at a token.
fn open_bracket(tokens: &[Token], at: usize) -> Option<&'static str> {
    let mut closed = 0;
    for token in tokens[..at].iter().rev() {
        match token.tok {
            Tok::Sym(")" | "]" | "}") => closed += 1,
            Tok::Sym("(" | "[" | "{") if closed > 0 => closed -= 1,
            Tok::Sym(sym @ ("(" | "[" | "{")) => return Some(sym),
            _ => {}
        }
    }
    None
}

fn in_brackets(tokens: &[Token], at: usize) -> bool {
    open_bracket(tokens, at) == Some("[")
}

fn in_parens(tokens: &[Token], at: usize) -> bool {
    open_bracket(tokens, at) == Some("(")
}

/// A hint for a character that starts nothing in Loquat.
pub fn character_hint(c: char) -> Option<&'static str> {
    Some(match c {
        '&' => "use `and` for logical and, and `bit_and(a, b)` for bits",
        '!' => "use `not` for logical not",
        '\'' | '`' => "strings use double quotes",
        '^' => "use `a ** b` for powers, and `bit_xor(a, b)` for bits",
        '~' => "use `-1 - n` to flip the bits of an int",
        '@' => "there are no decorators, and matrices of `std/matrix` are multiplied with `a * b`",
        '$' => "put a value into a string with `\"{x}\"`",
        _ => return None,
    })
}

/// A hint for a name that exists in other languages and has no single
/// counterpart.
pub fn name_hint(name: &str) -> Option<&'static str> {
    Some(match name {
        "range" => "write `0..n`, or `(0..n).step(2)`",
        "np" | "numpy" => {
            "matrices are in `import \"std/matrix\"`, and `sqrt(x)` or `sum(xs)` need no module"
        }
        "math" | "Math" => {
            "functions such as `sqrt(x)` and `sin(x)` need no module"
        }
        "pass" => "an empty block is `{}`",
        "enumerate" => "write `for i, x in xs { ... }`",
        "isinstance" | "typeof" => "use `type(x) == \"int\"`",
        "dict" | "HashMap" | "Map" => "a map is `{}` or `{name: 1}`",
        "Vec" | "Array" => "a list is `[]` or `[1, 2]`",
        "append" => "use `xs.push(x)`",
        _ => return None,
    })
}

/// The same for methods that a value does not have.
pub fn method_hint(name: &str) -> Option<&'static str> {
    Some(match name {
        "append" | "add" | "push_back" => "add an item with `xs.push(x)`",
        "length" | "size" | "count" => "write `len(x)`",
        "includes" | "has" | "contains_key" | "has_key" => "write `x in xs`",
        "toString" | "to_string" => "write `str(x)`",
        "forEach" | "for_each" | "iter" => "write `for x in xs { ... }`",
        "items" | "entries" => "write `for key, value in map { ... }`",
        "at" => "write `xs[i]`, or `rows[i][j]` for a list of lists",
        "set" => "write `xs[i] = x`, or `rows[i][j] = x` for a list of lists",
        "toFixed" => "write `fixed(x, 2)`",
        _ => return None,
    })
}

/// A word of another language for a word or function of Loquat.
pub fn translation(name: &str) -> Option<&'static str> {
    Some(match name {
        "null" | "None" | "undefined" => "nil",
        "this" => "self",
        "True" => "true",
        "False" => "false",
        "function" | "def" | "func" => "fn",
        "const" => "let",
        "class" => "struct",
        "elif" => "else if",
        "switch" => "match",
        "println" | "echo" | "console" => "print",
        "string" | "String" | "to_string" => "str",
        "fabs" => "abs",
        "length" | "size" => "len",
        "Infinity" | "infinity" => "inf",
        "NaN" => "nan",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use crate::diagnostic::Source;
    use crate::parser::parse;

    #[test]
    fn hints_name_the_loquat_way() {
        for (code, hint) in [
            ("def f(x):\n    return x", "fn name(x)"),
            ("if 1 > 0:\n    print(1)", "braces"),
            ("let mut x = 1", "`var`"),
            ("let f = (x) => x + 1", "fn(x) => x + 1"),
            ("let f = lambda x: x", "fn(x) => x + 1"),
            ("let x = true || false", "`or`"),
            ("let x = a & b", "`and`"),
            ("var i = 0; i++", "i += 1"),
            ("let s = f\"{x}\"", "no prefix"),
            ("let t = (1, 2)", "no tuples"),
            ("// comment", "`#`"),
            ("let x = 1 if y else 2", "comes first"),
            ("let x = y ? 1 : 2", "comes first"),
            ("class A { }", "struct"),
            ("from math import sqrt", "always there"),
            ("import math", "always there"),
            ("let x = y as int", "int(x)"),
            ("for (let i = 0; i < 3; i++) {}", "for i in 0..n"),
            ("let x = 2 ^ 3", "a ** b"),
            ("let x = 1 << 3", "shift_left"),
            ("let a = xs[0:2]", "xs[1..3]"),
            ("try { 1 } except { 2 }", "catch"),
            ("let x = a is nil", "`==`"),
            ("raise Error(1)", "throw"),
        ] {
            let error = parse(&Source::new("test", code)).expect_err(code);
            let found = error.hint.as_deref().unwrap_or_default();
            assert!(found.contains(hint), "{code}: {found:?}");
        }
    }
}
