//! A recursive descent parser with precedence climbing for operators.

use std::collections::HashSet;
use std::rc::Rc;

use crate::ast::*;
use crate::diagnostic::{Diagnostic, Source, Span};
use crate::habits::syntax_hint;
use crate::lexer::{lex, Keyword, StrPart, Tok, Token};

type Parse<T> = Result<T, Diagnostic>;

/// How deeply expressions and blocks may nest.
const MAX_DEPTH: usize = 150;
/// How many operators or calls may follow each other in one expression.
const MAX_CHAIN: usize = 500;

pub fn parse(source: &Rc<Source>) -> Parse<Program> {
    let tokens = lex(source)?;
    let mut parser = Parser {
        source,
        tokens,
        pos: 0,
        ignore_newlines: false,
        depth: 0,
        functions: vec![FunctionContext::default()],
    };
    let start = parser.span();
    let mut stmts = Vec::new();
    parser.skip_semicolons();
    let mut errors = Vec::new();
    while parser.peek() != &Tok::Eof {
        let statement = parser.statement();
        let result = statement.and_then(|stmt| parser.end_statement().map(|()| stmt));
        match result {
            Ok(stmt) => stmts.push(stmt),
            // More input could fix this, so it is no mistake yet.
            Err(error) if error.incomplete && errors.is_empty() => return Err(error),
            Err(error) => {
                errors.push(parser.with_habit(error));
                parser.recover();
            }
        }
    }
    if let Some(error) = Diagnostic::join(errors) {
        return Err(error);
    }
    let span = start.to(parser.span());
    let context = parser.functions.pop().unwrap_or_default();
    Ok(Program {
        body: Block { stmts, span },
        inner_names: context.inner_names,
    })
}

#[derive(Default)]
struct FunctionContext {
    /// Names mentioned directly in this function.
    names: HashSet<Name>,
    /// Names mentioned in functions nested in this one.
    inner_names: HashSet<Name>,
    has_yield: bool,
}

/// A part of `[x for x in xs if x > 0]`.
enum Clause {
    For(Vec<Pattern>, Box<Expr>),
    If(Box<Expr>),
}

/// A function up to its body.
struct Signature {
    name: Option<Ident>,
    params: Vec<Param>,
    returns: Option<TypeExpr>,
    start: Span,
}

struct Parser<'a> {
    source: &'a Rc<Source>,
    tokens: Vec<Token>,
    pos: usize,
    /// Set inside `(...)` and `[...]`, where line breaks mean nothing.
    ignore_newlines: bool,
    depth: usize,
    functions: Vec<FunctionContext>,
}

impl Parser<'_> {
    // --- Token helpers ---

    fn peek(&self) -> &Tok {
        &self.tokens[self.pos].tok
    }

    fn peek_at(&self, ahead: usize) -> &Tok {
        let last = self.tokens.len() - 1;
        &self.tokens[(self.pos + ahead).min(last)].tok
    }

    fn span(&self) -> Span {
        self.tokens[self.pos].span
    }

    fn previous_span(&self) -> Span {
        self.tokens[self.pos.saturating_sub(1)].span
    }

    /// Whether the next token starts a new line that ends the expression.
    fn at_line_start(&self) -> bool {
        self.tokens[self.pos].newline_before && !self.ignore_newlines
    }

    fn advance(&mut self) -> Token {
        let token = self.tokens[self.pos].clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        token
    }

    fn at(&self, sym: &str) -> bool {
        matches!(self.peek(), Tok::Sym(s) if *s == sym)
    }

    fn at_keyword(&self, keyword: Keyword) -> bool {
        self.peek() == &Tok::Keyword(keyword)
    }

    fn eat(&mut self, sym: &str) -> bool {
        let found = self.at(sym);
        if found {
            self.advance();
        }
        found
    }

    fn eat_keyword(&mut self, keyword: Keyword) -> bool {
        let found = self.at_keyword(keyword);
        if found {
            self.advance();
        }
        found
    }

    fn expect(&mut self, sym: &str) -> Parse<Span> {
        if self.at(sym) {
            return Ok(self.advance().span);
        }
        Err(self.unexpected(&format!("`{sym}`")))
    }

    fn expect_keyword(&mut self, keyword: Keyword) -> Parse<Span> {
        if self.at_keyword(keyword) {
            return Ok(self.advance().span);
        }
        Err(self.unexpected(&format!("`{}`", keyword.text())))
    }

    fn unexpected(&self, wanted: &str) -> Diagnostic {
        let found = match self.peek() {
            Tok::Eof => "the end of the input".to_string(),
            Tok::Sym(s) => format!("`{s}`"),
            Tok::Keyword(k) => format!("the keyword `{}`", k.text()),
            Tok::Ident(name) => format!("`{name}`"),
            Tok::Str(_) => "a string".to_string(),
            Tok::Int(_) | Tok::Float(_) => "a number".to_string(),
        };
        let mut error = self.error(self.span(), format!("expected {wanted}, found {found}"));
        error.incomplete = self.peek() == &Tok::Eof;
        error
    }

    fn error(&self, span: Span, message: impl Into<String>) -> Diagnostic {
        Diagnostic::new(self.source, span, message)
    }

    fn ident(&mut self, wanted: &str) -> Parse<Ident> {
        match self.peek() {
            Tok::Ident(name) => {
                let name = name.clone();
                let span = self.advance().span;
                Ok(Ident { name, span })
            }
            Tok::Keyword(k) => Err(self.error(
                self.span(),
                format!("`{}` is a keyword, so it cannot be {wanted}", k.text()),
            )),
            _ => Err(self.unexpected(wanted)),
        }
    }

    fn function(&mut self) -> &mut FunctionContext {
        self.functions.last_mut().expect("a function context")
    }

    fn mention(&mut self, name: &Name) {
        self.function().names.insert(name.clone());
    }

    /// Runs `f` one nesting level deeper, with its own line break rule.
    fn nested<T>(
        &mut self,
        ignore_newlines: bool,
        f: impl FnOnce(&mut Self) -> Parse<T>,
    ) -> Parse<T> {
        if self.depth >= MAX_DEPTH {
            return Err(self.error(self.span(), "this code is nested too deeply"));
        }
        self.depth += 1;
        let saved = std::mem::replace(&mut self.ignore_newlines, ignore_newlines);
        let result = f(self);
        self.ignore_newlines = saved;
        self.depth -= 1;
        result
    }

    /// Parses comma separated items up to and including `close`. A trailing
    /// comma is allowed.
    fn list<T>(
        &mut self,
        close: &str,
        mut item: impl FnMut(&mut Self) -> Parse<T>,
    ) -> Parse<(Vec<T>, Span)> {
        self.nested(true, |p| {
            let mut items = Vec::new();
            while !p.at(close) {
                items.push(item(p)?);
                if !p.eat(",") && !p.at(close) {
                    return Err(p.unexpected(&format!("`,` or `{close}`")));
                }
            }
            Ok((items, p.advance().span))
        })
    }

    fn with_habit(&self, error: Diagnostic) -> Diagnostic {
        let at = self.tokens.iter().position(|t| t.span == error.span);
        match at.and_then(|at| syntax_hint(&self.tokens, at)) {
            Some(hint) if error.hint.is_none() || error.message.starts_with("expected `=`") => {
                error.with_hint(hint)
            }
            _ => error,
        }
    }

    /// Continues after a mistake, at the next line that looks like the start of
    /// a declaration because it isn't indented.
    fn recover(&mut self) {
        self.functions.truncate(1);
        self.depth = 0;
        self.ignore_newlines = false;
        while self.peek() != &Tok::Eof {
            self.advance();
            let start = self.span().start as usize;
            let starts_line = self.source.text[..start].ends_with('\n');
            let declares = match self.peek() {
                Tok::Keyword(keyword) => {
                    use Keyword::{Enum, Fn, Import, Let, Struct, Test, Var};
                    matches!(keyword, Enum | Fn | Import | Let | Struct | Test | Var)
                }
                _ => self.at_fast(),
            };
            if starts_line && declares {
                return;
            }
        }
    }

    // --- Statements ---

    fn skip_semicolons(&mut self) {
        while self.eat(";") {}
    }

    fn end_statement(&mut self) -> Parse<()> {
        if self.eat(";") {
            self.skip_semicolons();
            return Ok(());
        }
        if self.at("}") || self.peek() == &Tok::Eof || self.tokens[self.pos].newline_before {
            return Ok(());
        }
        let error = self.unexpected("a new line after this statement");
        Err(if self.at("=") {
            error.with_hint("declare variables with `let` or `var`")
        } else {
            error
        })
    }

    fn block(&mut self) -> Parse<Block> {
        let start = self.expect("{")?;
        self.nested(false, |p| {
            let mut stmts = Vec::new();
            p.skip_semicolons();
            while !p.at("}") {
                if p.peek() == &Tok::Eof {
                    let mut error = p.error(start, "this `{` is never closed");
                    error.incomplete = true;
                    return Err(error);
                }
                stmts.push(p.statement()?);
                p.end_statement()?;
            }
            let span = start.to(p.advance().span);
            Ok(Block { stmts, span })
        })
    }

    fn statement(&mut self) -> Parse<Stmt> {
        let start = self.span();
        let kind = match self.peek() {
            Tok::Keyword(Keyword::Let) => self.let_statement(false)?,
            Tok::Keyword(Keyword::Var) => self.let_statement(true)?,
            Tok::Keyword(Keyword::Fn) if matches!(self.peek_at(1), Tok::Ident(_)) => {
                self.advance();
                let name = self.ident("a function name")?;
                StmtKind::Fn(self.fn_rest(Some(name), start)?)
            }
            _ if self.at_fast() => {
                self.advance();
                self.advance();
                let name = self.ident("a function name")?;
                let mut decl = self.fn_rest(Some(name), start)?;
                decl.is_fast = true;
                StmtKind::Fn(decl)
            }
            Tok::Keyword(Keyword::Struct) => self.struct_statement()?,
            Tok::Keyword(Keyword::Enum) => self.enum_statement()?,
            Tok::Keyword(Keyword::Import) => self.import_statement()?,
            Tok::Keyword(Keyword::Test) => self.test_statement()?,
            Tok::Keyword(Keyword::Assert) => {
                self.advance();
                let condition = self.expr()?;
                let message = if self.eat(",") {
                    Some(self.expr()?)
                } else {
                    None
                };
                StmtKind::Assert { condition, message }
            }
            _ => StmtKind::Expr(self.statement_expr()?),
        };
        Ok(Stmt {
            kind,
            span: start.to(self.previous_span()),
        })
    }

    /// `fast` is only special in front of `fn`, so it can still be a name.
    fn at_fast(&self) -> bool {
        matches!(self.peek(), Tok::Ident(name) if &**name == "fast")
            && self.peek_at(1) == &Tok::Keyword(Keyword::Fn)
    }

    fn let_statement(&mut self, mutable: bool) -> Parse<StmtKind> {
        self.advance();
        let mut pattern = self.pattern()?;
        // `let MAX = 100` declares a variable. It does not compare with a type.
        if let PatternKind::Variant(TypePath { module: None, name }, None) = &pattern.kind {
            pattern.kind = PatternKind::Bind(name.name.clone());
        }
        let ty = self.annotation()?;
        if !self.at("=") {
            let error = self.unexpected("`=`");
            return Err(error.with_hint("every variable needs a value, which can be `nil`"));
        }
        self.advance();
        let value = self.expr()?;
        Ok(StmtKind::Let {
            pattern,
            mutable,
            ty,
            value,
        })
    }

    // --- Types ---

    /// Parses `: int`, if there is a colon.
    fn annotation(&mut self) -> Parse<Option<TypeExpr>> {
        match self.eat(":") {
            true => self.type_expr().map(Some),
            false => Ok(None),
        }
    }

    fn type_expr(&mut self) -> Parse<TypeExpr> {
        let start = self.span();
        let kind = if self.eat("[") {
            let item = self.nested(true, |p| {
                let item = p.type_expr()?;
                p.expect("]")?;
                Ok(item)
            })?;
            TypeExprKind::List(Box::new(item))
        } else if self.at_keyword(Keyword::Nil) {
            let span = self.advance().span;
            let name = "nil".into();
            TypeExprKind::Name(TypePath {
                module: None,
                name: Ident { name, span },
            })
        } else if self.at("{") {
            let error = self.error(start, "expected a type, found `{`");
            return Err(error.with_hint("the type of every map is `map`"));
        } else {
            let first = self.ident("a type")?;
            let path = if self.eat(".") {
                TypePath {
                    module: Some(first),
                    name: self.ident("a type")?,
                }
            } else {
                TypePath {
                    module: None,
                    name: first,
                }
            };
            if self.at("[") || self.at("<") {
                let error = self.unexpected("the end of the type");
                return Err(error.with_hint("write a list of floats as `[float]`"));
            }
            TypeExprKind::Name(path)
        };
        let mut ty = TypeExpr {
            kind,
            span: start.to(self.previous_span()),
        };
        if self.eat("?") {
            ty = TypeExpr {
                kind: TypeExprKind::Optional(Box::new(ty)),
                span: start.to(self.previous_span()),
            };
        }
        Ok(ty)
    }

    fn import_statement(&mut self) -> Parse<StmtKind> {
        self.advance();
        let path_span = self.span();
        let path: Name = match self.peek() {
            Tok::Str(parts) => match parts.as_slice() {
                [StrPart::Text(text)] => text.as_str().into(),
                _ => return Err(self.error(path_span, "an import path must be plain text")),
            },
            _ => return Err(self.unexpected("the path of a file, in quotes")),
        };
        self.advance();
        let alias = if self.eat_keyword(Keyword::As) {
            self.ident("a module name")?
        } else {
            let stem = path.rsplit('/').next().unwrap_or(&path);
            let stem = stem.strip_suffix(".loq").unwrap_or(stem);
            let valid = stem.chars().all(|c| c.is_alphanumeric() || c == '_')
                && !stem.starts_with(|c: char| c.is_ascii_digit())
                && !stem.is_empty()
                && !Keyword::ALL.contains(&stem);
            if !valid {
                let error = self.error(path_span, "this file name cannot be a module name");
                return Err(error.with_hint("add `as` and a name of your choice"));
            }
            Ident {
                name: stem.into(),
                span: path_span,
            }
        };
        Ok(StmtKind::Import {
            path,
            path_span,
            alias,
        })
    }

    fn test_statement(&mut self) -> Parse<StmtKind> {
        let start = self.advance().span;
        let name: Name = match self.peek() {
            Tok::Str(parts) => match parts.as_slice() {
                [StrPart::Text(text)] => text.as_str().into(),
                _ => return Err(self.error(self.span(), "a test name must be plain text")),
            },
            _ => return Err(self.unexpected("the name of the test, in quotes")),
        };
        self.advance();
        let body = self.test_body(start)?;
        if body.is_generator {
            return Err(self.error(start, "a test cannot use `yield`"));
        }
        Ok(StmtKind::Test { name, body })
    }

    fn struct_statement(&mut self) -> Parse<StmtKind> {
        self.advance();
        let name = self.type_name("a struct name")?;
        let fields = if self.at("(") {
            self.fields()?
        } else {
            Vec::new()
        };
        let methods = if self.at("{") {
            self.advance();
            self.nested(false, |p| p.methods())?
        } else {
            Vec::new()
        };
        Ok(StmtKind::Type(TypeDecl {
            variants: vec![VariantDecl {
                name: name.clone(),
                fields,
            }],
            name,
            is_enum: false,
            methods,
        }))
    }

    fn enum_statement(&mut self) -> Parse<StmtKind> {
        self.advance();
        let name = self.type_name("an enum name")?;
        self.expect("{")?;
        let (variants, methods) = self.nested(false, |p| {
            let mut variants: Vec<VariantDecl> = Vec::new();
            while matches!(p.peek(), Tok::Ident(_)) {
                let name = p.type_name("a variant name")?;
                if variants.iter().any(|v| v.name.name == name.name) {
                    let message = format!("the variant `{}` is declared twice", name.name);
                    return Err(p.error(name.span, message));
                }
                let fields = if p.at("(") { p.fields()? } else { Vec::new() };
                variants.push(VariantDecl { name, fields });
                if !p.eat(",") && !p.tokens[p.pos].newline_before && !p.at("}") {
                    return Err(p.unexpected("`,` or a new line"));
                }
            }
            Ok((variants, p.methods()?))
        })?;
        if variants.is_empty() {
            return Err(self.error(name.span, "an enum needs at least one variant"));
        }
        Ok(StmtKind::Type(TypeDecl {
            name,
            is_enum: true,
            variants,
            methods,
        }))
    }

    /// Patterns tell variants from variables by the first letter, so the case
    /// of type names matters.
    fn type_name(&mut self, wanted: &str) -> Parse<Ident> {
        let ident = self.ident(wanted)?;
        if is_type_name(&ident.name) {
            return Ok(ident);
        }
        let mut chars = ident.name.chars();
        let fixed: String = chars
            .next()
            .into_iter()
            .flat_map(char::to_uppercase)
            .chain(chars)
            .collect();
        let error = self.error(ident.span, "type names start with a capital letter");
        Err(error.with_hint(format!("rename it to `{fixed}`")))
    }

    fn fields(&mut self) -> Parse<Vec<FieldDecl>> {
        self.expect("(")?;
        let (fields, _) = self.list(")", |p| {
            let ident = p.ident("a field name")?;
            let ty = p.annotation()?;
            Ok(FieldDecl { ident, ty })
        })?;
        for (i, field) in fields.iter().enumerate() {
            if fields[..i].iter().any(|f| f.ident.name == field.ident.name) {
                let message = format!("the field `{}` is declared twice", field.ident.name);
                return Err(self.error(field.ident.span, message));
            }
        }
        Ok(fields)
    }

    /// Parses methods up to and including the closing brace.
    fn methods(&mut self) -> Parse<Vec<FnDecl>> {
        let mut methods: Vec<FnDecl> = Vec::new();
        while !self.eat("}") {
            let start = self.span();
            let is_fast = self.at_fast();
            if is_fast {
                self.advance();
            }
            if !self.at_keyword(Keyword::Fn) {
                return Err(self.unexpected("a method or `}`"));
            }
            self.advance();
            const OPERATORS: &[&str] = &["+", "-", "*", "/", "//", "%", "**"];
            let name = match self.peek() {
                Tok::Sym(sym) if OPERATORS.contains(sym) => {
                    let name: Name = (*sym).into();
                    let span = self.advance().span;
                    Ident { name, span }
                }
                _ => self.ident("a method name")?,
            };
            let taken = |m: &FnDecl| m.name.as_ref().is_some_and(|n| n.name == name.name);
            if methods.iter().any(taken) {
                let message = format!("the method `{}` is declared twice", name.name);
                return Err(self.error(name.span, message));
            }
            let mut method = self.fn_rest(Some(name), start)?;
            method.is_fast = is_fast;
            methods.push(method);
            self.skip_semicolons();
        }
        Ok(methods)
    }

    // --- Functions ---

    /// Parses the parameters and the body of a function.
    fn fn_rest(&mut self, name: Option<Ident>, start: Span) -> Parse<FnDecl> {
        self.functions.push(FunctionContext::default());
        self.expect("(")?;
        let (params, _) = self.list(")", |p| {
            let start = p.span();
            let is_pattern = p.at("[")
                || p.at("{")
                || matches!(p.peek(), Tok::Ident(name) if is_type_name(name));
            let (ident, pattern) = if is_pattern {
                let pattern = p.pattern()?;
                let name = format!("argument at {}", start.start).into();
                (Ident { name, span: start }, Some(pattern))
            } else {
                (p.ident("a parameter name")?, None)
            };
            let ty = p.annotation()?;
            let default = if p.eat("=") { Some(p.expr()?) } else { None };
            Ok(Param {
                ident,
                pattern,
                ty,
                default,
            })
        })?;
        for (i, param) in params.iter().enumerate() {
            let name = &param.ident.name;
            if params[..i].iter().any(|p| &p.ident.name == name) {
                let message = format!("the parameter `{name}` is declared twice");
                return Err(self.error(param.ident.span, message));
            }
            if param.default.is_none() && i > 0 && params[i - 1].default.is_some() {
                let message = "parameters with a default must come last";
                return Err(self.error(params[i - 1].ident.span, message));
            }
        }
        let returns = match self.eat("->") {
            true => Some(self.type_expr()?),
            false => None,
        };
        let context = self.functions.pop().unwrap_or_default();
        let signature = Signature {
            name,
            params,
            returns,
            start,
        };
        self.fn_body_with(context, signature, |p| {
            if p.at("{") {
                return p.block();
            }
            if !p.at("=>") {
                let error = p.unexpected("`{` or `=>`");
                return Err(match p.at(":") {
                    true => error.with_hint("the type of the result comes after `->`"),
                    false => error,
                });
            }
            p.advance();
            let body = p.nested(p.ignore_newlines, |p| p.statement_expr())?;
            let span = body.span;
            let stmts = vec![Stmt {
                kind: StmtKind::Expr(body),
                span,
            }];
            Ok(Block { stmts, span })
        })
    }

    fn test_body(&mut self, start: Span) -> Parse<FnDecl> {
        let signature = Signature {
            name: None,
            params: Vec::new(),
            returns: None,
            start,
        };
        self.fn_body_with(FunctionContext::default(), signature, |p| p.block())
    }

    fn fn_body_with(
        &mut self,
        context: FunctionContext,
        signature: Signature,
        body: impl FnOnce(&mut Self) -> Parse<Block>,
    ) -> Parse<FnDecl> {
        self.functions.push(context);
        let body = body(self)?;
        let context = self.functions.pop().unwrap_or_default();
        let outer = self.function();
        outer.inner_names.extend(context.names);
        outer
            .inner_names
            .extend(context.inner_names.iter().cloned());
        Ok(FnDecl {
            name: signature.name,
            params: signature.params,
            returns: signature.returns,
            body,
            is_generator: context.has_yield,
            is_fast: false,
            inner_names: context.inner_names,
            span: signature.start.to(self.previous_span()),
        })
    }

    // --- Expressions ---

    /// An expression or an assignment. Assignments are only allowed where the
    /// result is not used.
    fn statement_expr(&mut self) -> Parse<Expr> {
        let target = self.expr()?;
        let op = match self.peek() {
            Tok::Sym("=") => None,
            Tok::Sym("+=") => Some(BinOp::Add),
            Tok::Sym("-=") => Some(BinOp::Sub),
            Tok::Sym("*=") => Some(BinOp::Mul),
            Tok::Sym("/=") => Some(BinOp::Div),
            Tok::Sym("//=") => Some(BinOp::FloorDiv),
            Tok::Sym("%=") => Some(BinOp::Rem),
            Tok::Sym("**=") => Some(BinOp::Pow),
            _ => return Ok(target),
        };
        let is_place = match &target.kind {
            ExprKind::Ident(_) | ExprKind::Field(..) | ExprKind::Index(..) => true,
            ExprKind::Method(_, name, _) => self.text_starts_with(name.span, "["),
            _ => false,
        };
        if !is_place {
            return Err(self.error(target.span, "this cannot be assigned to"));
        }
        self.advance();
        let value = self.expr()?;
        let span = target.span.to(value.span);
        if let ExprKind::Method(object, name, indexes) = target.kind {
            return Ok(set_at(*object, name.span, indexes, op, value, span));
        }
        Ok(Expr {
            kind: ExprKind::Assign {
                target: Box::new(target),
                op,
                value: Box::new(value),
            },
            span,
        })
    }

    fn expr(&mut self) -> Parse<Expr> {
        self.nested(self.ignore_newlines, |p| p.binary(0))
    }

    fn boxed_expr(&mut self) -> Parse<Box<Expr>> {
        self.expr().map(Box::new)
    }

    fn binary(&mut self, min: u8) -> Parse<Expr> {
        let mut left = self.unary()?;
        let mut links = 0;
        while let Some(infix) = self.infix() {
            let (power, right_assoc) = infix.precedence();
            if power < min {
                break;
            }
            links += 1;
            if links > MAX_CHAIN {
                return Err(self.error(self.span(), "this expression is too long"));
            }
            self.advance();
            if infix == Infix::Op(BinOp::NotIn) {
                self.advance();
            }
            let right = self.binary(if right_assoc { power } else { power + 1 })?;
            let span = left.span.to(right.span);
            let kind = match infix {
                Infix::Op(op) => {
                    let comparison = |op: BinOp| op as u8 >= BinOp::Eq as u8;
                    if let ExprKind::Binary(previous, ..) = left.kind {
                        let in_parens = left.span.end < self.tokens[self.pos].span.start
                            && self.text_starts_with(left.span, "(");
                        if comparison(previous) && comparison(op) && !in_parens {
                            let error = self.error(span, "comparisons cannot be chained");
                            return Err(error.with_hint("join two comparisons with `and`"));
                        }
                    }
                    ExprKind::Binary(op, Box::new(left), Box::new(right))
                }
                Infix::And => ExprKind::And(Box::new(left), Box::new(right)),
                Infix::Or => ExprKind::Or(Box::new(left), Box::new(right)),
                Infix::Range { inclusive } => ExprKind::Range {
                    start: Box::new(left),
                    end: Box::new(right),
                    inclusive,
                },
                Infix::Pipe => pipe(left, right),
            };
            left = Expr { kind, span };
        }
        Ok(left)
    }

    fn text_starts_with(&self, span: Span, prefix: &str) -> bool {
        self.source.text[span.start as usize..].starts_with(prefix)
    }

    /// The infix operator at the current position, if the expression goes on.
    fn infix(&self) -> Option<Infix> {
        let infix = match self.peek() {
            Tok::Keyword(Keyword::And) => Infix::And,
            Tok::Keyword(Keyword::Or) => Infix::Or,
            Tok::Keyword(Keyword::In) => Infix::Op(BinOp::In),
            Tok::Keyword(Keyword::Not) if self.peek_at(1) == &Tok::Keyword(Keyword::In) => {
                Infix::Op(BinOp::NotIn)
            }
            Tok::Sym(sym) => match *sym {
                "|>" => Infix::Pipe,
                ".." => Infix::Range { inclusive: false },
                "..=" => Infix::Range { inclusive: true },
                "+" => Infix::Op(BinOp::Add),
                "-" => Infix::Op(BinOp::Sub),
                "*" => Infix::Op(BinOp::Mul),
                "/" => Infix::Op(BinOp::Div),
                "//" => Infix::Op(BinOp::FloorDiv),
                "%" => Infix::Op(BinOp::Rem),
                "**" => Infix::Op(BinOp::Pow),
                "==" => Infix::Op(BinOp::Eq),
                "!=" => Infix::Op(BinOp::Ne),
                "<" => Infix::Op(BinOp::Lt),
                "<=" => Infix::Op(BinOp::Le),
                ">" => Infix::Op(BinOp::Gt),
                ">=" => Infix::Op(BinOp::Ge),
                _ => return None,
            },
            _ => return None,
        };
        // Pipes and logical operators may start a line, because nothing else
        // can start with them. `-` cannot, since `-x` is an expression.
        let may_start_line = matches!(infix, Infix::Pipe | Infix::And | Infix::Or);
        (may_start_line || !self.at_line_start()).then_some(infix)
    }

    fn unary(&mut self) -> Parse<Expr> {
        let start = self.span();
        if self.eat("-") {
            // `-2 ** 2` is `-(2 ** 2)`, as in mathematics.
            let operand = self.nested(self.ignore_newlines, |p| p.binary(POWER_OF_POW))?;
            let span = start.to(operand.span);
            let kind = match operand.kind {
                ExprKind::Int(n) => ExprKind::Int(n.wrapping_neg()),
                ExprKind::Float(n) => ExprKind::Float(-n),
                _ => ExprKind::Neg(Box::new(operand)),
            };
            return Ok(Expr { kind, span });
        }
        if self.eat_keyword(Keyword::Not) {
            let operand = self.nested(self.ignore_newlines, |p| p.binary(POWER_OF_COMPARE))?;
            let span = start.to(operand.span);
            return Ok(Expr {
                kind: ExprKind::Not(Box::new(operand)),
                span,
            });
        }
        self.postfix()
    }

    fn postfix(&mut self) -> Parse<Expr> {
        let mut expr = self.primary()?;
        let mut links = 0;
        loop {
            links += 1;
            if links > MAX_CHAIN {
                return Err(self.error(self.span(), "this expression is too long"));
            }
            let kind = if self.at("(") && !self.at_line_start() {
                self.advance();
                let (args, _) = self.list(")", |p| p.expr())?;
                ExprKind::Call(Box::new(expr), args)
            } else if self.at("[") && !self.at_line_start() {
                self.advance();
                let bracket = self.previous_span();
                let (index, more) = self.nested(true, |p| {
                    let index = p.expr()?;
                    if p.eat(",") {
                        return Ok((index, p.list("]", |p| p.expr())?.0));
                    }
                    p.expect("]")?;
                    Ok((index, Vec::new()))
                })?;
                if more.is_empty() {
                    ExprKind::Index(Box::new(expr), Box::new(index))
                } else {
                    let indexes = [index].into_iter().chain(more).collect();
                    ExprKind::Method(Box::new(expr), named("at", bracket), indexes)
                }
            } else if self.eat(".") {
                let name = self.ident("a field or method name")?;
                if self.at("(") && !self.at_line_start() {
                    self.advance();
                    let (args, _) = self.list(")", |p| p.expr())?;
                    ExprKind::Method(Box::new(expr), name, args)
                } else {
                    ExprKind::Field(Box::new(expr), name)
                }
            } else {
                return Ok(expr);
            };
            let start = match &kind {
                ExprKind::Call(e, _)
                | ExprKind::Index(e, _)
                | ExprKind::Method(e, ..)
                | ExprKind::Field(e, _) => e.span,
                _ => self.span(),
            };
            expr = Expr {
                kind,
                span: start.to(self.previous_span()),
            };
        }
    }

    fn primary(&mut self) -> Parse<Expr> {
        let start = self.span();
        let kind = match self.peek().clone() {
            Tok::Int(n) => {
                self.advance();
                ExprKind::Int(n)
            }
            Tok::Float(n) => {
                self.advance();
                ExprKind::Float(n)
            }
            Tok::Str(parts) => {
                self.advance();
                self.string(parts, start)?
            }
            Tok::Ident(name) => {
                self.advance();
                self.mention(&name);
                ExprKind::Ident(name)
            }
            Tok::Sym("(") => {
                self.advance();
                let inner = self.nested(true, |p| {
                    let inner = p.expr()?;
                    p.expect(")")?;
                    Ok(inner)
                })?;
                return Ok(Expr {
                    kind: inner.kind,
                    span: start.to(self.previous_span()),
                });
            }
            Tok::Sym("[") => {
                self.advance();
                self.list_literal(start)?
            }
            Tok::Sym("{") if self.at_map() => {
                self.advance();
                let (entries, _) = self.list("}", |p| {
                    let span = p.span();
                    let key = match p.peek().clone() {
                        Tok::Ident(name) => {
                            p.advance();
                            Expr {
                                kind: ExprKind::Str(name),
                                span,
                            }
                        }
                        Tok::Keyword(_) => return Err(p.unexpected("a key")),
                        _ => p.unary()?,
                    };
                    p.expect(":")?;
                    Ok((key, p.expr()?))
                })?;
                ExprKind::Map(entries)
            }
            Tok::Sym("{") => ExprKind::Block(self.block()?),
            Tok::Keyword(keyword) => return self.keyword_expr(keyword),
            _ => {
                let error = self.unexpected("an expression");
                let infix = self.infix_at_line_start();
                return Err(if infix {
                    error.with_hint("to continue a line, end it with the operator")
                } else {
                    error
                });
            }
        };
        Ok(Expr {
            kind,
            span: start.to(self.previous_span()),
        })
    }

    fn infix_at_line_start(&self) -> bool {
        let operator = matches!(self.peek(), Tok::Sym(s) if "+*/%<=>=!=**//".contains(s));
        operator && self.at_line_start()
    }

    /// Tells `{name: value}` from a block, looking at most two tokens ahead.
    fn at_map(&self) -> bool {
        match self.peek_at(1) {
            Tok::Sym("}") => true,
            Tok::Ident(_) | Tok::Str(_) | Tok::Int(_) => self.peek_at(2) == &Tok::Sym(":"),
            _ => false,
        }
    }

    fn string(&mut self, parts: Vec<StrPart>, span: Span) -> Parse<ExprKind> {
        if let [StrPart::Text(text)] = parts.as_slice() {
            return Ok(ExprKind::Str(text.as_str().into()));
        }
        let mut exprs = Vec::new();
        for part in parts {
            exprs.push(match part {
                StrPart::Text(text) => Expr {
                    kind: ExprKind::Str(text.into()),
                    span,
                },
                StrPart::Code(tokens) => {
                    let saved_tokens = std::mem::replace(&mut self.tokens, tokens);
                    let saved_pos = std::mem::replace(&mut self.pos, 0);
                    let expr = self.nested(true, |p| {
                        let expr = p.expr()?;
                        if p.peek() != &Tok::Eof {
                            return Err(p.unexpected("`}`"));
                        }
                        Ok(expr)
                    });
                    self.tokens = saved_tokens;
                    self.pos = saved_pos;
                    // The string itself is closed, so more input cannot help.
                    expr.map_err(|mut error| {
                        error.incomplete = false;
                        error
                    })?
                }
            });
        }
        Ok(ExprKind::Interpolation(exprs))
    }

    fn keyword_expr(&mut self, keyword: Keyword) -> Parse<Expr> {
        let start = self.advance().span;
        let kind = match keyword {
            Keyword::Nil => ExprKind::Nil,
            Keyword::True => ExprKind::Bool(true),
            Keyword::False => ExprKind::Bool(false),
            Keyword::Fn => ExprKind::Lambda(Box::new(self.fn_rest(None, start)?)),
            Keyword::If => self.if_rest()?,
            Keyword::Match => self.match_rest()?,
            Keyword::While => {
                let condition = self.boxed_expr()?;
                ExprKind::While(condition, self.block()?)
            }
            Keyword::For => {
                let mut patterns = vec![self.pattern()?];
                if self.eat(",") {
                    patterns.push(self.pattern()?);
                }
                self.expect_keyword(Keyword::In)?;
                let iterable = self.boxed_expr()?;
                ExprKind::For {
                    patterns,
                    iterable,
                    body: self.block()?,
                }
            }
            Keyword::Try => {
                let body = self.block()?;
                self.expect_keyword(Keyword::Catch)?;
                let name = if self.at("{") {
                    None
                } else {
                    Some(self.ident("a name for the error")?)
                };
                ExprKind::Try {
                    body,
                    name,
                    handler: self.block()?,
                }
            }
            Keyword::Throw => ExprKind::Throw(self.boxed_expr()?),
            Keyword::Return => ExprKind::Return(self.optional_expr()?),
            Keyword::Yield => {
                if self.functions.len() == 1 {
                    return Err(self.error(start, "`yield` only works inside a function"));
                }
                self.function().has_yield = true;
                ExprKind::Yield(self.optional_expr()?)
            }
            Keyword::Break => ExprKind::Break,
            Keyword::Continue => ExprKind::Continue,
            _ => {
                self.pos -= 1;
                return Err(self.unexpected("an expression"));
            }
        };
        Ok(Expr {
            kind,
            span: start.to(self.previous_span()),
        })
    }

    /// The operand of `return` and `yield`, which may be left out.
    fn optional_expr(&mut self) -> Parse<Option<Box<Expr>>> {
        let ended = self.at_line_start()
            || matches!(
                self.peek(),
                Tok::Eof | Tok::Sym("}" | ")" | "]" | "," | ";")
            );
        if ended {
            return Ok(None);
        }
        self.boxed_expr().map(Some)
    }

    fn if_rest(&mut self) -> Parse<ExprKind> {
        let condition = self.boxed_expr()?;
        if self.at("=") {
            let error = self.unexpected("`{`");
            return Err(error.with_hint("compare with `==`"));
        }
        let then = self.block()?;
        let otherwise = if self.eat_keyword(Keyword::Else) {
            let start = self.span();
            let kind = if self.eat_keyword(Keyword::If) {
                self.nested(self.ignore_newlines, |p| p.if_rest())?
            } else {
                ExprKind::Block(self.block()?)
            };
            Some(Box::new(Expr {
                kind,
                span: start.to(self.previous_span()),
            }))
        } else {
            None
        };
        Ok(ExprKind::If {
            condition,
            then,
            otherwise,
        })
    }

    fn match_rest(&mut self) -> Parse<ExprKind> {
        let subject = self.boxed_expr()?;
        let open = self.expect("{")?;
        let arms = self.nested(false, |p| {
            let mut arms = Vec::new();
            while !p.eat("}") {
                let pattern = p.pattern()?;
                let guard = if p.eat_keyword(Keyword::If) {
                    Some(p.expr()?)
                } else {
                    None
                };
                p.expect("=>")?;
                let body = p.statement_expr()?;
                arms.push(Arm {
                    pattern,
                    guard,
                    body,
                });
                if !p.eat(",") && !p.at("}") && !p.tokens[p.pos].newline_before {
                    return Err(p.unexpected("`,` or a new line after this arm"));
                }
            }
            Ok(arms)
        })?;
        if arms.is_empty() {
            return Err(self.error(open, "a `match` needs at least one arm"));
        }
        Ok(ExprKind::Match(subject, arms))
    }

    // --- Patterns ---

    fn pattern(&mut self) -> Parse<Pattern> {
        let first = self.nested(self.ignore_newlines, |p| p.simple_pattern())?;
        if !self.at("|") {
            return Ok(first);
        }
        let mut options = vec![first];
        while self.eat("|") {
            options.push(self.simple_pattern()?);
        }
        let span = options[0].span.to(self.previous_span());
        let mut bound = false;
        for option in &options {
            option.each_binding(&mut |_, _| bound = true);
        }
        if bound {
            return Err(self.error(span, "patterns joined with `|` cannot bind variables"));
        }
        Ok(Pattern {
            kind: PatternKind::Or(options),
            span,
        })
    }

    fn simple_pattern(&mut self) -> Parse<Pattern> {
        let start = self.span();
        let kind = match self.peek().clone() {
            Tok::Ident(name) if &*name == "_" => {
                self.advance();
                PatternKind::Wildcard
            }
            Tok::Ident(name) if is_type_name(&name) || self.peek_at(1) == &Tok::Sym(".") => {
                let mut ident = self.ident("a type name")?;
                let mut module = None;
                if self.eat(".") {
                    let name = self.type_name("a type name")?;
                    module = Some(std::mem::replace(&mut ident, name));
                }
                let path = TypePath {
                    module,
                    name: ident,
                };
                let fields = if self.eat("(") {
                    Some(self.list(")", |p| p.pattern())?.0)
                } else {
                    None
                };
                PatternKind::Variant(path, fields)
            }
            Tok::Ident(name) => {
                self.advance();
                PatternKind::Bind(name)
            }
            Tok::Sym("[") => {
                self.advance();
                self.list_pattern()?
            }
            Tok::Sym("{") => {
                self.advance();
                let (entries, _) = self.list("}", |p| {
                    let key = match p.peek().clone() {
                        Tok::Str(parts) => match parts.as_slice() {
                            [StrPart::Text(text)] => {
                                p.advance();
                                p.expect(":")?;
                                return Ok((text.as_str().into(), p.pattern()?));
                            }
                            _ => return Err(p.unexpected("a plain key")),
                        },
                        _ => p.ident("a key")?,
                    };
                    let value = if p.eat(":") {
                        p.pattern()?
                    } else {
                        Pattern {
                            kind: PatternKind::Bind(key.name.clone()),
                            span: key.span,
                        }
                    };
                    Ok((key.name, value))
                })?;
                PatternKind::Map(entries)
            }
            _ => {
                let literal = self.literal_pattern()?;
                let inclusive = self.at("..=");
                if inclusive || self.at("..") {
                    self.advance();
                    PatternKind::Range {
                        start: literal,
                        end: self.literal_pattern()?,
                        inclusive,
                    }
                } else {
                    PatternKind::Literal(literal)
                }
            }
        };
        Ok(Pattern {
            kind,
            span: start.to(self.previous_span()),
        })
    }

    fn literal_pattern(&mut self) -> Parse<Expr> {
        let literal = matches!(
            self.peek(),
            Tok::Int(_)
                | Tok::Float(_)
                | Tok::Str(_)
                | Tok::Sym("-")
                | Tok::Keyword(Keyword::Nil | Keyword::True | Keyword::False)
        );
        if !literal {
            return Err(self.unexpected("a pattern"));
        }
        let expr = self.unary()?;
        match expr.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Str(_)
            | ExprKind::Nil
            | ExprKind::Bool(_) => Ok(expr),
            _ => Err(self.error(expr.span, "a pattern must be a plain value")),
        }
    }

    /// Parses `1, 2]` or `x * 2 for x in xs if x > 0]`.
    fn list_literal(&mut self, start: Span) -> Parse<ExprKind> {
        let mut clauses = Vec::new();
        let (mut items, end) = self.list("]", |p| {
            let item = p.expr()?;
            if clauses.is_empty() && p.at_keyword(Keyword::For) {
                clauses = p.comprehension()?;
                if p.at(",") {
                    return Err(p.unexpected("`]`"));
                }
            }
            Ok(item)
        })?;
        if clauses.is_empty() {
            return Ok(ExprKind::List(items));
        }
        if items.len() > 1 {
            let message = "a list with `for` has one expression before it";
            return Err(self.error(items[0].span, message));
        }
        let span = start.to(end);
        let expr = |kind| Expr { kind, span };
        let stmt = |expr| Stmt {
            kind: StmtKind::Expr(expr),
            span,
        };
        // Becomes a block that pushes to a list, whose name no program has.
        let name: Name = format!("list at {}", start.start).into();
        let list = || Box::new(expr(ExprKind::Ident(name.clone())));
        let item = items.remove(0);
        let push = Ident {
            name: "push".into(),
            span: item.span,
        };
        let mut body = Expr {
            span: item.span,
            kind: ExprKind::Method(list(), push, vec![item]),
        };
        for clause in clauses.into_iter().rev() {
            let block = Block {
                stmts: vec![stmt(body)],
                span,
            };
            body = expr(match clause {
                Clause::For(patterns, iterable) => ExprKind::For {
                    patterns,
                    iterable,
                    body: block,
                },
                Clause::If(condition) => ExprKind::If {
                    condition,
                    then: block,
                    otherwise: None,
                },
            });
        }
        let declare = StmtKind::Let {
            pattern: Pattern {
                kind: PatternKind::Bind(name.clone()),
                span,
            },
            mutable: false,
            ty: None,
            value: expr(ExprKind::List(Vec::new())),
        };
        let declare = Stmt {
            kind: declare,
            span,
        };
        let stmts = vec![declare, stmt(body), stmt(*list())];
        Ok(ExprKind::Block(Block { stmts, span }))
    }

    fn comprehension(&mut self) -> Parse<Vec<Clause>> {
        let mut clauses = Vec::new();
        loop {
            if self.eat_keyword(Keyword::For) {
                let mut patterns = vec![self.pattern()?];
                if self.eat(",") {
                    patterns.push(self.pattern()?);
                }
                self.expect_keyword(Keyword::In)?;
                clauses.push(Clause::For(patterns, self.boxed_expr()?));
            } else if self.eat_keyword(Keyword::If) {
                clauses.push(Clause::If(self.boxed_expr()?));
            } else {
                return Ok(clauses);
            }
        }
    }

    fn list_pattern(&mut self) -> Parse<PatternKind> {
        let mut before = Vec::new();
        let mut rest = None;
        let (after, _) = self.list("]", |p| {
            let start = p.span();
            if p.eat("..") {
                if rest.is_some() {
                    return Err(p.error(start, "a list pattern can have only one `..`"));
                }
                let name = match p.peek() {
                    Tok::Ident(_) => Some(p.ident("a name")?),
                    _ => None,
                };
                rest = Some(name);
                return Ok(None);
            }
            let item = p.pattern()?;
            if rest.is_none() {
                before.push(item);
                return Ok(None);
            }
            Ok(Some(item))
        })?;
        Ok(PatternKind::List {
            before,
            rest,
            after: after.into_iter().flatten().collect(),
        })
    }
}

fn is_type_name(name: &str) -> bool {
    name.starts_with(char::is_uppercase)
}

/// `x |> f(y)` calls `f(x, y)`, and `x |> f` calls `f(x)`.
fn pipe(left: Expr, right: Expr) -> ExprKind {
    match right.kind {
        ExprKind::Call(callee, mut args) => {
            args.insert(0, left);
            ExprKind::Call(callee, args)
        }
        // `x |> module.f(y)`
        ExprKind::Method(receiver, name, mut args) => {
            args.insert(0, left);
            ExprKind::Method(receiver, name, args)
        }
        _ => ExprKind::Call(Box::new(right), vec![left]),
    }
}

const POWER_OF_COMPARE: u8 = 4;
const POWER_OF_POW: u8 = 8;

#[derive(Clone, Copy, PartialEq)]
enum Infix {
    Op(BinOp),
    And,
    Or,
    Pipe,
    Range { inclusive: bool },
}

impl Infix {
    /// Returns the binding power, and whether the operator groups to the right.
    fn precedence(self) -> (u8, bool) {
        match self {
            Infix::Pipe => (1, false),
            Infix::Or => (2, false),
            Infix::And => (3, false),
            Infix::Range { .. } => (5, false),
            Infix::Op(op) => match op {
                BinOp::Add | BinOp::Sub => (6, false),
                BinOp::Mul | BinOp::Div | BinOp::FloorDiv | BinOp::Rem => (7, false),
                BinOp::Pow => (POWER_OF_POW, true),
                _ => (POWER_OF_COMPARE, false),
            },
        }
    }
}

fn named(name: &str, span: Span) -> Ident {
    let name = name.into();
    Ident { name, span }
}

/// `m[i, j] = value` is `m.set(i, j, value)`, and `m[i, j] += value` is
/// `m.set(i, j, m.at(i, j) + value)`, where everything is worked out once.
fn set_at(
    mut object: Expr,
    bracket: Span,
    mut indexes: Vec<Expr>,
    op: Option<BinOp>,
    value: Expr,
    span: Span,
) -> Expr {
    let mut stmts = Vec::new();
    let value = match op {
        None => value,
        Some(op) => {
            let place = object.span.to(bracket);
            let again = Box::new(twice(&mut object, "object@", &mut stmts));
            let indexes = indexes.iter_mut().enumerate();
            let args = indexes.map(|(i, index)| twice(index, &format!("index{i}@"), &mut stmts));
            let args = args.collect();
            let old = Expr {
                kind: ExprKind::Method(again, named("at", bracket), args),
                span: place,
            };
            let kind = ExprKind::Binary(op, Box::new(old), Box::new(value));
            Expr { kind, span }
        }
    };
    indexes.push(value);
    let kind = ExprKind::Method(Box::new(object), named("set", bracket), indexes);
    let set = Expr { kind, span };
    if stmts.is_empty() {
        return set;
    }
    let kind = StmtKind::Expr(set);
    stmts.push(Stmt { kind, span });
    let kind = ExprKind::Block(Block { stmts, span });
    Expr { kind, span }
}

/// Makes a second expression with the same value. Anything that is not just a
/// name or a number goes into a variable first, so that it runs once.
fn twice(expr: &mut Expr, name: &str, stmts: &mut Vec<Stmt>) -> Expr {
    if let Some(copy) = copy(expr) {
        return copy;
    }
    // No program can contain a name with an `@`.
    let name: Name = name.into();
    let span = expr.span;
    let read = || Expr {
        kind: ExprKind::Ident(name.clone()),
        span,
    };
    let value = std::mem::replace(expr, read());
    let kind = PatternKind::Bind(name.clone());
    let kind = StmtKind::Let {
        pattern: Pattern { kind, span },
        mutable: false,
        ty: None,
        value,
    };
    stmts.push(Stmt { kind, span });
    read()
}

fn copy(expr: &Expr) -> Option<Expr> {
    let kind = match &expr.kind {
        ExprKind::Ident(name) => ExprKind::Ident(name.clone()),
        ExprKind::Int(n) => ExprKind::Int(*n),
        ExprKind::Field(object, name) => ExprKind::Field(Box::new(copy(object)?), name.clone()),
        _ => return None,
    };
    let span = expr.span;
    Some(Expr { kind, span })
}
