//! Turns functions with type annotations into [typed code](crate::ir).
//!
//! Only a part of the language can run as machine code: numbers, lists, structs
//! with typed fields, loops and calls. This pass finds out which functions stay
//! within it, and says why the others do not. On the way it finds mistakes that
//! would otherwise only show up when the program runs.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::ast::{self, BinOp, Block, FnDecl, Ident, Name, PatternKind, StmtKind};
use crate::context::with_article;
use crate::diagnostic::{arity_message, suggest, Diagnostic, Source, Span};
use crate::globals::{Callable, Constant, GlobalKind, Globals, BUILTINS};
use crate::ir::{Builtin, Code, Expr, ExprKind, FuncId, Function, VarId, NEVER};
use crate::types::{Ty, TypeId, Types};
use crate::value::Kind;

/// Why a function has to be interpreted.
#[derive(Clone, Debug)]
pub struct Problem {
    pub diagnostic: Diagnostic,
    /// Whether the program is wrong, and not just beyond machine code.
    pub is_mistake: bool,
    /// The function that it calls and that cannot run as machine code.
    pub callee: Option<FuncId>,
}

/// A function that might run as machine code.
pub struct Candidate<'a> {
    pub id: FuncId,
    pub decl: &'a FnDecl,
    pub name: Name,
    pub params: Vec<TypeId>,
    pub returns: Option<TypeId>,
}

pub struct Lowered {
    pub id: FuncId,
    pub name: Name,
    pub span: Span,
    pub is_fast: bool,
    pub problems: Vec<Problem>,
}

/// Lowers the functions of one module, and adds them to the program.
pub fn lower(
    source: &Rc<Source>,
    module: usize,
    globals: &mut Globals,
    types: &mut Types,
    code: &mut Code,
    candidates: &[Candidate],
) -> Vec<Lowered> {
    let mut module = Module {
        source,
        module,
        globals,
        types,
        code,
        by_id: candidates.iter().map(|c| (c.id, c)).collect(),
        problems: HashMap::new(),
        started: HashSet::new(),
    };
    for candidate in candidates {
        module.function(candidate);
    }
    module.drop_callers(candidates);
    let mut problems = module.problems;
    candidates
        .iter()
        .map(|c| Lowered {
            id: c.id,
            name: c.name.clone(),
            span: c.decl.name.as_ref().map_or(c.decl.span, |name| name.span),
            is_fast: c.decl.is_fast,
            problems: problems.remove(&c.id).unwrap_or_default(),
        })
        .collect()
}

struct Module<'a> {
    source: &'a Rc<Source>,
    module: usize,
    globals: &'a mut Globals,
    types: &'a mut Types,
    code: &'a mut Code,
    by_id: HashMap<FuncId, &'a Candidate<'a>>,
    problems: HashMap<FuncId, Vec<Problem>>,
    started: HashSet<FuncId>,
}

impl<'a> Module<'a> {
    fn function(&mut self, candidate: &Candidate) {
        if !self.started.insert(candidate.id) {
            return;
        }
        let mut lowerer = Lowerer {
            vars: Vec::new(),
            scopes: vec![Vec::new()],
            returns: candidate.returns,
            declared: candidate.returns.is_some(),
            loops: 0,
            problems: Vec::new(),
            m: self,
        };
        let body = lowerer.body(candidate);
        let (vars, returns) = (lowerer.vars, lowerer.returns);
        let mut problems = lowerer.problems;
        if let (Some(body), true) = (body, problems.is_empty()) {
            if let Some(var) = vars.iter().find(|v| v.ty == VarType::EmptyList) {
                let error = Diagnostic::new(
                    self.source,
                    var.span,
                    format!("the type of the items of `{}` is not known", var.name),
                );
                let hint = format!("write it down, as in `var {}: [float] = []`", var.name);
                problems.push(Problem {
                    diagnostic: error.with_hint(hint),
                    is_mistake: false,
                    callee: None,
                });
            } else {
                let returns = returns.unwrap_or(TypeId::NIL);
                let signature = self.globals.callables.get_mut(&candidate.id);
                signature
                    .into_iter()
                    .for_each(|s| s.returns = Some(returns));
                let known = |v: Var| match v.ty {
                    VarType::Known(ty) => ty,
                    _ => NEVER,
                };
                self.code.functions[candidate.id as usize] = Some(Rc::new(Function {
                    name: candidate.name.clone(),
                    source: self.source.clone(),
                    params: candidate.params.len(),
                    vars: vars.into_iter().map(known).collect(),
                    returns,
                    body,
                    span: candidate.decl.span,
                }));
            }
        }
        if !problems.is_empty() {
            self.problems.insert(candidate.id, problems);
        }
    }

    /// A function that calls an interpreted one has to be interpreted too.
    fn drop_callers(&mut self, candidates: &[Candidate]) {
        loop {
            let mut found = None;
            for candidate in candidates {
                let Some(function) = &self.code.functions[candidate.id as usize] else {
                    continue;
                };
                if let Some((callee, span)) = self.missing_call(&function.body) {
                    found = Some((candidate.id, callee, span));
                    break;
                }
            }
            let Some((id, callee, span)) = found else {
                return;
            };
            self.code.functions[id as usize] = None;
            let name = &self.globals.callables[&callee].name;
            let message = format!("`{name}` cannot run as machine code");
            self.problems.entry(id).or_default().push(Problem {
                diagnostic: Diagnostic::new(self.source, span, message),
                is_mistake: false,
                callee: Some(callee),
            });
        }
    }

    fn missing_call(&self, expr: &Expr) -> Option<(FuncId, Span)> {
        if let ExprKind::Call(id, _) = expr.kind {
            if self.code.functions[id as usize].is_none() {
                return Some((id, expr.span));
            }
        }
        let mut found = None;
        expr.each_part(&mut |part| {
            if found.is_none() {
                found = self.missing_call(part);
            }
        });
        found
    }
}

/// The problem is on the list already.
struct Stop;
type Lower<T> = Result<T, Stop>;

#[derive(Clone, Copy, PartialEq)]
enum VarType {
    Known(TypeId),
    /// A list, whose first item decides what it holds.
    EmptyList,
    /// Its value had a mistake, so do not complain about its uses.
    Broken,
}

struct Var {
    name: Name,
    ty: VarType,
    span: Span,
    /// Whether the variable has an annotation, which converts ints to floats.
    declared: bool,
}

/// What happens to the value of an expression.
#[derive(Clone, Copy, PartialEq)]
enum Want {
    Nothing,
    /// A value, which should have this type if there is one.
    Value(Option<TypeId>),
}

struct Lowerer<'m, 'a> {
    m: &'m mut Module<'a>,
    vars: Vec<Var>,
    scopes: Vec<Vec<(Name, VarId)>>,
    returns: Option<TypeId>,
    /// Whether the function says what it returns.
    declared: bool,
    loops: usize,
    problems: Vec<Problem>,
}

fn make(kind: ExprKind, ty: TypeId, span: Span) -> Expr {
    Expr { kind, ty, span }
}

fn is_number(ty: TypeId) -> bool {
    matches!(ty, TypeId::INT | TypeId::FLOAT)
}

impl Lowerer<'_, '_> {
    // --- Problems ---

    fn report(
        &mut self,
        span: Span,
        message: String,
        hint: Option<&str>,
        is_mistake: bool,
    ) -> Stop {
        let mut diagnostic = Diagnostic::new(self.m.source, span, message);
        if let Some(hint) = hint {
            diagnostic = diagnostic.with_hint(hint);
        }
        self.problems.push(Problem {
            diagnostic,
            is_mistake,
            callee: None,
        });
        Stop
    }

    /// The program is fine, but this cannot be machine code.
    fn beyond<T>(&mut self, span: Span, message: impl Into<String>, hint: &str) -> Lower<T> {
        let hint = (!hint.is_empty()).then_some(hint);
        Err(self.report(span, message.into(), hint, false))
    }

    /// This would fail whenever it runs.
    fn mistake<T>(&mut self, span: Span, message: impl Into<String>, hint: &str) -> Lower<T> {
        let hint = (!hint.is_empty()).then_some(hint);
        Err(self.report(span, message.into(), hint, true))
    }

    fn a(&self, ty: TypeId) -> String {
        match ty {
            NEVER => "nothing".into(),
            _ => with_article(&self.m.types.name(ty)),
        }
    }

    fn item_type(&self, ty: TypeId) -> Option<TypeId> {
        match ty {
            NEVER => None,
            _ => match self.m.types.get(ty) {
                Ty::List(item) => Some(*item),
                _ => None,
            },
        }
    }

    fn list_of(&mut self, item: TypeId, span: Span) -> Lower<TypeId> {
        match self.m.types.add(Ty::List(item)) {
            Some(ty) => Ok(ty),
            None => self.beyond(span, "this program has too many types", ""),
        }
    }

    // --- Variables ---

    fn declare(&mut self, name: &Name, ty: VarType, declared: bool, span: Span) -> VarId {
        let id = self.vars.len() as VarId;
        self.vars.push(Var {
            name: name.clone(),
            ty,
            span,
            declared,
        });
        if let Some(scope) = self.scopes.last_mut() {
            scope.push((name.clone(), id));
        }
        id
    }

    fn find(&self, name: &str) -> Option<VarId> {
        let mut all = self.scopes.iter().rev().flat_map(|s| s.iter().rev());
        all.find(|(n, _)| &**n == name).map(|(_, id)| *id)
    }

    /// Gives a list that started empty its type.
    fn settle(&mut self, list: &mut Expr, item: TypeId) -> Lower<()> {
        if let ExprKind::Var(var) = list.kind {
            if self.vars[var as usize].ty == VarType::EmptyList {
                let ty = self.list_of(item, list.span)?;
                self.vars[var as usize].ty = VarType::Known(ty);
                list.ty = ty;
            }
        }
        Ok(())
    }

    // --- Functions ---

    fn body(&mut self, candidate: &Candidate) -> Option<Expr> {
        let params = candidate.decl.params.iter().zip(&candidate.params);
        for (param, &ty) in params {
            let span = param.ident.span;
            self.declare(&param.ident.name, VarType::Known(ty), true, span);
        }
        let want = match self.returns {
            // Nobody can see the value of the last expression.
            Some(TypeId::NIL) => Want::Value(None),
            returns => Want::Value(returns),
        };
        let body = self.block(&candidate.decl.body, want).ok()?;
        if body.ty == NEVER {
            return Some(body);
        }
        match (self.returns, self.declared) {
            (Some(ty), true) => {
                let name = format!("the result of `{}`", candidate.name);
                self.coerce(body, ty, &name).ok()
            }
            (Some(ty), false) if ty != body.ty => {
                let (span, hint) = (candidate.decl.span, "write its type after `->`");
                let message = format!("`{}` returns values of different types", candidate.name);
                let _: Lower<()> = self.beyond(
                    Span {
                        end: span.start + 2,
                        ..span
                    },
                    message,
                    hint,
                );
                None
            }
            _ => {
                self.returns = Some(body.ty);
                Some(body)
            }
        }
    }

    /// Converts a value to the type that a variable, field or result has.
    fn coerce(&mut self, expr: Expr, ty: TypeId, what: &str) -> Lower<Expr> {
        if expr.ty == ty || expr.ty == NEVER {
            return Ok(expr);
        }
        if let ExprKind::List(items) = &expr.kind {
            if items.is_empty() && self.item_type(ty).is_some() {
                return Ok(Expr { ty, ..expr });
            }
        }
        let mut expr = expr;
        if let Some(item) = self.item_type(ty) {
            self.settle(&mut expr, item)?;
            if expr.ty == ty {
                return Ok(expr);
            }
        }
        if expr.ty == TypeId::INT && ty == TypeId::FLOAT {
            return Ok(self.to_float(expr));
        }
        let (wanted, found) = (self.a(ty), self.a(expr.ty));
        let hint = match (expr.ty, ty) {
            (TypeId::FLOAT, TypeId::INT) => {
                "convert it with `int(...)`, `floor(...)` or `round(...)`"
            }
            _ => "",
        };
        // An empty list fits everywhere, and a list of ints can become one of
        // floats while the program runs.
        let is_mistake = self.item_type(ty).is_none() || self.item_type(expr.ty).is_none();
        let message = format!("{what} must be {wanted}, found {found}");
        let hint = (!hint.is_empty()).then_some(hint);
        Err(self.report(expr.span, message, hint, is_mistake))
    }

    fn to_float(&self, expr: Expr) -> Expr {
        let span = expr.span;
        match expr.kind {
            _ if expr.ty == TypeId::FLOAT => expr,
            ExprKind::Int(n) => make(ExprKind::Float(n as f64), TypeId::FLOAT, span),
            _ => make(ExprKind::ToFloat(Box::new(expr)), TypeId::FLOAT, span),
        }
    }

    // --- Blocks ---

    fn block(&mut self, block: &Block, want: Want) -> Lower<Expr> {
        self.scopes.push(Vec::new());
        let result = self.statements(block, want);
        self.scopes.pop();
        result
    }

    fn statements(&mut self, block: &Block, want: Want) -> Lower<Expr> {
        let mut parts = Vec::new();
        let mut ty = TypeId::NIL;
        let mut failed = false;
        let last = block.stmts.len().wrapping_sub(1);
        for (i, stmt) in block.stmts.iter().enumerate() {
            let want = if i == last { want } else { Want::Nothing };
            // Go on after a mistake, to find all of them at once.
            match self.statement(stmt, want) {
                Ok(part) => {
                    if ty != NEVER {
                        ty = part.ty;
                        parts.push(part);
                    }
                }
                Err(Stop) => failed = true,
            }
        }
        if failed {
            return Err(Stop);
        }
        if ty != NEVER && want == Want::Nothing {
            ty = TypeId::NIL;
        }
        Ok(make(ExprKind::Block(parts), ty, block.span))
    }

    fn statement(&mut self, stmt: &ast::Stmt, want: Want) -> Lower<Expr> {
        let span = stmt.span;
        match &stmt.kind {
            StmtKind::Expr(expr) => self.expr(expr, want),
            StmtKind::Let {
                pattern, ty, value, ..
            } => match &pattern.kind {
                PatternKind::Bind(name) => self.let_statement(name, pattern.span, ty, value, span),
                PatternKind::Wildcard => self.expr(value, Want::Nothing),
                _ => {
                    pattern.each_binding(&mut |name, span| {
                        self.declare(name, VarType::Broken, false, span);
                    });
                    let hint = "give each item its own `let`";
                    self.beyond(pattern.span, "machine code cannot take values apart", hint)
                }
            },
            StmtKind::Fn(decl) => {
                if let Some(name) = &decl.name {
                    self.declare(&name.name, VarType::Broken, false, name.span);
                }
                let hint = "move it out of this one";
                self.beyond(
                    span,
                    "machine code cannot have functions in functions",
                    hint,
                )
            }
            StmtKind::Assert { condition, message } => {
                let message = match message.as_ref().map(|m| &m.kind) {
                    None => "assertion failed".to_string(),
                    Some(ast::ExprKind::Str(text)) => format!("assertion failed: {text}"),
                    Some(_) => {
                        let hint = "use a message without values in it";
                        return self.beyond(span, "machine code cannot build strings", hint);
                    }
                };
                let condition = self.condition(condition)?;
                let fail = make(ExprKind::Fail(message.into()), NEVER, span);
                let passed = make(ExprKind::Nil, TypeId::NIL, span);
                let kind =
                    ExprKind::If(Box::new(condition), Box::new(passed), Some(Box::new(fail)));
                Ok(make(kind, TypeId::NIL, span))
            }
            _ => self.beyond(span, "this cannot be inside a function", ""),
        }
    }

    fn let_statement(
        &mut self,
        name: &Name,
        name_span: Span,
        ty: &Option<ast::TypeExpr>,
        value: &ast::Expr,
        span: Span,
    ) -> Lower<Expr> {
        let result: Lower<_> = (|| {
            let Some(ty) = ty else {
                let value = self.expr(value, Want::Value(None))?;
                let is_empty = matches!(&value.kind, ExprKind::List(items) if items.is_empty());
                let ty = match is_empty {
                    true => VarType::EmptyList,
                    false => VarType::Known(value.ty),
                };
                return Ok((value, ty, false));
            };
            let wanted = self.annotation(ty)?;
            let value = self.expr(value, Want::Value(Some(wanted)))?;
            let value = self.coerce(value, wanted, &format!("`{name}`"))?;
            Ok((value, VarType::Known(wanted), true))
        })();
        let Ok((mut value, ty, declared)) = result else {
            self.declare(name, VarType::Broken, false, name_span);
            return Err(Stop);
        };
        if value.ty == NEVER {
            self.declare(name, VarType::Broken, false, name_span);
            return Ok(value);
        }
        let var = self.declare(name, ty, declared, name_span);
        if ty == VarType::EmptyList {
            value.kind = ExprKind::EmptyFor(var);
        }
        let kind = ExprKind::Set(var, Box::new(value));
        Ok(make(kind, TypeId::NIL, span))
    }

    /// The annotations in the body were checked by the compiler before.
    fn annotation(&mut self, ty: &ast::TypeExpr) -> Lower<TypeId> {
        let found = self
            .m
            .globals
            .annotations
            .get(&(self.m.module, ty.span.start));
        match found.copied() {
            Some(id) if is_native(id, self.m.types, self.m.globals) => Ok(id),
            _ => self.beyond(
                ty.span,
                "machine code cannot use values of this type",
                "use `int`, `float`, `bool`, lists of them, or structs whose fields have such types",
            ),
        }
    }

    // --- Expressions ---

    fn value(&mut self, expr: &ast::Expr) -> Lower<Expr> {
        let value = self.expr(expr, Want::Value(None))?;
        if value.ty == TypeId::NIL {
            return self.beyond(expr.span, "this has no value", "");
        }
        Ok(value)
    }

    fn typed(&mut self, expr: &ast::Expr, ty: TypeId, what: &str) -> Lower<Expr> {
        let found = match &expr.kind {
            ast::ExprKind::Str(_) | ast::ExprKind::Interpolation(_) => "a string",
            ast::ExprKind::Map(_) => "a map",
            ast::ExprKind::Nil => "nil",
            _ => {
                let value = self.expr(expr, Want::Value(Some(ty)))?;
                return self.coerce(value, ty, what);
            }
        };
        let message = format!("{what} must be {}, found {found}", self.a(ty));
        self.mistake(expr.span, message, "")
    }

    /// Something that must be an int already. Floats are not rounded.
    fn int(&mut self, expr: &ast::Expr, what: &str) -> Lower<Expr> {
        self.typed(expr, TypeId::INT, what)
    }

    fn condition(&mut self, expr: &ast::Expr) -> Lower<Expr> {
        let value = self.expr(expr, Want::Value(Some(TypeId::BOOL)))?;
        if value.ty == TypeId::BOOL || value.ty == NEVER {
            return Ok(value);
        }
        let message = format!("a condition must be a bool, found {}", self.a(value.ty));
        let hint = match value.ty {
            TypeId::INT => "compare it with a number, as in `n != 0`",
            _ => "",
        };
        self.beyond(expr.span, message, hint)
    }

    fn expr(&mut self, expr: &ast::Expr, want: Want) -> Lower<Expr> {
        use ast::ExprKind as E;
        let span = expr.span;
        let expected = match want {
            Want::Value(ty) => ty,
            Want::Nothing => None,
        };
        match &expr.kind {
            E::Nil => Ok(make(ExprKind::Nil, TypeId::NIL, span)),
            E::Bool(b) => Ok(make(ExprKind::Bool(*b), TypeId::BOOL, span)),
            E::Int(n) => Ok(make(ExprKind::Int(*n), TypeId::INT, span)),
            E::Float(n) => Ok(make(ExprKind::Float(*n), TypeId::FLOAT, span)),
            E::Str(_) | E::Interpolation(_) => {
                let hint = "do this in a function without `fast`";
                self.beyond(span, "machine code cannot use strings", hint)
            }
            E::Map(_) => {
                let hint = "use a list, or a struct with typed fields";
                self.beyond(span, "machine code cannot use maps", hint)
            }
            E::Ident(name) => self.name(name, span),
            E::List(items) => self.list(items, expected, span),
            E::Range { .. } => {
                let hint = "use it in a `for` loop or as an index";
                self.beyond(span, "machine code cannot store a range", hint)
            }
            E::Neg(operand) => {
                let operand = self.value(operand)?;
                if !is_number(operand.ty) {
                    let message = format!("cannot negate {}", self.a(operand.ty));
                    return self.mistake(span, message, "");
                }
                let ty = operand.ty;
                Ok(make(ExprKind::Neg(Box::new(operand)), ty, span))
            }
            E::Not(operand) => {
                let operand = self.condition(operand)?;
                Ok(make(ExprKind::Not(Box::new(operand)), TypeId::BOOL, span))
            }
            E::Binary(op, left, right) => self.binary(*op, left, right, span),
            E::And(left, right) | E::Or(left, right) => {
                let left = Box::new(self.condition(left)?);
                let right = Box::new(self.condition(right)?);
                let kind = match &expr.kind {
                    E::And(..) => ExprKind::And(left, right),
                    _ => ExprKind::Or(left, right),
                };
                Ok(make(kind, TypeId::BOOL, span))
            }
            E::Call(callee, args) => self.call(callee, args, span),
            E::Method(receiver, name, args) => self.method(receiver, name, args, span),
            E::Field(receiver, name) => {
                let (object, field, ty) = self.field(receiver, name)?;
                Ok(make(ExprKind::Field(Box::new(object), field), ty, span))
            }
            E::Index(list, index) => self.index(list, index, span),
            E::Assign { target, op, value } => self.assign(target, *op, value, span),
            E::Block(block) => self.block(block, want),
            E::If {
                condition,
                then,
                otherwise,
            } => self.if_expr(condition, then, otherwise.as_deref(), want, span),
            E::While(condition, body) => {
                let condition = self.condition(condition);
                self.loops += 1;
                let body = self.block(body, Want::Nothing);
                self.loops -= 1;
                let kind = ExprKind::While(Box::new(condition?), Box::new(body?));
                Ok(make(kind, TypeId::NIL, span))
            }
            E::For {
                patterns,
                iterable,
                body,
            } => self.for_loop(patterns, iterable, body, span),
            E::Return(value) => self.return_expr(value.as_deref(), span),
            E::Break => Ok(make(ExprKind::Break, NEVER, span)),
            E::Continue => Ok(make(ExprKind::Continue, NEVER, span)),
            E::Throw(value) => self.throw(value, span),
            E::Match(..) => {
                let hint = "use `if` and `else if`";
                self.beyond(span, "machine code cannot use `match`", hint)
            }
            E::Lambda(_) => {
                let hint = "use a loop, or a function with a name";
                self.beyond(span, "machine code cannot make functions", hint)
            }
            E::Try { .. } => {
                let hint = "catch errors where this function is called";
                self.beyond(span, "machine code cannot catch errors", hint)
            }
            E::Yield(_) => self.beyond(span, "a generator cannot be machine code", ""),
        }
    }

    fn name(&mut self, name: &Name, span: Span) -> Lower<Expr> {
        if let Some(var) = self.find(name) {
            let ty = match self.vars[var as usize].ty {
                VarType::Known(ty) => ty,
                VarType::EmptyList => TypeId::ANY,
                VarType::Broken => return Err(Stop),
            };
            return Ok(make(ExprKind::Var(var), ty, span));
        }
        let Some(global) = self.m.globals.lookup(self.m.module, name) else {
            return self.mistake(span, format!("`{name}` is not defined"), "");
        };
        match (&global.constant, &global.kind) {
            (Some(constant), _) => Ok(match *constant {
                Constant::Int(n) => make(ExprKind::Int(n), TypeId::INT, span),
                Constant::Float(n) => make(ExprKind::Float(n), TypeId::FLOAT, span),
                Constant::Bool(b) => make(ExprKind::Bool(b), TypeId::BOOL, span),
            }),
            (None, GlobalKind::Value) => {
                let message = format!("machine code cannot use the global variable `{name}`");
                let hint = "pass it as a parameter. A number that is declared with `let` is fine";
                self.beyond(span, message, hint)
            }
            _ => self.beyond(span, "machine code cannot use functions as values", ""),
        }
    }

    fn list(&mut self, items: &[ast::Expr], expected: Option<TypeId>, span: Span) -> Lower<Expr> {
        let wanted = expected.and_then(|ty| self.item_type(ty));
        let mut parts = Vec::new();
        for item in items {
            parts.push(self.expr(item, Want::Value(wanted))?);
        }
        let Some(first) = parts.first().map(|part| part.ty) else {
            let ty = expected.filter(|_| wanted.is_some());
            let ty = ty.unwrap_or(TypeId::ANY);
            return Ok(make(ExprKind::List(parts), ty, span));
        };
        let item = wanted.unwrap_or(first);
        let mut converted = Vec::new();
        for part in parts {
            if wanted.is_none() && part.ty != first {
                let message = "the items of this list have different types";
                let hint = match is_number(part.ty) && is_number(first) {
                    true => "write all numbers as floats, as in `1.0`",
                    false => "",
                };
                return self.beyond(part.span, message, hint);
            }
            converted.push(self.coerce(part, item, "an item of this list")?);
        }
        if item == TypeId::NIL || item == TypeId::ANY {
            return self.beyond(span, "the type of this list is not known", "");
        }
        let ty = self.list_of(item, span)?;
        Ok(make(ExprKind::List(converted), ty, span))
    }

    fn if_expr(
        &mut self,
        condition: &ast::Expr,
        then: &Block,
        otherwise: Option<&ast::Expr>,
        want: Want,
        span: Span,
    ) -> Lower<Expr> {
        let condition = self.condition(condition);
        let then = self.block(then, want);
        let otherwise = otherwise.map(|e| self.expr(e, want)).transpose();
        let (condition, mut then, mut otherwise) = (condition?, then?, otherwise?);
        let ty = match (want, &mut otherwise) {
            (Want::Nothing, Some(other)) if then.ty == NEVER && other.ty == NEVER => NEVER,
            (Want::Nothing, _) => TypeId::NIL,
            (_, None) if matches!(then.ty, TypeId::NIL | NEVER) => TypeId::NIL,
            (_, None) => {
                let message = "this `if` has no value when the condition is false";
                return self.beyond(span, message, "add an `else`");
            }
            (Want::Value(expected), Some(other)) => {
                // Both sides take the type that is wanted, if there is one.
                if let Some(ty) = expected {
                    let what = "this value";
                    then = self.coerce(then, ty, what)?;
                    *other = self.coerce(other.clone(), ty, what)?;
                }
                match (then.ty, other.ty) {
                    (a, NEVER) => a,
                    (NEVER, b) => b,
                    (a, b) if a == b => a,
                    (a, b) => {
                        let message = format!(
                            "one side of this `if` gives {}, the other {}",
                            self.a(a),
                            self.a(b)
                        );
                        let hint = match is_number(a) && is_number(b) {
                            true => "write whole floats with a point, as in `0.0`",
                            false => "",
                        };
                        return self.beyond(span, message, hint);
                    }
                }
            }
        };
        let kind = ExprKind::If(Box::new(condition), Box::new(then), otherwise.map(Box::new));
        Ok(make(kind, ty, span))
    }

    fn for_loop(
        &mut self,
        patterns: &[ast::Pattern],
        iterable: &ast::Expr,
        body: &Block,
        span: Span,
    ) -> Lower<Expr> {
        use ast::ExprKind as E;
        let mut names = Vec::new();
        for pattern in patterns {
            names.push(match &pattern.kind {
                PatternKind::Bind(name) => (name.clone(), pattern.span),
                PatternKind::Wildcard => ("_".into(), pattern.span),
                _ => {
                    let message = "machine code cannot take values apart";
                    return self.beyond(pattern.span, message, "");
                }
            });
        }
        // `(a..b).step(n)` and `step(a..b, n)`
        let (range, step) = match &iterable.kind {
            E::Method(range, name, args) if &*name.name == "step" && args.len() == 1 => {
                (&**range, Some(&args[0]))
            }
            E::Call(callee, args) if args.len() == 2 && is_ident(callee, "step") => {
                (&args[0], Some(&args[1]))
            }
            _ => (iterable, None),
        };
        self.scopes.push(Vec::new());
        let result = match &range.kind {
            E::Range {
                start,
                end,
                inclusive,
            } if names.len() == 1 => {
                let start = self.int(start, "the start of a range");
                let end = self.int(end, "the end of a range");
                let step = step.map(|s| self.int(s, "the step")).transpose();
                let (name, name_span) = &names[0];
                let var = self.declare(name, VarType::Known(TypeId::INT), false, *name_span);
                let body = self.loop_body(body);
                (|| {
                    Ok(ExprKind::ForRange {
                        var,
                        start: Box::new(start?),
                        end: Box::new(end?),
                        inclusive: *inclusive,
                        step: step?.map(Box::new),
                        body: Box::new(body?),
                    })
                })()
            }
            _ if step.is_some() => {
                let hint = "count with `while`";
                self.beyond(iterable.span, "this cannot be counted in steps", hint)
            }
            _ => self.for_list(&names, iterable, body),
        };
        self.scopes.pop();
        Ok(make(result?, TypeId::NIL, span))
    }

    fn for_list(
        &mut self,
        names: &[(Name, Span)],
        iterable: &ast::Expr,
        body: &Block,
    ) -> Lower<ExprKind> {
        let list = self.value(iterable);
        let item = match &list {
            Ok(list) => match self.item_type(list.ty) {
                Some(item) => VarType::Known(item),
                None => {
                    let message = format!("machine code cannot loop over {}", self.a(list.ty));
                    let _: Lower<()> = self.beyond(iterable.span, message, "");
                    VarType::Broken
                }
            },
            Err(Stop) => VarType::Broken,
        };
        let int = VarType::Known(TypeId::INT);
        let (index, item) = match names {
            [(index, index_span), (name, span)] => {
                let index = self.declare(index, int, false, *index_span);
                (index, self.declare(name, item, false, *span))
            }
            [(name, span), ..] => {
                let index = self.declare(&"for index".into(), int, false, *span);
                (index, self.declare(name, item, false, *span))
            }
            [] => return Err(Stop),
        };
        let body = self.loop_body(body);
        Ok(ExprKind::ForList {
            index,
            item,
            list: Box::new(list?),
            body: Box::new(body?),
        })
    }

    fn loop_body(&mut self, body: &Block) -> Lower<Expr> {
        self.loops += 1;
        let body = self.block(body, Want::Nothing);
        self.loops -= 1;
        body
    }

    fn return_expr(&mut self, value: Option<&ast::Expr>, span: Span) -> Lower<Expr> {
        let value = match value {
            Some(value) => Some(self.expr(value, Want::Value(self.returns))?),
            None => None,
        };
        let found = value.as_ref().map_or(TypeId::NIL, |v| v.ty);
        let value = match (self.returns, value) {
            (None, value) => {
                if found != NEVER {
                    self.returns = Some(found);
                }
                value
            }
            (Some(ty), Some(value)) if self.declared => {
                Some(self.coerce(value, ty, "the result")?)
            }
            (Some(ty), value) if ty == found => value,
            (Some(ty), _) => {
                let message = format!("this returns {}, not {}", self.a(found), self.a(ty));
                let hint = "write the type of the result after `->`";
                return self.beyond(span, message, hint);
            }
        };
        Ok(make(ExprKind::Return(value.map(Box::new)), NEVER, span))
    }

    /// `throw Error("text")` is the only error that machine code can make.
    fn throw(&mut self, value: &ast::Expr, span: Span) -> Lower<Expr> {
        if let ast::ExprKind::Call(callee, args) = &value.kind {
            if let ([arg], true) = (args.as_slice(), is_ident(callee, "Error")) {
                if let ast::ExprKind::Str(text) = &arg.kind {
                    return Ok(make(ExprKind::Fail(text.clone()), NEVER, span));
                }
            }
        }
        let hint = "write `throw Error(\"...\")`, without values in the text";
        self.beyond(span, "machine code can only throw plain errors", hint)
    }

    // --- Assignments ---

    fn assign(
        &mut self,
        target: &ast::Expr,
        op: Option<BinOp>,
        value: &ast::Expr,
        span: Span,
    ) -> Lower<Expr> {
        use ast::ExprKind as E;
        let kind = match &target.kind {
            E::Ident(name) => {
                let Some(var) = self.find(name) else {
                    let message = format!("machine code cannot change the global `{name}`");
                    let hint = "return the new value instead";
                    return self.beyond(target.span, message, hint);
                };
                let (ty, declared) = match &self.vars[var as usize] {
                    Var {
                        ty: VarType::Known(ty),
                        declared,
                        ..
                    } => (Some(*ty), *declared),
                    Var {
                        ty: VarType::EmptyList,
                        ..
                    } => (None, false),
                    _ => {
                        let _ = self.expr(value, Want::Value(None));
                        return Err(Stop);
                    }
                };
                let value = match op {
                    Some(op) => self.binary(op, target, value, span)?,
                    None => self.expr(value, Want::Value(ty))?,
                };
                let value = match ty {
                    Some(ty) if declared => self.coerce(value, ty, &format!("`{name}`"))?,
                    Some(ty) => self.keep_type(value, ty, name, var)?,
                    None => {
                        if self.item_type(value.ty).is_some() {
                            self.vars[var as usize].ty = VarType::Known(value.ty);
                        } else if value.ty != TypeId::ANY {
                            let message = format!("`{name}` was a list before");
                            return self.beyond(span, message, "use another variable");
                        }
                        value
                    }
                };
                ExprKind::Set(var, Box::new(value))
            }
            E::Index(list, index) => {
                let mut list = self.value(list)?;
                let index = self.int(index, "an index")?;
                let Some(item) = self.item_type(list.ty) else {
                    let value = self.value(value)?;
                    self.settle(&mut list, value.ty)?;
                    return self.mistake(span, "this is not a list with items", "");
                };
                let value = self.stored(target, item, op, value)?;
                ExprKind::SetIndex {
                    list: Box::new(list),
                    index: Box::new(index),
                    op,
                    value: Box::new(value),
                }
            }
            E::Field(receiver, name) => {
                let (object, field, ty) = self.field(receiver, name)?;
                let value = self.stored(target, ty, op, value)?;
                ExprKind::SetField {
                    object: Box::new(object),
                    field,
                    op,
                    value: Box::new(value),
                }
            }
            _ => return self.beyond(target.span, "this cannot be assigned to", ""),
        };
        Ok(make(kind, TypeId::NIL, span))
    }

    /// An unannotated variable may change its type in an interpreted function.
    fn keep_type(&mut self, value: Expr, ty: TypeId, name: &str, var: VarId) -> Lower<Expr> {
        if value.ty == ty || value.ty == NEVER {
            return Ok(value);
        }
        if let ExprKind::List(items) = &value.kind {
            if items.is_empty() && self.item_type(ty).is_some() {
                return Ok(Expr { ty, ..value });
            }
        }
        let message = format!(
            "`{name}` changes from {} to {}",
            self.a(ty),
            self.a(value.ty)
        );
        let hint = match (ty, value.ty) {
            (TypeId::INT, TypeId::FLOAT) => {
                let declared = self.vars[var as usize].span;
                let line = self.m.source.position(declared.start).0;
                format!("start with a float in line {line}, as in `var {name} = 0.0`")
            }
            (TypeId::FLOAT, TypeId::INT) => {
                format!("declare it with `var {name}: float`, or write a float such as `1.0`")
            }
            _ => "use another variable".into(),
        };
        self.beyond(value.span, message, &hint)
    }

    /// The value for an item or a field. With an operator, the right operand.
    fn stored(
        &mut self,
        target: &ast::Expr,
        ty: TypeId,
        op: Option<BinOp>,
        value: &ast::Expr,
    ) -> Lower<Expr> {
        let Some(op) = op else {
            return self.typed(value, ty, "the value");
        };
        let value = self.value(value)?;
        let what = format!("the result of `{}`", op.text());
        let fits = match (ty, value.ty) {
            (_, NEVER) => true,
            (TypeId::FLOAT, TypeId::INT | TypeId::FLOAT) => true,
            (TypeId::INT, TypeId::INT) => op != BinOp::Div,
            _ => false,
        };
        if fits {
            return Ok(match ty {
                TypeId::FLOAT => self.to_float(value),
                _ => value,
            });
        }
        if !is_number(ty) || !is_number(value.ty) {
            let hint = "write it without the operator, as in `a = a + b`";
            return self.beyond(target.span, "this needs two numbers", hint);
        }
        let message = format!("{what} can be a float, which does not fit in an int");
        self.beyond(value.span, message, "convert it with `int(...)`")
    }

    // --- Operators ---

    fn binary(
        &mut self,
        op: BinOp,
        left: &ast::Expr,
        right: &ast::Expr,
        span: Span,
    ) -> Lower<Expr> {
        let left = self.value(left);
        if matches!(op, BinOp::In | BinOp::NotIn) {
            return self.contains(op, left?, right, span);
        }
        let right = self.value(right);
        let (left, right) = (left?, right?);
        if left.ty == NEVER || right.ty == NEVER {
            return self.beyond(span, "this is never reached", "");
        }
        let compares = op as u8 >= BinOp::Eq as u8;
        let (a, b) = (left.ty, right.ty);
        let binary = |left, right, ty| {
            let kind = ExprKind::Binary(op, Box::new(left), Box::new(right));
            Ok(make(kind, ty, span))
        };
        if is_number(a) && is_number(b) {
            let mixed = a != b;
            if compares {
                return match mixed {
                    true => binary(self.to_float(left), self.to_float(right), TypeId::BOOL),
                    false => binary(left, right, TypeId::BOOL),
                };
            }
            if a == TypeId::FLOAT || b == TypeId::FLOAT {
                return binary(self.to_float(left), self.to_float(right), TypeId::FLOAT);
            }
            return match op {
                BinOp::Div => binary(left, right, TypeId::FLOAT),
                _ => binary(left, right, TypeId::INT),
            };
        }
        if a == TypeId::BOOL && b == TypeId::BOOL && matches!(op, BinOp::Eq | BinOp::Ne) {
            return binary(left, right, TypeId::BOOL);
        }
        if let Some(call) = self.operator_method(op, &left, &right, span)? {
            return Ok(call);
        }
        let a_list = self.item_type(a).is_some();
        match op {
            BinOp::Add if a_list && a == b => {
                let kind = ExprKind::Builtin(Builtin::Concat, vec![left, right]);
                return Ok(make(kind, a, span));
            }
            BinOp::Mul if a_list && b == TypeId::INT => {
                let kind = ExprKind::Builtin(Builtin::Repeat, vec![left, right]);
                return Ok(make(kind, a, span));
            }
            _ => {}
        }
        let (a, b) = (self.a(a), self.a(b));
        if compares {
            let message = format!("machine code cannot compare {a} with {b}");
            return self.beyond(span, message, "compare their items or fields");
        }
        let message = format!("cannot use `{}` with {a} and {b}", op.text());
        self.beyond(span, message, "")
    }

    fn contains(
        &mut self,
        op: BinOp,
        item: Expr,
        collection: &ast::Expr,
        span: Span,
    ) -> Lower<Expr> {
        let list = self.value(collection)?;
        let Some(ty) = self.item_type(list.ty).filter(|&ty| ty == item.ty) else {
            let message = format!(
                "machine code cannot look for {} in {}",
                self.a(item.ty),
                self.a(list.ty)
            );
            return self.beyond(span, message, "");
        };
        if !matches!(ty, TypeId::INT | TypeId::FLOAT | TypeId::BOOL) {
            let message = "machine code can only look for numbers and bools";
            return self.beyond(span, message, "");
        }
        let kind = ExprKind::Builtin(Builtin::Contains, vec![list, item]);
        let found = make(kind, TypeId::BOOL, span);
        Ok(match op {
            BinOp::NotIn => make(ExprKind::Not(Box::new(found)), TypeId::BOOL, span),
            _ => found,
        })
    }

    fn operator_method(
        &mut self,
        op: BinOp,
        left: &Expr,
        right: &Expr,
        span: Span,
    ) -> Lower<Option<Expr>> {
        let Ty::Named { global, .. } = self.m.types.get(left.ty) else {
            return Ok(None);
        };
        let key = (*global, Name::from(op.text()));
        let Some(&id) = self.m.globals.native_methods.get(&key) else {
            return Ok(None);
        };
        let args = vec![left.clone(), right.clone()];
        self.finish_call(id, args, span).map(Some)
    }

    // --- Calls ---

    fn is_builtin(&self, name: &str) -> bool {
        let globals = &self.m.globals;
        let builtin = globals.modules[BUILTINS].get(name).map(|g| g.slot);
        let found = globals.lookup(self.m.module, name).map(|g| g.slot);
        self.find(name).is_none() && builtin.is_some() && builtin == found
    }

    fn call(&mut self, callee: &ast::Expr, args: &[ast::Expr], span: Span) -> Lower<Expr> {
        let ast::ExprKind::Ident(name) = &callee.kind else {
            let message = "machine code can only call functions by their name";
            return self.beyond(callee.span, message, "");
        };
        if self.find(name).is_some() {
            let message = format!("machine code cannot call the variable `{name}`");
            return self.beyond(callee.span, message, "call a function by its name");
        }
        let global = self.m.globals.lookup(self.m.module, name).cloned();
        match global {
            Some(global) if !self.is_builtin(name) => {
                self.call_global(&global, name, args, span, callee.span)
            }
            // `push(xs, 1)` means `xs.push(1)`.
            _ => match args.split_first() {
                Some((first, rest)) => self.builtin(name, Some(first), rest, span, callee.span),
                None => self.builtin(name, None, &[], span, callee.span),
            },
        }
    }

    fn call_global(
        &mut self,
        global: &crate::globals::Global,
        name: &str,
        args: &[ast::Expr],
        span: Span,
        name_span: Span,
    ) -> Lower<Expr> {
        match &global.kind {
            GlobalKind::Type(info) => {
                let named = Ty::Named {
                    global: info.type_global,
                    name: info.name.clone(),
                };
                let ty = self.m.types.add(named);
                let ty = ty.filter(|&ty| is_native(ty, self.m.types, self.m.globals));
                let Some(ty) = ty else {
                    let message = format!("machine code cannot make a `{name}`");
                    let hint = "give every field a type: `int`, `float`, `bool`, or a list of them";
                    return self.beyond(name_span, message, hint);
                };
                let fields = self.m.globals.structs[&info.type_global].clone();
                let mut values = Vec::new();
                for (arg, (field, ty)) in args.iter().zip(fields.iter()) {
                    values.push(self.typed(arg, *ty, &format!("the field `{field}`")));
                }
                let values = values.into_iter().collect::<Lower<Vec<_>>>()?;
                Ok(make(ExprKind::New(values), ty, span))
            }
            GlobalKind::Function { .. } => {
                match self.m.globals.native_functions.get(&global.slot) {
                    Some(&id) => self.call_function(id, None, args, span),
                    None => {
                        let message =
                            format!("`{name}` has no types, so it cannot run as machine code");
                        let hint = "give all of its parameters a type";
                        self.beyond(name_span, message, hint)
                    }
                }
            }
            _ => {
                let message = format!("machine code cannot call the variable `{name}`");
                self.beyond(name_span, message, "call a function by its name")
            }
        }
    }

    fn call_function(
        &mut self,
        id: FuncId,
        receiver: Option<Expr>,
        args: &[ast::Expr],
        span: Span,
    ) -> Lower<Expr> {
        let Callable {
            name,
            params,
            defaults,
            ..
        } = self.m.globals.callables[&id].clone();
        let skip = usize::from(receiver.is_some());
        let required = params.len() - defaults.len() - skip;
        if !(required..=params.len() - skip).contains(&args.len()) {
            let message = arity_message(&name, required, params.len() - skip, args.len());
            return self.mistake(span, message, "");
        }
        let mut values: Vec<Lower<Expr>> = receiver.into_iter().map(Ok).collect();
        for (arg, (param, ty)) in args.iter().zip(&params[skip..]) {
            values.push(self.typed(arg, *ty, &format!("`{param}`")));
        }
        let missing = params.len() - values.len();
        for default in &defaults[defaults.len() - missing..] {
            let (kind, ty) = match *default {
                Some(Constant::Int(n)) => (ExprKind::Int(n), TypeId::INT),
                Some(Constant::Float(n)) => (ExprKind::Float(n), TypeId::FLOAT),
                Some(Constant::Bool(b)) => (ExprKind::Bool(b), TypeId::BOOL),
                None => {
                    let message = format!("machine code cannot work out a default of `{name}`");
                    return self.beyond(span, message, "pass all arguments");
                }
            };
            let ty_wanted = params[values.len()].1;
            values.push(self.coerce(make(kind, ty, span), ty_wanted, "this default"));
        }
        let values = values.into_iter().collect::<Lower<Vec<_>>>()?;
        self.finish_call(id, values, span)
    }

    fn finish_call(&mut self, id: FuncId, args: Vec<Expr>, span: Span) -> Lower<Expr> {
        let callable = self.m.globals.callables[&id].clone();
        let mut converted = Vec::new();
        for (arg, (name, ty)) in args.into_iter().zip(&callable.params) {
            converted.push(self.coerce(arg, *ty, &format!("`{name}`"))?);
        }
        let mut returns = callable.returns;
        if returns.is_none() {
            // The body decides what the function returns, so look at it first.
            if let Some(candidate) = self.m.by_id.get(&id).copied() {
                if self.m.started.contains(&id)
                    && self.m.code.functions[id as usize].is_none()
                    && !self.m.problems.contains_key(&id)
                {
                    let message = format!(
                        "the type of the result of `{}` is not known here",
                        callable.name
                    );
                    return self.beyond(span, message, "write it after `->`");
                }
                self.m.function(candidate);
                returns = self.m.globals.callables[&id].returns;
            }
        }
        let Some(returns) = returns else {
            let message = format!("`{}` cannot run as machine code", callable.name);
            return self.beyond(span, message, "");
        };
        Ok(make(ExprKind::Call(id, converted), returns, span))
    }

    fn method(
        &mut self,
        receiver: &ast::Expr,
        name: &Ident,
        args: &[ast::Expr],
        span: Span,
    ) -> Lower<Expr> {
        if let ast::ExprKind::Ident(module) = &receiver.kind {
            if self.find(module).is_none() {
                let global = self.m.globals.lookup(self.m.module, module).cloned();
                match global.map(|g| g.kind) {
                    Some(GlobalKind::Module(index)) => {
                        let found = self.m.globals.modules[index].get(&name.name).cloned();
                        let Some(found) = found else {
                            return Err(self.report(
                                name.span,
                                format!("`{}` is not defined", name.name),
                                None,
                                true,
                            ));
                        };
                        return self.call_global(&found, &name.name, args, span, name.span);
                    }
                    Some(GlobalKind::Type(info)) => {
                        let key = (info.type_global, name.name.clone());
                        if let Some(&id) = self.m.globals.native_methods.get(&key) {
                            return self.call_function(id, None, args, span);
                        }
                        let message = format!("machine code cannot call `{}`", name.name);
                        return self.beyond(name.span, message, "give its parameters types");
                    }
                    _ => {}
                }
            }
        }
        // The type of a receiver that is an empty list comes from the method.
        if let ast::ExprKind::Ident(_) = &receiver.kind {
            let object = self.value(receiver)?;
            if let Ty::Named { global, .. } = self.m.types.get(object.ty) {
                let key = (*global, name.name.clone());
                if let Some(&id) = self.m.globals.native_methods.get(&key) {
                    return self.call_function(id, Some(object), args, span);
                }
            }
        } else if !matches!(receiver.kind, ast::ExprKind::Range { .. }) {
            let object = self.value(receiver)?;
            if let Ty::Named { global, .. } = self.m.types.get(object.ty) {
                let key = (*global, name.name.clone());
                if let Some(&id) = self.m.globals.native_methods.get(&key) {
                    return self.call_function(id, Some(object), args, span);
                }
            }
        }
        self.builtin(&name.name, Some(receiver), args, span, name.span)
    }

    fn field(&mut self, receiver: &ast::Expr, name: &Ident) -> Lower<(Expr, usize, TypeId)> {
        if let ast::ExprKind::Ident(module) = &receiver.kind {
            let global = self.m.globals.lookup(self.m.module, module);
            if self.find(module).is_none()
                && matches!(global.map(|g| &g.kind), Some(GlobalKind::Module(_)))
            {
                let message = "machine code cannot use variables of another module";
                return self.beyond(name.span, message, "pass it as a parameter");
            }
        }
        let object = self.value(receiver)?;
        let Ty::Named { global, .. } = self.m.types.get(object.ty) else {
            let message = format!("{} has no field `{}`", self.a(object.ty), name.name);
            return self.mistake(name.span, message, "");
        };
        let Some(fields) = self.m.globals.structs.get(global).cloned() else {
            return self.beyond(name.span, "machine code cannot use this type", "");
        };
        match fields.iter().position(|(field, _)| *field == name.name) {
            Some(index) => Ok((object, index, fields[index].1)),
            None => {
                let message = format!("{} has no field `{}`", self.a(object.ty), name.name);
                let better = suggest(&name.name, fields.iter().map(|(field, _)| &**field));
                let hint = better.map(|b| format!("did you mean `{b}`?"));
                let result = self.mistake(name.span, message, &hint.unwrap_or_default());
                if let Some(problem) = self.problems.last_mut() {
                    problem.diagnostic.fix = better.map(Into::into);
                }
                result
            }
        }
    }

    fn index(&mut self, list: &ast::Expr, index: &ast::Expr, span: Span) -> Lower<Expr> {
        let list = self.value(list)?;
        let Some(item) = self.item_type(list.ty) else {
            let message = format!("machine code cannot index {}", self.a(list.ty));
            return self.beyond(span, message, "");
        };
        if let ast::ExprKind::Range {
            start,
            end,
            inclusive,
        } = &index.kind
        {
            let start = self.int(start, "the start of a range")?;
            let mut end = self.int(end, "the end of a range")?;
            if *inclusive {
                let one = make(ExprKind::Int(1), TypeId::INT, end.span);
                let span = end.span;
                let kind = ExprKind::Binary(BinOp::Add, Box::new(end), Box::new(one));
                end = make(kind, TypeId::INT, span);
            }
            let ty = list.ty;
            let kind = ExprKind::Builtin(Builtin::Slice, vec![list, start, end]);
            return Ok(make(kind, ty, span));
        }
        let index = self.int(index, "an index")?;
        let kind = ExprKind::Index(Box::new(list), Box::new(index));
        Ok(make(kind, item, span))
    }

    // --- Built-in functions and methods ---

    fn builtin(
        &mut self,
        name: &str,
        first: Option<&ast::Expr>,
        rest: &[ast::Expr],
        span: Span,
        name_span: Span,
    ) -> Lower<Expr> {
        let call = |builtin, args, ty| Ok(make(ExprKind::Builtin(builtin, args), ty, span));
        let Some(first) = first else {
            return match name {
                "random" => call(Builtin::Random, vec![], TypeId::FLOAT),
                _ => self.no_builtin(name, name_span),
            };
        };
        let math = match name {
            "sqrt" => Some(Builtin::Sqrt),
            "sin" => Some(Builtin::Sin),
            "cos" => Some(Builtin::Cos),
            "tan" => Some(Builtin::Tan),
            "exp" => Some(Builtin::Exp),
            "log" => Some(Builtin::Log),
            _ => None,
        };
        if let (Some(builtin), []) = (math, rest) {
            let x = self.typed(first, TypeId::FLOAT, "this argument")?;
            return call(builtin, vec![x], TypeId::FLOAT);
        }
        let bits = match name {
            "bit_and" => Some(Builtin::BitAnd),
            "bit_or" => Some(Builtin::BitOr),
            "bit_xor" => Some(Builtin::BitXor),
            "shift_left" => Some(Builtin::ShiftLeft),
            "shift_right" => Some(Builtin::ShiftRight),
            "random_int" => Some(Builtin::RandomInt),
            _ => None,
        };
        if let (Some(builtin), [second]) = (bits, rest) {
            let a = self.int(first, "this argument")?;
            let b = self.int(second, "this argument")?;
            return call(builtin, vec![a, b], TypeId::INT);
        }
        match (name, rest) {
            ("atan2", [x]) => {
                let y = self.typed(first, TypeId::FLOAT, "this argument")?;
                let x = self.typed(x, TypeId::FLOAT, "this argument")?;
                return call(Builtin::Atan2, vec![y, x], TypeId::FLOAT);
            }
            ("float", []) => {
                let x = self.value(first)?;
                if is_number(x.ty) {
                    return Ok(self.to_float(x));
                }
            }
            ("int", []) => {
                let x = self.value(first)?;
                return match x.ty {
                    TypeId::INT => Ok(x),
                    TypeId::FLOAT | TypeId::BOOL => call(Builtin::ToInt, vec![x], TypeId::INT),
                    _ => self.no_builtin(name, name_span),
                };
            }
            ("floor" | "ceil" | "round" | "abs", []) => {
                let x = self.value(first)?;
                let builtin = match name {
                    "floor" => Builtin::Floor,
                    "ceil" => Builtin::Ceil,
                    "round" => Builtin::Round,
                    _ => Builtin::Abs,
                };
                return match (x.ty, builtin) {
                    (TypeId::INT | TypeId::FLOAT, Builtin::Abs) => {
                        let ty = x.ty;
                        call(builtin, vec![x], ty)
                    }
                    (TypeId::INT, _) => Ok(x),
                    (TypeId::FLOAT, _) => call(builtin, vec![x], TypeId::INT),
                    _ => self.no_builtin(name, name_span),
                };
            }
            ("min" | "max", [_, ..]) => {
                let builtin = match name {
                    "min" => Builtin::Min,
                    _ => Builtin::Max,
                };
                let mut best = self.value(first)?;
                for other in rest {
                    let other = self.value(other)?;
                    if !is_number(best.ty) || best.ty != other.ty {
                        let message = format!("`{name}` needs two ints or two floats here");
                        return self.beyond(span, message, "convert one of them with `float(...)`");
                    }
                    let ty = best.ty;
                    best = call(builtin, vec![best, other], ty)?;
                }
                return Ok(best);
            }
            _ => {}
        }
        if matches!(first.kind, ast::ExprKind::Range { .. }) {
            return self.no_builtin(name, name_span);
        }
        let list = self.value(first)?;
        self.list_builtin(name, list, rest, span, name_span)
    }

    fn list_builtin(
        &mut self,
        name: &str,
        mut list: Expr,
        rest: &[ast::Expr],
        span: Span,
        name_span: Span,
    ) -> Lower<Expr> {
        let call = |builtin, args, ty| Ok(make(ExprKind::Builtin(builtin, args), ty, span));
        if list.ty == TypeId::ANY {
            // The first item that goes in decides the type.
            let item = match (name, rest) {
                ("push", [item, ..]) | ("insert", [_, item]) => Some(self.value(item)?.ty),
                ("extend", [other]) => {
                    let other = self.value(other)?;
                    self.item_type(other.ty)
                }
                _ => None,
            };
            if let Some(item) = item {
                self.settle(&mut list, item)?;
            } else if name != "len" {
                let hint = "write it down, as in `var xs: [float] = []`";
                return self.beyond(list.span, "the type of the items is not known yet", hint);
            }
        }
        let Some(item) = self.item_type(list.ty) else {
            return match name {
                "len" => call(Builtin::Len, vec![list], TypeId::INT),
                _ => self.no_builtin(name, name_span),
            };
        };
        let ty = list.ty;
        let number = is_number(item);
        match (name, rest) {
            ("len", []) => call(Builtin::Len, vec![list], TypeId::INT),
            ("push", [_, ..]) => {
                let mut pushes = Vec::new();
                for value in rest {
                    let value = self.typed(value, item, "a new item")?;
                    let args = vec![list.clone(), value];
                    pushes.push(call(Builtin::Push, args, TypeId::NIL)?);
                }
                match pushes.len() {
                    1 => Ok(pushes.remove(0)),
                    _ if matches!(list.kind, ExprKind::Var(_)) => {
                        Ok(make(ExprKind::Block(pushes), TypeId::NIL, span))
                    }
                    _ => self.beyond(span, "machine code pushes one item at a time", ""),
                }
            }
            ("pop", []) => call(Builtin::Pop, vec![list], item),
            ("insert", [at, value]) => {
                let at = self.int(at, "an index")?;
                let value = self.typed(value, item, "a new item")?;
                call(Builtin::Insert, vec![list, at, value], TypeId::NIL)
            }
            ("remove", [at]) => {
                let at = self.int(at, "an index")?;
                call(Builtin::Remove, vec![list, at], item)
            }
            ("clear", []) => call(Builtin::Clear, vec![list], TypeId::NIL),
            ("copy", []) => call(Builtin::Copy, vec![list], ty),
            ("reverse", []) => call(Builtin::Reverse, vec![list], ty),
            ("first" | "last", []) => {
                let at = if name == "first" { 0 } else { -1 };
                let at = make(ExprKind::Int(at), TypeId::INT, span);
                let kind = ExprKind::Index(Box::new(list), Box::new(at));
                Ok(make(kind, item, span))
            }
            ("extend", [other]) => {
                let other = self.typed(other, ty, "the other list")?;
                call(Builtin::Extend, vec![list, other], TypeId::NIL)
            }
            ("contains", [value]) if number || item == TypeId::BOOL => {
                let value = self.typed(value, item, "the item")?;
                call(Builtin::Contains, vec![list, value], TypeId::BOOL)
            }
            ("sum", []) if number => call(Builtin::Sum, vec![list], item),
            ("min", []) if number => call(Builtin::Smallest, vec![list], item),
            ("max", []) if number => call(Builtin::Largest, vec![list], item),
            ("sort", []) if number => call(Builtin::Sort, vec![list], ty),
            _ => self.no_builtin(name, name_span),
        }
    }

    fn no_builtin<T>(&mut self, name: &str, span: Span) -> Lower<T> {
        let hint = match name {
            "print" | "write" => "return the values, and print them where the function is called",
            "map" | "filter" | "reduce" | "zip" | "enumerate" => "use a loop",
            "at" | "set" => "for a list of lists write `rows[i][j]`",
            _ => "",
        };
        self.beyond(span, format!("machine code cannot use `{name}` here"), hint)
    }
}

fn is_ident(expr: &ast::Expr, name: &str) -> bool {
    matches!(&expr.kind, ast::ExprKind::Ident(n) if &**n == name)
}

/// Whether machine code can hold values of a type.
pub fn is_native(ty: TypeId, types: &Types, globals: &Globals) -> bool {
    fn check(ty: TypeId, types: &Types, globals: &Globals, seen: &mut Vec<TypeId>) -> bool {
        if seen.contains(&ty) {
            return true;
        }
        match types.get(ty) {
            Ty::Kind(kind) => matches!(kind, Kind::Int | Kind::Float | Kind::Bool),
            Ty::List(item) => check(*item, types, globals, seen),
            Ty::Named { global, .. } => {
                seen.push(ty);
                let fields = globals.structs.get(global);
                fields.is_some_and(|f| f.iter().all(|(_, ty)| check(*ty, types, globals, seen)))
            }
            Ty::Any | Ty::Optional(_) => false,
        }
    }
    check(ty, types, globals, &mut Vec::new())
}
