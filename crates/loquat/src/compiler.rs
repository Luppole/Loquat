//! Translates the syntax tree into bytecode, in one pass.
//!
//! Names are resolved here, so a misspelled variable, an assignment to a `let`
//! or a call with the wrong number of arguments is reported before the program
//! starts.
//!
//! Closures copy the variables they use. That is invisible for a `let`, which
//! never changes. A `var` that a closure might use is put in a heap cell, and
//! the closure copies the reference to it.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::ast::{self, *};
use crate::bytecode::*;
use crate::diagnostic::{arity_message, count, suggest, Diagnostic, Source, Span};
use crate::globals::{Callable, Constant, Global, GlobalKind, Globals, TypeInfo, BUILTINS};
use crate::heap::Heap;
use crate::ir::{Code, FuncId};
use crate::lexer::Keyword;
use crate::lower::{is_native, lower, Candidate, Lowered};
use crate::symbol::{Symbol, Symbols};
use crate::types::{better_name, kind_named, Ty, TypeId};
use crate::value::Value;

type Compile<T> = Result<T, Diagnostic>;

pub struct Compiled {
    /// Runs the top level of the program.
    pub script: Rc<Function>,
    pub tests: Vec<(Name, Rc<Function>)>,
    /// What became of the functions with types.
    pub lowered: Vec<Lowered>,
}

pub struct Input<'a> {
    pub source: &'a Rc<Source>,
    pub program: &'a Program,
    pub module: usize,
    /// The module behind each import path in the program.
    pub imports: &'a HashMap<Name, usize>,
    /// Whether top-level names may be declared again, as in a REPL.
    pub allow_redeclaration: bool,
}

pub fn compile(
    input: &Input,
    globals: &mut Globals,
    heap: &mut Heap,
    symbols: &mut Symbols,
    code: &mut Code,
) -> Compile<Compiled> {
    let mut compiler = Compiler {
        source: input.source,
        module: input.module,
        imports: input.imports,
        globals,
        heap,
        symbols,
        functions: Vec::new(),
        tests: Vec::new(),
        compiled: HashMap::new(),
        errors: Vec::new(),
    };
    compiler.declare_globals(&input.program.body, input.allow_redeclaration)?;
    compiler.functions.push(FunctionState::new(
        "<script>".into(),
        input.program.inner_names.clone(),
        false,
    ));
    let span = input.program.body.span;
    compiler.hoist_globals(&input.program.body)?;
    compiler.statements(&input.program.body, Use::Value)?;
    if let Some(error) = Diagnostic::join(std::mem::take(&mut compiler.errors)) {
        return Err(error);
    }
    compiler.emit(Op::Return, span);
    let script = compiler.finish_function(0, 0);
    let lowered = compiler.typed_functions(&input.program.body, code)?;
    if let Some(error) = Diagnostic::join(std::mem::take(&mut compiler.errors)) {
        return Err(error);
    }
    Ok(Compiled {
        script,
        tests: compiler.tests,
        lowered,
    })
}

/// What is known about a function with types after compiling.
pub struct TypedFunction {
    pub name: String,
    pub span: Span,
    /// Why it runs in the interpreter. Empty if it runs as machine code.
    pub problems: Vec<Diagnostic>,
}

/// What happens to the result of an expression.
#[derive(Clone, Copy, PartialEq)]
enum Use {
    /// Leave nothing on the stack.
    Discard,
    /// Leave the value on the stack.
    Value,
    /// Leave the value on the stack. The function returns it right away.
    Tail,
}

struct Local {
    name: Name,
    slot: u32,
    mutable: bool,
    is_cell: bool,
    ty: TypeId,
}

struct Capture {
    name: Name,
    from: CaptureFrom,
    mutable: bool,
    is_cell: bool,
    ty: TypeId,
}

struct Loop {
    start: u32,
    breaks: Vec<usize>,
    height: u32,
}

struct FunctionState {
    name: Name,
    inner_names: HashSet<Name>,
    is_generator: bool,
    locals: Vec<Local>,
    captures: Vec<Capture>,
    loops: Vec<Loop>,
    scope_depth: usize,
    next_slot: u32,
    max_slot: u32,
    /// How many temporaries are on the stack.
    height: u32,
    try_depth: usize,
    /// The type of the result.
    returns: TypeId,
    code: Vec<Op>,
    spans: Vec<Span>,
    constants: Vec<Value>,
    functions: Vec<(Rc<Function>, Vec<CaptureFrom>)>,
    types: Vec<TypeTemplate>,
    handlers: Vec<Handler>,
}

impl FunctionState {
    fn new(name: Name, inner_names: HashSet<Name>, is_generator: bool) -> Self {
        FunctionState {
            name,
            inner_names,
            is_generator,
            locals: Vec::new(),
            captures: Vec::new(),
            loops: Vec::new(),
            scope_depth: 0,
            next_slot: 0,
            max_slot: 0,
            height: 0,
            try_depth: 0,
            returns: TypeId::ANY,
            code: Vec::new(),
            spans: Vec::new(),
            constants: Vec::new(),
            functions: Vec::new(),
            types: Vec::new(),
            handlers: Vec::new(),
        }
    }
}

fn named(info: &TypeInfo) -> Ty {
    Ty::Named {
        global: info.type_global,
        name: info.name.clone(),
    }
}

/// Where a name leads to.
enum Place {
    Local {
        slot: u32,
        is_cell: bool,
        mutable: bool,
        ty: TypeId,
    },
    Capture {
        index: u32,
        is_cell: bool,
        mutable: bool,
        ty: TypeId,
    },
    Global(Global),
}

struct Scope {
    locals: usize,
    next_slot: u32,
}

struct Compiler<'a> {
    source: &'a Rc<Source>,
    module: usize,
    imports: &'a HashMap<Name, usize>,
    globals: &'a mut Globals,
    heap: &'a mut Heap,
    symbols: &'a mut Symbols,
    /// The function being compiled comes last, after the ones around it.
    functions: Vec<FunctionState>,
    tests: Vec<(Name, Rc<Function>)>,
    /// The functions with types, by the position of their declaration.
    compiled: HashMap<u32, Rc<Function>>,
    /// Compiling goes on after a mistake to find others.
    errors: Vec<Diagnostic>,
}

impl Compiler<'_> {
    fn error(&self, span: Span, message: impl Into<String>) -> Diagnostic {
        Diagnostic::new(self.source, span, message)
    }

    fn f(&mut self) -> &mut FunctionState {
        self.functions.last_mut().expect("a current function")
    }

    // --- Emitting code ---

    fn emit(&mut self, op: Op, span: Span) -> usize {
        let f = self.f();
        f.code.push(op);
        f.spans.push(span);
        f.height = f.height.saturating_add_signed(stack_effect(op));
        f.code.len() - 1
    }

    fn here(&mut self) -> u32 {
        self.f().code.len() as u32
    }

    /// Points a jump that was emitted earlier at the next instruction.
    fn patch(&mut self, at: usize) {
        let here = self.here();
        match &mut self.f().code[at] {
            Op::Jump(target)
            | Op::JumpIfFalse(target)
            | Op::JumpIfTrue(target)
            | Op::And(target)
            | Op::Or(target)
            | Op::JumpIfNotEq(target)
            | Op::JumpIfNotNe(target)
            | Op::JumpIfNotLt(target)
            | Op::JumpIfNotLe(target)
            | Op::JumpIfNotGt(target)
            | Op::JumpIfNotGe(target)
            | Op::JumpIfPassed { target, .. }
            | Op::Next { exit: target, .. } => *target = here,
            other => unreachable!("{other:?} is not a jump"),
        }
    }

    fn patch_all(&mut self, jumps: Vec<usize>) {
        for jump in jumps {
            self.patch(jump);
        }
    }

    fn constant(&mut self, value: Value, span: Span) {
        let constants = &mut self.f().constants;
        constants.push(value);
        let index = constants.len() as u32 - 1;
        self.emit(Op::Const(index), span);
    }

    fn string(&mut self, text: &Name, span: Span) {
        let value = self.heap.constant_str(text);
        self.constant(value, span);
    }

    fn int(&mut self, n: i64, span: Span) {
        match i32::try_from(n) {
            Ok(n) => {
                self.emit(Op::Int(n), span);
            }
            Err(_) => self.constant(Value::Int(n), span),
        }
    }

    // --- Scopes and names ---

    fn begin_scope(&mut self) -> Scope {
        let f = self.f();
        f.scope_depth += 1;
        Scope {
            locals: f.locals.len(),
            next_slot: f.next_slot,
        }
    }

    fn end_scope(&mut self, scope: Scope) {
        let f = self.f();
        f.scope_depth -= 1;
        f.locals.truncate(scope.locals);
        f.next_slot = scope.next_slot;
    }

    fn at_top_level(&self) -> bool {
        self.functions.len() == 1 && self.functions[0].scope_depth == 0
    }

    fn new_slots(&mut self, count: u32, span: Span) -> Compile<u32> {
        let f = self.f();
        let slot = f.next_slot;
        f.next_slot += count;
        f.max_slot = f.max_slot.max(f.next_slot);
        if f.next_slot > u32::from(u16::MAX) {
            return Err(self.error(span, "this function has too many variables"));
        }
        Ok(slot)
    }

    fn add_local(&mut self, name: &Name, mutable: bool, is_cell: bool, span: Span) -> Compile<u32> {
        self.add_typed_local(name, TypeId::ANY, mutable, is_cell, span)
    }

    fn add_typed_local(
        &mut self,
        name: &Name,
        ty: TypeId,
        mutable: bool,
        is_cell: bool,
        span: Span,
    ) -> Compile<u32> {
        let slot = self.new_slots(1, span)?;
        self.f().locals.push(Local {
            name: name.clone(),
            slot,
            mutable,
            is_cell,
            ty,
        });
        Ok(slot)
    }

    /// Creates a variable from the value on top of the stack.
    fn bind(&mut self, name: &Name, mutable: bool, span: Span) -> Compile<()> {
        self.bind_typed(name, TypeId::ANY, mutable, span)
    }

    fn bind_typed(&mut self, name: &Name, ty: TypeId, mutable: bool, span: Span) -> Compile<()> {
        if self.at_top_level() {
            let global = self.globals.modules[self.module][name].slot;
            self.emit(Op::SetGlobal(global), span);
            return Ok(());
        }
        let is_cell = mutable && self.f().inner_names.contains(name);
        let slot = self.add_typed_local(name, ty, mutable, is_cell, span)?;
        let op = if is_cell {
            Op::NewCell(slot)
        } else {
            Op::SetLocal(slot)
        };
        self.emit(op, span);
        Ok(())
    }

    fn resolve(&mut self, name: &str) -> Option<Place> {
        let current = self.functions.len() - 1;
        if let Some(local) = self.functions[current]
            .locals
            .iter()
            .rev()
            .find(|l| &*l.name == name)
        {
            return Some(Place::Local {
                slot: local.slot,
                is_cell: local.is_cell,
                mutable: local.mutable,
                ty: local.ty,
            });
        }
        if let Some(index) = self.capture(current, name) {
            let capture = &self.functions[current].captures[index as usize];
            return Some(Place::Capture {
                index,
                is_cell: capture.is_cell,
                mutable: capture.mutable,
                ty: capture.ty,
            });
        }
        let global = self.globals.lookup(self.module, name)?;
        Some(Place::Global(global.clone()))
    }

    /// Finds a variable of the functions around `function`, and adds it to the
    /// captures of every function on the way.
    fn capture(&mut self, function: usize, name: &str) -> Option<u32> {
        let existing = self.functions[function]
            .captures
            .iter()
            .position(|c| &*c.name == name);
        if let Some(index) = existing {
            return Some(index as u32);
        }
        let outer = function.checked_sub(1)?;
        let local = self.functions[outer]
            .locals
            .iter()
            .rev()
            .find(|l| &*l.name == name);
        let capture = if let Some(local) = local {
            Capture {
                name: local.name.clone(),
                from: CaptureFrom::Local(local.slot),
                mutable: local.mutable,
                is_cell: local.is_cell,
                ty: local.ty,
            }
        } else {
            let index = self.capture(outer, name)?;
            let outer = &self.functions[outer].captures[index as usize];
            Capture {
                name: outer.name.clone(),
                from: CaptureFrom::Capture(index),
                mutable: outer.mutable,
                is_cell: outer.is_cell,
                ty: outer.ty,
            }
        };
        let captures = &mut self.functions[function].captures;
        captures.push(capture);
        Some(captures.len() as u32 - 1)
    }

    fn undefined(&self, name: &str, span: Span) -> Diagnostic {
        let error = self.error(span, format!("`{name}` is not defined"));
        let known = match name {
            "null" | "None" | "undefined" => Some("nil"),
            "this" => Some("self"),
            "True" => Some("true"),
            "False" => Some("false"),
            "function" | "def" | "func" => Some("fn"),
            "const" => Some("let"),
            "class" => Some("struct"),
            "elif" => Some("else if"),
            "switch" => Some("match"),
            "println" | "echo" | "console" => Some("print"),
            _ => None,
        };
        let locals = self.functions.iter().flat_map(|f| &f.locals);
        let modules = [self.module, BUILTINS].map(|m| &self.globals.modules[m]);
        let names = locals
            .map(|l| &*l.name)
            .chain(modules.into_iter().flat_map(|m| m.keys().map(|n| &**n)))
            .chain(Keyword::ALL.iter().copied());
        match known.or_else(|| suggest(name, names)) {
            Some(better) => error.did_you_mean(better),
            None => error,
        }
    }

    fn load(&mut self, name: &Name, span: Span) -> Compile<()> {
        let op = match self.resolve(name) {
            None => return Err(self.undefined(name, span)),
            Some(Place::Local { slot, is_cell, .. }) => match is_cell {
                true => Op::GetCell(slot),
                false => Op::GetLocal(slot),
            },
            Some(Place::Capture { index, is_cell, .. }) => match is_cell {
                true => Op::GetCaptureCell(index),
                false => Op::GetCapture(index),
            },
            Some(Place::Global(global)) => {
                if let GlobalKind::Module(_) = global.kind {
                    let error = self.error(span, format!("`{name}` is a module, not a value"));
                    return Err(error.with_hint(format!("use something in it: `{name}.item`")));
                }
                Op::GetGlobal(global.slot)
            }
        };
        self.emit(op, span);
        Ok(())
    }

    fn store(&mut self, name: &Name, span: Span) -> Compile<()> {
        let Some(place) = self.resolve(name) else {
            let error = self.undefined(name, span);
            return Err(if error.hint.is_some() {
                error
            } else {
                error.with_hint(format!("declare it first with `var {name} = ...`"))
            });
        };
        let (op, mutable, ty) = match place {
            Place::Local {
                slot,
                is_cell,
                mutable,
                ty,
            } => match is_cell {
                true => (Op::SetCell(slot), mutable, ty),
                false => (Op::SetLocal(slot), mutable, ty),
            },
            Place::Capture {
                index, mutable, ty, ..
            } => (Op::SetCaptureCell(index), mutable, ty),
            Place::Global(global) => (Op::SetGlobal(global.slot), global.mutable, global.ty),
        };
        if !mutable {
            let error = self.error(span, format!("`{name}` cannot be assigned to again"));
            return Err(error.with_hint(format!("declare it with `var {name}` to allow changes")));
        }
        self.check_value(name, ty, span);
        self.emit(op, span);
        Ok(())
    }

    // --- Top level ---

    /// Makes all top-level names known, so that functions can use names that
    /// are declared further down.
    fn declare_globals(&mut self, body: &Block, allow_redeclaration: bool) -> Compile<()> {
        let mut seen: HashSet<Name> = HashSet::new();
        let mut typed = Vec::new();
        for stmt in &body.stmts {
            let mut names: Vec<(Name, Span, bool, GlobalKind)> = Vec::new();
            match &stmt.kind {
                StmtKind::Let {
                    pattern, mutable, ..
                } => pattern.each_binding(&mut |name, span| {
                    names.push((name.clone(), span, *mutable, GlobalKind::Value));
                }),
                StmtKind::Fn(decl) => {
                    if let Some(ident) = &decl.name {
                        let kind = GlobalKind::Function {
                            required: required_params(&decl.params),
                            params: decl.params.len(),
                        };
                        names.push((ident.name.clone(), ident.span, false, kind));
                    }
                }
                StmtKind::Import { path, alias, .. } => {
                    let kind = GlobalKind::Module(self.imports[path]);
                    names.push((alias.name.clone(), alias.span, false, kind));
                }
                StmtKind::Type(decl) => names = self.type_globals(decl),
                _ => {}
            }
            let ty = match &stmt.kind {
                StmtKind::Let { ty, .. } => ty.as_ref(),
                _ => None,
            };
            if let Some(ty) = ty {
                typed.push((ty, names.iter().map(|n| n.0.clone()).collect::<Vec<_>>()));
            }
            for (name, span, mutable, kind) in names {
                if !seen.insert(name.clone()) && !allow_redeclaration {
                    let message = format!("`{name}` is declared twice in this file");
                    return Err(self.error(span, message));
                }
                self.globals.define(self.module, &name, mutable, kind);
            }
        }
        // All types are known now.
        for (ty, names) in typed {
            let ty = self.resolve_type(Some(ty))?;
            if let [name] = names.as_slice() {
                let global = self.globals.modules[self.module].get_mut(name);
                global.into_iter().for_each(|global| global.ty = ty);
            }
        }
        Ok(())
    }

    fn type_globals(&mut self, decl: &TypeDecl) -> Vec<(Name, Span, bool, GlobalKind)> {
        let variant_names: Rc<Vec<Name>> =
            Rc::new(decl.variants.iter().map(|v| v.name.name.clone()).collect());
        let mut names = Vec::new();
        let mut add = |ident: &Ident, info: TypeInfo| {
            let kind = GlobalKind::Type(Rc::new(info));
            names.push((ident.name.clone(), ident.span, false, kind));
        };
        if decl.is_enum {
            let type_global = self.globals.new_slot();
            add(
                &decl.name,
                TypeInfo {
                    name: decl.name.name.clone(),
                    fields: Vec::new(),
                    type_global,
                    siblings: None,
                    is_enum: true,
                },
            );
        }
        for variant in &decl.variants {
            for (i, field) in variant.fields.iter().enumerate() {
                let hint = u8::try_from(i).unwrap_or(0);
                self.globals
                    .field_hints
                    .insert(field.ident.name.clone(), hint);
            }
            let type_global = self.globals.new_slot();
            add(
                &variant.name,
                TypeInfo {
                    name: variant.name.name.clone(),
                    fields: variant
                        .fields
                        .iter()
                        .map(|f| f.ident.name.clone())
                        .collect(),
                    type_global,
                    siblings: decl.is_enum.then(|| variant_names.clone()),
                    is_enum: false,
                },
            );
        }
        names
    }

    fn own_global(&self, name: &Name) -> (u32, Option<Rc<TypeInfo>>) {
        let global = &self.globals.modules[self.module][name];
        match &global.kind {
            GlobalKind::Type(info) => (global.slot, Some(info.clone())),
            _ => (global.slot, None),
        }
    }

    /// Creates the types and functions before any other code runs.
    fn hoist_globals(&mut self, body: &Block) -> Compile<()> {
        for stmt in &body.stmts {
            if let StmtKind::Type(decl) = &stmt.kind {
                self.type_decl(decl, stmt.span)?;
            }
        }
        for stmt in &body.stmts {
            if let StmtKind::Fn(decl) = &stmt.kind {
                let (Some(ident), span) = (&decl.name, decl.span) else {
                    continue;
                };
                let name = ident.name.clone();
                self.or_go_on(|c| c.closure(decl, name, span));
                let (slot, _) = self.own_global(&ident.name);
                self.emit(Op::SetGlobal(slot), span);
            }
        }
        Ok(())
    }

    fn type_decl(&mut self, decl: &TypeDecl, span: Span) -> Compile<()> {
        let mut variants = Vec::new();
        for variant in &decl.variants {
            let (value_global, info) = self.own_global(&variant.name.name);
            let Some(info) = info else { continue };
            let mut field_types = Vec::new();
            if variant.fields.iter().any(|f| f.ty.is_some()) {
                for field in &variant.fields {
                    field_types.push(self.resolve_type(field.ty.as_ref())?);
                }
                if variant.fields.iter().all(|f| f.ty.is_some()) {
                    let names = variant.fields.iter().map(|f| f.ident.name.clone());
                    let fields = names.zip(field_types.iter().copied()).collect();
                    let fields = Rc::new(fields);
                    self.globals.structs.insert(info.type_global, fields);
                }
            }
            let fields = variant.fields.iter();
            let fields = fields.map(|f| self.symbols.intern(&f.ident.name));
            variants.push(VariantTemplate {
                name: variant.name.name.clone(),
                fields: fields.collect(),
                field_types,
                symbol: self.symbols.intern(&variant.name.name),
                value_global,
                type_global: info.type_global,
            });
        }
        let (global, info) = self.own_global(&decl.name.name);
        let type_global = info.map_or(global, |info| info.type_global);
        let mut methods = Vec::new();
        for method in &decl.methods {
            let Some(ident) = &method.name else { continue };
            let is_field = |v: &VariantDecl| v.fields.iter().any(|f| f.ident.name == ident.name);
            if decl.variants.iter().any(is_field) {
                let message = format!("`{}` is already the name of a field", ident.name);
                return Err(self.error(ident.span, message));
            }
            let takes_self = method
                .params
                .first()
                .is_some_and(|p| &*p.ident.name == "self");
            let name = format!("{}.{}", decl.name.name, ident.name);
            let (function, _) = self.compile_function(method, name.into())?;
            methods.push((self.symbols.intern(&ident.name), function, takes_self));
        }
        let types = &mut self.f().types;
        types.push(TypeTemplate {
            name: decl.name.name.clone(),
            is_enum: decl.is_enum,
            variants,
            methods,
            global,
            type_global,
        });
        let index = types.len() as u32 - 1;
        self.emit(Op::Type(index), span);
        Ok(())
    }

    // --- Machine code ---

    /// Prepares the functions with types to run as machine code.
    fn typed_functions(&mut self, body: &Block, code: &mut Code) -> Compile<Vec<Lowered>> {
        for stmt in &body.stmts {
            if let StmtKind::Let {
                pattern,
                mutable: false,
                value,
                ..
            } = &stmt.kind
            {
                if let PatternKind::Bind(name) = &pattern.kind {
                    let constant = self.constant_value(value);
                    let global = self.globals.modules[self.module].get_mut(name);
                    if let (Some(constant), Some(global)) = (constant, global) {
                        global.constant = Some(match (constant, global.ty) {
                            (Constant::Int(n), TypeId::FLOAT) => Constant::Float(n as f64),
                            _ => constant,
                        });
                    }
                }
            }
        }
        let mut candidates = Vec::new();
        for stmt in &body.stmts {
            match &stmt.kind {
                StmtKind::Fn(decl) => self.candidate(decl, None, code, &mut candidates)?,
                StmtKind::Type(owner) => {
                    for method in &owner.methods {
                        self.candidate(method, Some(owner), code, &mut candidates)?;
                    }
                }
                _ => {}
            }
        }
        let types = &mut self.heap.types;
        let mut lowered = lower(
            self.source,
            self.module,
            self.globals,
            types,
            code,
            &candidates,
        );
        let is_wrong = |l: &Lowered| {
            !l.problems.is_empty() && (l.is_fast || l.problems.iter().any(|p| p.is_mistake))
        };
        let wrong: HashSet<FuncId> = lowered
            .iter()
            .filter(|l| is_wrong(l))
            .map(|l| l.id)
            .collect();
        for (result, candidate) in lowered.iter_mut().zip(&candidates) {
            if result.problems.is_empty() {
                let function = &self.compiled[&candidate.decl.span.start];
                function.native.set(Some(result.id));
            }
            for problem in &result.problems {
                // The mistake in the other function is enough.
                let is_consequence = problem.callee.is_some_and(|id| wrong.contains(&id));
                if is_consequence || !(result.is_fast || problem.is_mistake) {
                    continue;
                }
                let mut diagnostic = problem.diagnostic.clone();
                if !problem.is_mistake {
                    let note = format!("`{}` is a `fast` function", result.name);
                    diagnostic.message = format!("{}, but {note}", diagnostic.message).into();
                }
                self.errors.push(diagnostic);
            }
        }
        Ok(lowered)
    }

    /// Adds a function to the candidates if its parameters have types that
    /// machine code can hold.
    fn candidate<'b>(
        &mut self,
        decl: &'b FnDecl,
        owner: Option<&TypeDecl>,
        code: &mut Code,
        candidates: &mut Vec<Candidate<'b>>,
    ) -> Compile<()> {
        let Some(ident) = &decl.name else {
            return Ok(());
        };
        let name = &ident.name;
        let info = owner.and_then(|owner| self.own_global(&owner.name.name).1);
        let mut params = Vec::new();
        let mut defaults = Vec::new();
        for (i, param) in decl.params.iter().enumerate() {
            let ty = match (&param.ty, &info) {
                (Some(ty), _) => Some(self.resolve_type(Some(ty))?),
                (None, Some(info)) if i == 0 && &*param.ident.name == "self" => {
                    self.heap.types.add(named(info))
                }
                _ => None,
            };
            let ty = ty.filter(|&ty| is_native(ty, &self.heap.types, self.globals));
            let Some(ty) = ty.filter(|_| param.pattern.is_none()) else {
                if !decl.is_fast {
                    return Ok(());
                }
                let message = match &param.ty {
                    Some(_) => "machine code cannot hold values of this type".to_string(),
                    None => format!(
                        "`{name}` is a `fast` function, so `{}` needs a type",
                        param.ident.name
                    ),
                };
                let span = param.ty.as_ref().map_or(param.ident.span, |ty| ty.span);
                let hint = "use `int`, `float`, `bool`, lists of them, or structs whose fields have such types";
                return Err(self.error(span, message).with_hint(hint));
            };
            params.push((param.ident.name.clone(), ty));
            if let Some(default) = &param.default {
                defaults.push(self.constant_value(default));
            }
        }
        let returns = match &decl.returns {
            Some(ty) => Some(self.resolve_type(Some(ty))?),
            None => None,
        };
        let has_types = decl.params.iter().any(|p| p.ty.is_some()) || decl.returns.is_some();
        let fits = returns
            .is_none_or(|ty| ty == TypeId::NIL || is_native(ty, &self.heap.types, self.globals));
        if decl.is_generator || !fits || !(has_types || decl.is_fast) {
            if decl.is_fast {
                let message = match decl.is_generator {
                    true => "a generator cannot be a `fast` function",
                    false => "machine code cannot return values of this type",
                };
                let span = decl.returns.as_ref().map_or(ident.span, |ty| ty.span);
                return Err(self.error(span, message));
            }
            return Ok(());
        }
        let id = code.functions.len() as FuncId;
        code.functions.push(None);
        let full_name: Name = match owner {
            Some(owner) => format!("{}.{name}", owner.name.name).into(),
            None => name.clone(),
        };
        match &info {
            Some(info) => {
                let key = (info.type_global, name.clone());
                self.globals.native_methods.insert(key, id);
            }
            None => {
                let (slot, _) = self.own_global(name);
                self.globals.native_functions.insert(slot, id);
            }
        }
        candidates.push(Candidate {
            id,
            decl,
            name: full_name.clone(),
            params: params.iter().map(|(_, ty)| *ty).collect(),
            returns,
        });
        let callable = Callable {
            name: full_name,
            params,
            defaults,
            returns,
        };
        self.globals.callables.insert(id, callable);
        Ok(())
    }

    /// Works out an expression that only consists of numbers, if it is simple.
    fn constant_value(&self, expr: &Expr) -> Option<Constant> {
        use ast::ExprKind as E;
        use Constant::{Bool, Float, Int};
        Some(match &expr.kind {
            E::Int(n) => Int(*n),
            E::Float(n) => Float(*n),
            E::Bool(b) => Bool(*b),
            E::Ident(name) => self.globals.lookup(self.module, name)?.constant?,
            E::Neg(operand) => match self.constant_value(operand)? {
                Int(n) => Int(n.checked_neg()?),
                Float(n) => Float(-n),
                Bool(_) => return None,
            },
            E::Binary(op, left, right) => {
                let (left, right) = (self.constant_value(left)?, self.constant_value(right)?);
                if let (Int(a), Int(b)) = (left, right) {
                    return Some(match op {
                        BinOp::Add => Int(a.checked_add(b)?),
                        BinOp::Sub => Int(a.checked_sub(b)?),
                        BinOp::Mul => Int(a.checked_mul(b)?),
                        BinOp::Pow => Int(a.checked_pow(u32::try_from(b).ok()?)?),
                        BinOp::Div if b != 0 => Float(a as f64 / b as f64),
                        _ => return None,
                    });
                }
                let number = |constant| match constant {
                    Int(n) => Some(n as f64),
                    Float(n) => Some(n),
                    Bool(_) => None,
                };
                let (a, b) = (number(left)?, number(right)?);
                Float(match op {
                    BinOp::Add => a + b,
                    BinOp::Sub => a - b,
                    BinOp::Mul => a * b,
                    BinOp::Div => a / b,
                    _ => return None,
                })
            }
            _ => return None,
        })
    }

    // --- Statements ---

    fn block(&mut self, block: &Block, usage: Use) -> Compile<()> {
        let scope = self.begin_scope();
        for stmt in &block.stmts {
            // A local function that closures mention can be used by functions
            // declared before it, so its variable exists from the start.
            if let StmtKind::Fn(FnDecl {
                name: Some(ident), ..
            }) = &stmt.kind
            {
                if self.f().inner_names.contains(&ident.name) {
                    let slot = self.add_local(&ident.name, false, true, ident.span)?;
                    self.emit(Op::EmptyCell(slot), ident.span);
                }
            }
        }
        self.statements(block, usage)?;
        self.end_scope(scope);
        Ok(())
    }

    /// Compiles the statements of a block. Its value is that of the last
    /// statement, if that is an expression.
    fn statements(&mut self, block: &Block, usage: Use) -> Compile<()> {
        let last = block.stmts.len().wrapping_sub(1);
        for (i, stmt) in block.stmts.iter().enumerate() {
            match &stmt.kind {
                StmtKind::Expr(expr) if i == last => {
                    if !self.or_go_on(|c| c.expr(expr, usage)) && usage != Use::Discard {
                        self.emit(Op::Nil, block.span);
                    }
                    return Ok(());
                }
                _ => {
                    if !self.or_go_on(|c| c.statement(stmt)) {
                        self.declare_anyway(stmt);
                    }
                }
            }
        }
        if usage != Use::Discard {
            self.emit(Op::Nil, block.span);
        }
        Ok(())
    }

    /// Notes a mistake and restores the state from before. The code is useless
    /// then, but the compiler can look for more mistakes.
    fn or_go_on(&mut self, compile: impl FnOnce(&mut Self) -> Compile<()>) -> bool {
        let functions = self.functions.len();
        let f = self.f();
        let (height, depth, slot) = (f.height, f.scope_depth, f.next_slot);
        let (locals, loops, tries) = (f.locals.len(), f.loops.len(), f.try_depth);
        let Err(error) = compile(self) else {
            return true;
        };
        self.errors.push(error);
        self.functions.truncate(functions);
        let f = self.f();
        (f.height, f.scope_depth, f.next_slot) = (height, depth, slot);
        f.locals.truncate(locals);
        f.loops.truncate(loops);
        f.try_depth = tries;
        false
    }

    /// Declares the variables of a statement with a mistake, because their uses
    /// are right.
    fn declare_anyway(&mut self, stmt: &Stmt) {
        if self.at_top_level() {
            return;
        }
        let result = match &stmt.kind {
            StmtKind::Let {
                pattern, mutable, ..
            } => {
                self.emit(Op::Nil, stmt.span);
                self.bind_pattern(pattern, *mutable)
            }
            StmtKind::Fn(FnDecl {
                name: Some(name), ..
            }) => {
                self.emit(Op::Nil, stmt.span);
                self.bind(&name.name, false, name.span)
            }
            _ => Ok(()),
        };
        // A problem with the names themselves was the mistake.
        drop(result);
    }

    fn statement(&mut self, stmt: &Stmt) -> Compile<()> {
        let span = stmt.span;
        match &stmt.kind {
            StmtKind::Expr(expr) => self.expr(expr, Use::Discard),
            StmtKind::Let {
                pattern,
                mutable,
                ty,
                value,
            } => self.let_statement(pattern, *mutable, ty.as_ref(), value),
            StmtKind::Fn(_) if self.at_top_level() => Ok(()),
            StmtKind::Fn(decl) => {
                let Some(ident) = &decl.name else {
                    return Ok(());
                };
                self.closure(decl, ident.name.clone(), span)?;
                match self.resolve(&ident.name) {
                    Some(Place::Local {
                        slot,
                        is_cell: true,
                        mutable: false,
                        ..
                    }) if self.f().inner_names.contains(&ident.name) => {
                        self.emit(Op::SetCell(slot), span);
                        Ok(())
                    }
                    _ => self.bind(&ident.name, false, span),
                }
            }
            StmtKind::Type(_) | StmtKind::Import { .. } | StmtKind::Test { .. }
                if !self.at_top_level() =>
            {
                let what = match &stmt.kind {
                    StmtKind::Type(_) => "types",
                    StmtKind::Import { .. } => "imports",
                    _ => "tests",
                };
                let message = format!("{what} can only be declared at the top level of a file");
                Err(self.error(span, message))
            }
            StmtKind::Type(_) | StmtKind::Import { .. } => Ok(()),
            StmtKind::Test { name, body } => {
                let (function, _) = self.compile_function(body, format!("test {name:?}").into())?;
                self.tests.push((name.clone(), function));
                Ok(())
            }
            StmtKind::Assert { condition, message } => self.assert(condition, message.as_ref()),
        }
    }

    /// The type that an annotation stands for. Without one, anything goes.
    fn resolve_type(&mut self, ty: Option<&TypeExpr>) -> Compile<TypeId> {
        let Some(ty) = ty else {
            return Ok(TypeId::ANY);
        };
        let resolved = match &ty.kind {
            TypeExprKind::List(item) => Ty::List(self.resolve_type(Some(item))?),
            TypeExprKind::Optional(inner) => Ty::Optional(self.resolve_type(Some(inner))?),
            TypeExprKind::Name(path) => self.named_type(path)?,
        };
        let Some(id) = self.heap.types.add(resolved) else {
            return Err(self.error(ty.span, "this program has too many types"));
        };
        let key = (self.module, ty.span.start);
        self.globals.annotations.insert(key, id);
        Ok(id)
    }

    fn named_type(&mut self, path: &TypePath) -> Compile<Ty> {
        let name = &path.name;
        if let Some(module) = &path.module {
            let receiver = Expr {
                kind: ExprKind::Ident(module.name.clone()),
                span: module.span,
            };
            return match self.module_member(&receiver, name)? {
                Some(Global {
                    kind: GlobalKind::Type(info),
                    ..
                }) => Ok(named(&info)),
                Some(_) => Err(self.error(name.span, format!("`{}` is not a type", name.name))),
                None => Err(self.undefined(&module.name, module.span)),
            };
        }
        if let Some(kind) = kind_named(&name.name) {
            return Ok(Ty::Kind(kind));
        }
        if &*name.name == "any" {
            return Ok(Ty::Any);
        }
        if let Some(global) = self.globals.lookup(self.module, &name.name) {
            if let GlobalKind::Type(info) = &global.kind {
                return Ok(named(info));
            }
        }
        let error = self.error(name.span, format!("there is no type `{}`", name.name));
        let types = self.globals.modules[self.module].iter();
        let types = types.filter(|(_, global)| matches!(global.kind, GlobalKind::Type(_)));
        let known = types.map(|(name, _)| &**name);
        let better = better_name(&name.name).or_else(|| suggest(&name.name, known));
        Err(match better {
            Some("list") => error.with_hint("write a list of floats as `[float]`"),
            Some(better) => error.did_you_mean(better),
            None => error.with_hint("types start with a capital letter, except `int`, `float`, `bool`, `string`, `map`, `any` and lists such as `[float]`"),
        })
    }

    /// Checks the top value before it goes into a variable with a type.
    fn check_value(&mut self, name: &Name, ty: TypeId, span: Span) {
        if ty != TypeId::ANY {
            let name = self.symbols.intern(name);
            self.emit(Op::CheckValue { ty, name }, span);
        }
    }

    fn let_statement(
        &mut self,
        pattern: &Pattern,
        mutable: bool,
        ty: Option<&TypeExpr>,
        value: &Expr,
    ) -> Compile<()> {
        if ty.is_some() {
            let ty = self.resolve_type(ty)?;
            self.expr(value, Use::Value)?;
            let PatternKind::Bind(name) = &pattern.kind else {
                let what = "the value".into();
                self.check_value(&what, ty, value.span);
                return self.bind_pattern(pattern, mutable);
            };
            self.check_value(name, ty, value.span);
            return self.bind_typed(name, ty, mutable, pattern.span);
        }
        if let (PatternKind::Bind(name), ExprKind::Lambda(decl)) = (&pattern.kind, &value.kind) {
            // Let a local lambda call itself.
            if !self.at_top_level() && !mutable && self.f().inner_names.contains(name) {
                let slot = self.add_local(name, false, true, pattern.span)?;
                self.emit(Op::EmptyCell(slot), pattern.span);
                self.closure(decl, name.clone(), value.span)?;
                self.emit(Op::SetCell(slot), pattern.span);
                return Ok(());
            }
            self.closure(decl, name.clone(), value.span)?;
            return self.bind(name, mutable, pattern.span);
        }
        self.expr(value, Use::Value)?;
        self.bind_pattern(pattern, mutable)
    }

    /// Takes the top value apart. Fails at run time if it has another shape.
    fn bind_pattern(&mut self, pattern: &Pattern, mutable: bool) -> Compile<()> {
        match &pattern.kind {
            PatternKind::Bind(name) => self.bind(name, mutable, pattern.span),
            PatternKind::Wildcard => {
                self.emit(Op::Pop, pattern.span);
                Ok(())
            }
            _ => {
                let slot = self.new_slots(1, pattern.span)?;
                self.emit(Op::SetLocal(slot), pattern.span);
                let mut failures = Vec::new();
                self.pattern(pattern, slot, mutable, &mut failures)?;
                let done = self.emit(Op::Jump(0), pattern.span);
                self.patch_all(failures);
                self.emit(Op::NoMatch(slot), pattern.span);
                self.patch(done);
                Ok(())
            }
        }
    }

    fn assert(&mut self, condition: &Expr, message: Option<&Expr>) -> Compile<()> {
        let span = condition.span;
        if let Some(message) = message {
            self.expr(condition, Use::Value)?;
            let passed = self.emit(Op::JumpIfTrue(0), span);
            self.expr(message, Use::Value)?;
            self.emit(Op::AssertFail, span);
            self.patch(passed);
        } else if let ExprKind::Binary(op, left, right) = &condition.kind {
            if *op as u8 >= BinOp::Eq as u8 {
                self.expr(left, Use::Value)?;
                self.expr(right, Use::Value)?;
                self.emit(Op::AssertCompare(*op), span);
            } else {
                self.expr(condition, Use::Value)?;
                self.emit(Op::Assert, span);
            }
        } else {
            self.expr(condition, Use::Value)?;
            self.emit(Op::Assert, span);
        }
        Ok(())
    }

    // --- Functions ---

    fn closure(&mut self, decl: &FnDecl, name: Name, span: Span) -> Compile<()> {
        let compiled = self.compile_function(decl, name)?;
        let functions = &mut self.f().functions;
        functions.push(compiled);
        let index = functions.len() as u32 - 1;
        self.emit(Op::Closure(index), span);
        Ok(())
    }

    fn compile_function(
        &mut self,
        decl: &FnDecl,
        name: Name,
    ) -> Compile<(Rc<Function>, Vec<CaptureFrom>)> {
        let state = FunctionState::new(name, decl.inner_names.clone(), decl.is_generator);
        self.functions.push(state);
        if decl.params.len() > usize::from(u8::MAX) {
            return Err(self.error(decl.span, "this function has too many parameters"));
        }
        let mut types = Vec::new();
        for param in &decl.params {
            self.add_local(&param.ident.name, false, false, param.ident.span)?;
            types.push(self.resolve_type(param.ty.as_ref())?);
        }
        let returns = self.resolve_type(decl.returns.as_ref())?;
        if decl.is_generator && decl.returns.is_some() {
            let error = self.error(decl.span, "the result of a generator has no type");
            return Err(error.with_hint("leave out the `->` and the type after it"));
        }
        self.f().returns = returns;
        for (i, param) in decl.params.iter().enumerate() {
            if let Some(default) = &param.default {
                let slot = i as u16;
                let passed = self.emit(Op::JumpIfPassed { slot, target: 0 }, param.ident.span);
                self.expr(default, Use::Value)?;
                self.emit(Op::SetLocal(u32::from(slot)), param.ident.span);
                self.patch(passed);
            }
            if types[i] != TypeId::ANY {
                let check = Op::CheckParam {
                    slot: i as u8,
                    ty: types[i],
                    name: self.symbols.intern(&param.ident.name),
                };
                self.emit(check, param.ident.span);
            }
        }
        for (i, param) in decl.params.iter().enumerate() {
            if let Some(pattern) = &param.pattern {
                self.emit(Op::GetLocal(i as u32), pattern.span);
                self.bind_pattern(pattern, false)?;
            }
        }
        let end = Span {
            start: decl.body.span.end.saturating_sub(1),
            end: decl.body.span.end,
        };
        if decl.is_generator {
            self.block(&decl.body, Use::Discard)?;
            self.emit(Op::Nil, end);
        } else {
            self.block(&decl.body, Use::Tail)?;
        }
        self.emit_return(end);
        let captures = self.f().captures.iter().map(|c| c.from).collect();
        let function = self.finish_function(required_params(&decl.params), decl.params.len());
        if self.functions.len() == 1 && !decl.is_generator {
            self.compiled.insert(decl.span.start, function.clone());
        }
        Ok((function, captures))
    }

    fn emit_return(&mut self, span: Span) {
        let returns = self.f().returns;
        if returns != TypeId::ANY {
            self.emit(Op::CheckResult(returns), span);
        }
        self.emit(Op::Return, span);
    }

    fn finish_function(&mut self, required: usize, params: usize) -> Rc<Function> {
        let f = self.functions.pop().expect("a current function");
        Rc::new(Function {
            name: f.name,
            source: self.source.clone(),
            required: required as u32,
            params: params as u32,
            locals: f.max_slot,
            is_generator: f.is_generator,
            native: Cell::new(None),
            code: f.code,
            spans: f.spans,
            constants: f.constants,
            functions: f.functions,
            types: f.types,
            handlers: f.handlers,
        })
    }

    // --- Expressions ---

    /// Compiles an expression. Code after it always sees one more value on the
    /// stack, or none with [`Use::Discard`], even if the expression jumps away.
    fn expr(&mut self, expr: &Expr, usage: Use) -> Compile<()> {
        let height = self.f().height;
        let usage = match usage {
            Use::Tail if self.f().is_generator || self.f().try_depth > 0 => Use::Value,
            usage => usage,
        };
        let pushed = self.expr_kind(expr, usage)?;
        match (pushed, usage) {
            (true, Use::Discard) => {
                self.emit(Op::Pop, expr.span);
            }
            (false, Use::Value | Use::Tail) => {
                self.emit(Op::Nil, expr.span);
            }
            _ => {}
        }
        self.f().height = height + u32::from(usage != Use::Discard);
        Ok(())
    }

    /// Returns whether the code pushes a value. Expressions that always jump
    /// away count as having done what `usage` asks for.
    fn expr_kind(&mut self, expr: &Expr, usage: Use) -> Compile<bool> {
        let span = expr.span;
        let wanted = usage != Use::Discard;
        match &expr.kind {
            ExprKind::Nil => {
                self.emit(Op::Nil, span);
            }
            ExprKind::Bool(b) => {
                self.emit(Op::Bool(*b), span);
            }
            ExprKind::Int(n) => self.int(*n, span),
            ExprKind::Float(n) => self.constant(Value::float(*n), span),
            ExprKind::Str(text) => self.string(text, span),
            ExprKind::Interpolation(parts) => {
                self.values(parts)?;
                self.emit(Op::Interpolate(parts.len() as u32), span);
            }
            ExprKind::Ident(name) => self.load(name, span)?,
            ExprKind::List(items) => {
                self.values(items)?;
                self.emit(Op::List(items.len() as u32), span);
            }
            ExprKind::Map(entries) => {
                for (key, value) in entries {
                    self.expr(key, Use::Value)?;
                    self.expr(value, Use::Value)?;
                }
                self.emit(Op::Map(entries.len() as u32), span);
            }
            ExprKind::Range {
                start,
                end,
                inclusive,
            } => {
                self.expr(start, Use::Value)?;
                self.expr(end, Use::Value)?;
                let inclusive = *inclusive;
                self.emit(Op::Range { inclusive }, span);
            }
            ExprKind::Neg(operand) => {
                self.expr(operand, Use::Value)?;
                self.emit(Op::Neg, span);
            }
            ExprKind::Not(operand) => {
                self.expr(operand, Use::Value)?;
                self.emit(Op::Not, span);
            }
            ExprKind::Binary(op, left, right) => {
                self.expr(left, Use::Value)?;
                let fused = match (op, small_int(right), self.plain_local(right)) {
                    (BinOp::Add, Some(n), _) => Some(Op::AddInt(n)),
                    (BinOp::Sub, Some(n), _) => Some(Op::SubInt(n)),
                    (BinOp::Add, _, Some(slot)) => Some(Op::AddLocal(slot)),
                    (BinOp::Sub, _, Some(slot)) => Some(Op::SubLocal(slot)),
                    (BinOp::Mul, _, Some(slot)) => Some(Op::MulLocal(slot)),
                    _ => None,
                };
                if let Some(fused) = fused {
                    self.emit(fused, span);
                } else {
                    self.expr(right, Use::Value)?;
                    self.emit(binary_op(*op), span);
                }
            }
            ExprKind::And(left, right) | ExprKind::Or(left, right) => {
                self.expr(left, Use::Value)?;
                let op = match &expr.kind {
                    ExprKind::And(..) => Op::And(0),
                    _ => Op::Or(0),
                };
                let jump = self.emit(op, span);
                self.expr(right, Use::Value)?;
                self.patch(jump);
            }
            ExprKind::Call(callee, args) => self.call(callee, args, usage, span)?,
            ExprKind::Method(receiver, name, args) => {
                if let Some(global) = self.module_member(receiver, name)? {
                    self.check_arity(&name.name, &global, args.len(), span)?;
                    self.emit(Op::GetGlobal(global.slot), name.span);
                    self.values(args)?;
                    self.emit_call(args.len(), usage, span)?;
                } else {
                    self.expr(receiver, Use::Value)?;
                    self.values(args)?;
                    self.invoke(name, args.len(), span)?;
                }
            }
            ExprKind::Field(receiver, name) => {
                if let Some(global) = self.module_member(receiver, name)? {
                    self.emit(Op::GetGlobal(global.slot), span);
                } else {
                    let (hint, symbol) = self.field_name(name);
                    if let Some(slot) = self.plain_local(receiver) {
                        let load = Op::FieldOfLocal {
                            slot: slot as u16,
                            hint,
                            name: symbol,
                        };
                        self.emit(load, span);
                    } else {
                        self.expr(receiver, Use::Value)?;
                        self.emit(Op::GetField { hint, name: symbol }, span);
                    }
                }
            }
            ExprKind::Index(receiver, index) => {
                self.expr(receiver, Use::Value)?;
                if let Some(slot) = self.plain_local(index) {
                    self.emit(Op::IndexByLocal(slot), span);
                } else {
                    self.expr(index, Use::Value)?;
                    self.emit(Op::GetIndex, span);
                }
            }
            ExprKind::Assign { target, op, value } => {
                self.assign(target, *op, value, span)?;
                return Ok(false);
            }
            ExprKind::Block(block) => {
                self.block(block, usage)?;
                return Ok(wanted);
            }
            ExprKind::If {
                condition,
                then,
                otherwise,
            } => {
                let height = self.f().height;
                let to_else = self.condition(condition)?;
                self.block(then, usage)?;
                if wanted || otherwise.is_some() {
                    let to_end = self.emit(Op::Jump(0), span);
                    self.patch_all(to_else);
                    self.f().height = height;
                    match otherwise {
                        Some(otherwise) => self.expr(otherwise, usage)?,
                        None => {
                            self.emit(Op::Nil, span);
                        }
                    }
                    self.patch(to_end);
                } else {
                    self.patch_all(to_else);
                }
                return Ok(wanted);
            }
            ExprKind::Match(subject, arms) => {
                self.match_expr(subject, arms, usage, span)?;
                return Ok(wanted);
            }
            ExprKind::While(condition, body) => {
                let height = self.f().height;
                let start = self.here();
                let exit = self.condition(condition)?;
                let run = |c: &mut Self| c.block(body, Use::Discard);
                self.loop_body(start, height, span, run, exit)?;
                return Ok(false);
            }
            ExprKind::For {
                patterns,
                iterable,
                body,
            } => {
                let scope = self.begin_scope();
                self.expr(iterable, Use::Value)?;
                let slot = self.new_slots(2, span)?;
                self.emit(Op::Iterate(slot), iterable.span);
                let height = self.f().height;
                let start = self.here();
                let pair = patterns.len() == 2;
                let next = Op::Next {
                    pair,
                    slot: slot as u16,
                    exit: 0,
                };
                let exit = self.emit(next, iterable.span);
                let run = |c: &mut Self| {
                    let scope = c.begin_scope();
                    for pattern in patterns.iter().rev() {
                        c.bind_pattern(pattern, false)?;
                    }
                    c.block(body, Use::Discard)?;
                    c.end_scope(scope);
                    Ok(())
                };
                self.loop_body(start, height, span, run, vec![exit])?;
                self.end_scope(scope);
                return Ok(false);
            }
            ExprKind::Lambda(decl) => self.closure(decl, "<fn>".into(), span)?,
            ExprKind::Try {
                body,
                name,
                handler,
            } => {
                self.try_expr(body, name.as_ref(), handler, usage, span)?;
                return Ok(wanted);
            }
            ExprKind::Throw(value) => {
                self.expr(value, Use::Value)?;
                self.emit(Op::Throw, span);
                return Ok(wanted);
            }
            ExprKind::Return(value) => {
                if self.functions.len() == 1 {
                    return Err(self.error(span, "`return` only works inside a function"));
                }
                match value {
                    Some(value) if self.f().is_generator => {
                        let error = self.error(value.span, "a generator cannot return a value");
                        return Err(error.with_hint("use `yield` to produce values"));
                    }
                    Some(value) => self.expr(value, Use::Tail)?,
                    None => {
                        self.emit(Op::Nil, span);
                    }
                }
                self.emit_return(span);
                return Ok(wanted);
            }
            ExprKind::Yield(value) => {
                match value {
                    Some(value) => self.expr(value, Use::Value)?,
                    None => {
                        self.emit(Op::Nil, span);
                    }
                }
                self.emit(Op::Yield, span);
            }
            ExprKind::Break | ExprKind::Continue => {
                let is_break = matches!(expr.kind, ExprKind::Break);
                let height = self.f().height;
                let Some((start, loop_height)) = self.f().loops.last().map(|l| (l.start, l.height))
                else {
                    let word = if is_break { "break" } else { "continue" };
                    return Err(self.error(span, format!("`{word}` only works inside a loop")));
                };
                for _ in loop_height..height {
                    self.emit(Op::Pop, span);
                }
                if is_break {
                    let jump = self.emit(Op::Jump(0), span);
                    if let Some(current) = self.f().loops.last_mut() {
                        current.breaks.push(jump);
                    }
                } else {
                    self.emit(Op::JumpBack(start), span);
                }
                return Ok(wanted);
            }
        }
        Ok(true)
    }

    fn values(&mut self, exprs: &[Expr]) -> Compile<()> {
        exprs.iter().try_for_each(|e| self.expr(e, Use::Value))
    }

    fn loop_body(
        &mut self,
        start: u32,
        height: u32,
        span: Span,
        body: impl FnOnce(&mut Self) -> Compile<()>,
        exits: Vec<usize>,
    ) -> Compile<()> {
        self.f().loops.push(Loop {
            start,
            breaks: Vec::new(),
            height,
        });
        body(self)?;
        self.emit(Op::JumpBack(start), span);
        self.patch_all(exits);
        let finished = self.f().loops.pop();
        self.patch_all(finished.map(|l| l.breaks).unwrap_or_default());
        self.f().height = height;
        Ok(())
    }

    /// Compiles a condition, and returns the jumps taken when it is false.
    fn condition(&mut self, expr: &Expr) -> Compile<Vec<usize>> {
        match &expr.kind {
            ExprKind::And(left, right) => {
                let mut jumps = self.condition(left)?;
                jumps.extend(self.condition(right)?);
                Ok(jumps)
            }
            ExprKind::Binary(op, left, right) => {
                let jump = match op {
                    BinOp::Eq => Op::JumpIfNotEq(0),
                    BinOp::Ne => Op::JumpIfNotNe(0),
                    BinOp::Lt => Op::JumpIfNotLt(0),
                    BinOp::Le => Op::JumpIfNotLe(0),
                    BinOp::Gt => Op::JumpIfNotGt(0),
                    BinOp::Ge => Op::JumpIfNotGe(0),
                    _ => {
                        self.expr(expr, Use::Value)?;
                        return Ok(vec![self.emit(Op::JumpIfFalse(0), expr.span)]);
                    }
                };
                if let Some(test) = self.local_comparison(*op, left, right) {
                    self.emit(test, expr.span);
                    return Ok(vec![self.emit(Op::Jump(0), expr.span)]);
                }
                self.expr(left, Use::Value)?;
                self.expr(right, Use::Value)?;
                Ok(vec![self.emit(jump, expr.span)])
            }
            ExprKind::Not(operand) => {
                self.expr(operand, Use::Value)?;
                Ok(vec![self.emit(Op::JumpIfTrue(0), expr.span)])
            }
            _ => {
                self.expr(expr, Use::Value)?;
                Ok(vec![self.emit(Op::JumpIfFalse(0), expr.span)])
            }
        }
    }

    /// The slot of a variable that is used directly, and not through a cell.
    fn plain_local(&mut self, expr: &Expr) -> Option<u32> {
        let ExprKind::Ident(name) = &expr.kind else {
            return None;
        };
        let locals = &self.f().locals;
        let local = locals.iter().rev().find(|l| l.name == *name)?;
        (!local.is_cell).then_some(local.slot)
    }

    /// Comparing a local with another one or with a small number is so common,
    /// above all in loops, that it has its own instructions.
    fn local_comparison(&mut self, op: BinOp, left: &Expr, right: &Expr) -> Option<Op> {
        let order = match op {
            BinOp::Lt => Order::Less,
            BinOp::Le => Order::LessOrEqual,
            BinOp::Gt => Order::Greater,
            BinOp::Ge => Order::GreaterOrEqual,
            _ => return None,
        };
        let left = self.plain_local(left)? as u16;
        if let Some(right) = small_int(right) {
            return Some(Op::SkipIfInt { order, left, right });
        }
        let right = self.plain_local(right)?;
        Some(Op::SkipIfLocals { order, left, right })
    }

    fn field_name(&mut self, name: &Ident) -> (u8, Symbol) {
        let hint = self.globals.field_hints.get(&name.name);
        let hint = hint.copied().unwrap_or(0);
        (hint, self.symbols.intern(&name.name))
    }

    fn call(&mut self, callee: &Expr, args: &[Expr], usage: Use, span: Span) -> Compile<()> {
        if let ExprKind::Ident(name) = &callee.kind {
            match self.resolve(name) {
                Some(Place::Global(global)) => {
                    self.check_arity(name, &global, args.len(), span)?;
                }
                // `trim(text)` and `text |> trim` mean `text.trim()`.
                None if !args.is_empty() && self.globals.method_names.contains(name) => {
                    self.values(args)?;
                    let name = Ident {
                        name: name.clone(),
                        span: callee.span,
                    };
                    return self.invoke(&name, args.len() - 1, span);
                }
                _ => {}
            }
        }
        self.expr(callee, Use::Value)?;
        self.values(args)?;
        self.emit_call(args.len(), usage, span)
    }

    fn emit_call(&mut self, args: usize, usage: Use, span: Span) -> Compile<()> {
        self.check_arg_count(args, span)?;
        // The result of this function still has to be checked after the call.
        let op = if usage == Use::Tail && self.f().returns == TypeId::ANY {
            Op::TailCall(args as u32)
        } else {
            Op::Call(args as u32)
        };
        self.emit(op, span);
        Ok(())
    }

    fn invoke(&mut self, name: &Ident, args: usize, span: Span) -> Compile<()> {
        self.check_arg_count(args, span)?;
        let symbol = self.symbols.intern(&name.name);
        let op = Op::Invoke {
            args: args as u8,
            name: symbol,
        };
        self.emit(op, span);
        Ok(())
    }

    fn check_arg_count(&self, args: usize, span: Span) -> Compile<()> {
        if args > usize::from(u8::MAX) {
            return Err(self.error(span, "this call has too many arguments"));
        }
        Ok(())
    }

    fn check_arity(&self, name: &str, global: &Global, args: usize, span: Span) -> Compile<()> {
        let (required, params) = match &global.kind {
            GlobalKind::Function { required, params } => (*required, *params),
            GlobalKind::Type(info) if info.is_enum => {
                let error = self.error(span, format!("the enum `{name}` cannot be called"));
                return Err(error.with_hint("call one of its variants"));
            }
            GlobalKind::Type(info) => {
                if info.fields.is_empty() && info.siblings.is_some() {
                    let message = format!("`{name}` has no fields, so it is not called");
                    let error = self.error(span, message);
                    return Err(error.with_hint(format!("write `{name}` without parentheses")));
                }
                (info.fields.len(), info.fields.len())
            }
            _ => return Ok(()),
        };
        if (required..=params).contains(&args) {
            return Ok(());
        }
        Err(self.error(span, arity_message(name, required, params, args)))
    }

    /// Looks up `module.name`. Returns `None` if `receiver` is not a module.
    fn module_member(&mut self, receiver: &Expr, name: &Ident) -> Compile<Option<Global>> {
        let ExprKind::Ident(module_name) = &receiver.kind else {
            return Ok(None);
        };
        let Some(Place::Global(Global {
            kind: GlobalKind::Module(module),
            ..
        })) = self.resolve(module_name)
        else {
            return Ok(None);
        };
        self.find_in_module(module, module_name, name).map(Some)
    }

    fn find_in_module(&self, module: usize, module_name: &str, name: &Ident) -> Compile<Global> {
        let members = &self.globals.modules[module];
        match members.get(&name.name) {
            Some(global) if !matches!(global.kind, GlobalKind::Module(_)) => Ok(global.clone()),
            _ => {
                let message = format!("`{module_name}` has nothing called `{}`", name.name);
                let error = self.error(name.span, message);
                Err(match suggest(&name.name, members.keys().map(|n| &**n)) {
                    Some(better) => error.did_you_mean(better),
                    None => error,
                })
            }
        }
    }

    fn assign(
        &mut self,
        target: &Expr,
        op: Option<BinOp>,
        value: &Expr,
        span: Span,
    ) -> Compile<()> {
        match &target.kind {
            ExprKind::Ident(name) => {
                let step = match op {
                    Some(BinOp::Add) => small_int(value),
                    Some(BinOp::Sub) => small_int(value).and_then(i32::checked_neg),
                    _ => None,
                };
                if let (
                    Some(by),
                    Some(Place::Local {
                        slot,
                        is_cell: false,
                        mutable: true,
                        ty: TypeId::ANY | TypeId::INT | TypeId::FLOAT,
                    }),
                ) = (step, self.resolve(name))
                {
                    let slot = slot as u16;
                    self.emit(Op::IncLocal { slot, by }, span);
                    return Ok(());
                }
                if let (
                    Some(BinOp::Add),
                    Some(from),
                    Some(Place::Local {
                        slot,
                        is_cell: false,
                        mutable: true,
                        ty: TypeId::ANY,
                    }),
                ) = (op, self.plain_local(value), self.resolve(name))
                {
                    let quick = slot as u16;
                    self.emit(Op::QuickAdd { slot: quick, from }, span);
                    self.emit(Op::GetLocal(slot), target.span);
                    self.emit(Op::AddLocal(from), span);
                    self.emit(Op::SetLocal(slot), target.span);
                    return Ok(());
                }
                if op.is_some() {
                    self.load(name, target.span)?;
                }
                self.assigned_value(op, value, span)?;
                self.store(name, target.span)
            }
            ExprKind::Field(receiver, name) => {
                if self.module_member(receiver, name)?.is_some() {
                    let message = "the contents of a module cannot be changed from outside";
                    return Err(self.error(target.span, message));
                }
                let (hint, name) = self.field_name(name);
                self.expr(receiver, Use::Value)?;
                if op.is_some() {
                    self.emit(Op::Dup, target.span);
                    self.emit(Op::GetField { hint, name }, target.span);
                }
                self.assigned_value(op, value, span)?;
                self.emit(Op::SetField { hint, name }, target.span);
                Ok(())
            }
            ExprKind::Index(receiver, index) => {
                self.expr(receiver, Use::Value)?;
                self.expr(index, Use::Value)?;
                if op.is_some() {
                    self.emit(Op::Dup2, target.span);
                    self.emit(Op::GetIndex, target.span);
                }
                self.assigned_value(op, value, span)?;
                self.emit(Op::SetIndex, target.span);
                Ok(())
            }
            _ => Err(self.error(target.span, "this cannot be assigned to")),
        }
    }

    fn assigned_value(&mut self, op: Option<BinOp>, value: &Expr, span: Span) -> Compile<()> {
        self.expr(value, Use::Value)?;
        if let Some(op) = op {
            self.emit(binary_op(op), span);
        }
        Ok(())
    }

    fn try_expr(
        &mut self,
        body: &Block,
        name: Option<&Ident>,
        handler: &Block,
        usage: Use,
        span: Span,
    ) -> Compile<()> {
        let height = self.f().height;
        let start = self.here();
        self.f().try_depth += 1;
        self.block(body, usage)?;
        self.f().try_depth -= 1;
        let end = self.here();
        let to_end = self.emit(Op::Jump(0), span);
        let target = self.here();
        self.f().handlers.push(Handler {
            start,
            end,
            target,
            height,
        });
        self.f().height = height + 1;
        let scope = self.begin_scope();
        match name {
            Some(name) => self.bind(&name.name, false, name.span)?,
            None => {
                self.emit(Op::Pop, span);
            }
        }
        self.block(handler, usage)?;
        self.end_scope(scope);
        self.patch(to_end);
        Ok(())
    }

    // --- Pattern matching ---

    fn match_expr(&mut self, subject: &Expr, arms: &[Arm], usage: Use, span: Span) -> Compile<()> {
        let scope = self.begin_scope();
        let plain_local = match &subject.kind {
            ExprKind::Ident(name) => match self.resolve(name) {
                // A `var` could change while the arms are tried.
                Some(Place::Local {
                    slot,
                    is_cell: false,
                    mutable: false,
                    ..
                }) => Some(slot),
                _ => None,
            },
            _ => None,
        };
        let slot = match plain_local {
            Some(slot) => slot,
            None => {
                self.expr(subject, Use::Value)?;
                let slot = self.new_slots(1, span)?;
                self.emit(Op::SetLocal(slot), subject.span);
                slot
            }
        };

        let height = self.f().height;
        let mut ends = Vec::new();
        let mut exhaustive = false;
        for arm in arms {
            if exhaustive {
                let error = self.error(arm.pattern.span, "this arm can never be reached");
                return Err(error.with_hint("an arm before it matches everything"));
            }
            self.f().height = height;
            let scope = self.begin_scope();
            let mut failures = Vec::new();
            self.pattern(&arm.pattern, slot, false, &mut failures)?;
            if let Some(guard) = &arm.guard {
                failures.extend(self.condition(guard)?);
            }
            self.expr(&arm.body, usage)?;
            self.end_scope(scope);
            ends.push(self.emit(Op::Jump(0), arm.pattern.span));
            self.patch_all(failures);
            exhaustive = arm.guard.is_none() && arm.pattern.is_irrefutable();
        }
        if !exhaustive {
            self.check_variants_covered(arms, span)?;
            self.emit(Op::NoMatch(slot), subject.span);
        }
        self.patch_all(ends);
        self.end_scope(scope);
        Ok(())
    }

    /// When every arm names a variant of one enum, checks that none is missing.
    fn check_variants_covered(&mut self, arms: &[Arm], span: Span) -> Compile<()> {
        let mut siblings: Option<Rc<Vec<Name>>> = None;
        let mut covered: HashSet<Name> = HashSet::new();
        for arm in arms {
            let options = match &arm.pattern.kind {
                PatternKind::Or(options) => options.as_slice(),
                _ => std::slice::from_ref(&arm.pattern),
            };
            for option in options {
                let PatternKind::Variant(path, fields) = &option.kind else {
                    return Ok(());
                };
                let info = self.find_type(path)?;
                let Some(names) = &info.siblings else {
                    return Ok(());
                };
                if siblings.as_ref().is_some_and(|s| !Rc::ptr_eq(s, names)) {
                    return Ok(());
                }
                siblings = Some(names.clone());
                let all_values = fields.iter().flatten().all(|field| field.is_irrefutable());
                if arm.guard.is_none() && all_values {
                    covered.insert(info.name.clone());
                }
            }
        }
        let missing: Vec<String> = siblings
            .iter()
            .flat_map(|names| names.iter())
            .filter(|name| !covered.contains(*name))
            .map(|name| format!("`{name}`"))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let message = format!("this `match` does not cover {}", missing.join(", "));
        let error = self.error(span, message);
        Err(error.with_hint("add the missing arms, or a `_` arm for everything else"))
    }

    fn find_type(&mut self, path: &TypePath) -> Compile<Rc<TypeInfo>> {
        let name = &path.name;
        let global = match &path.module {
            Some(module) => match self.globals.lookup(self.module, &module.name) {
                Some(Global {
                    kind: GlobalKind::Module(index),
                    ..
                }) => Some(self.find_in_module(*index, &module.name, name)?),
                Some(_) => {
                    let message = format!("`{}` is not a module", module.name);
                    return Err(self.error(module.span, message));
                }
                None => return Err(self.undefined(&module.name, module.span)),
            },
            None => self.globals.lookup(self.module, &name.name).cloned(),
        };
        match global {
            Some(Global {
                kind: GlobalKind::Type(info),
                ..
            }) => Ok(info),
            Some(_) => {
                let error = self.error(name.span, format!("`{}` is not a type", name.name));
                Err(error.with_hint("capitalized names in patterns refer to types"))
            }
            None => Err(self.undefined(&name.name, name.span)),
        }
    }

    /// Emits code that tests the value in `slot` and binds variables. Jumps in
    /// `failures` are taken, with no extra values on the stack, if it does not
    /// match.
    fn pattern(
        &mut self,
        pattern: &Pattern,
        slot: u32,
        mutable: bool,
        failures: &mut Vec<usize>,
    ) -> Compile<()> {
        let span = pattern.span;
        let subject = slot as u16;
        match &pattern.kind {
            PatternKind::Wildcard => {}
            PatternKind::Bind(name) => {
                self.emit(Op::GetLocal(slot), span);
                self.bind(name, mutable, span)?;
            }
            PatternKind::Literal(literal) => {
                self.emit(Op::GetLocal(slot), span);
                self.expr(literal, Use::Value)?;
                failures.push(self.emit(Op::JumpIfNotEq(0), span));
            }
            PatternKind::Range {
                start,
                end,
                inclusive,
            } => {
                self.expr(start, Use::Value)?;
                self.expr(end, Use::Value)?;
                let test = Op::InRange {
                    slot: subject,
                    inclusive: *inclusive,
                };
                self.test(test, failures, span);
            }
            PatternKind::Variant(path, fields) => {
                let info = self.find_type(path)?;
                let test = Op::IsType {
                    slot: subject,
                    global: info.type_global,
                };
                self.test(test, failures, span);
                let Some(fields) = fields else {
                    return Ok(());
                };
                if fields.len() != info.fields.len() {
                    let message = format!(
                        "`{}` has {}, but this pattern lists {}",
                        info.name,
                        count(info.fields.len(), "field"),
                        fields.len()
                    );
                    return Err(self.error(span, message));
                }
                for (i, field) in fields.iter().enumerate() {
                    let load = Op::FieldAt {
                        slot: subject,
                        index: i as u32,
                    };
                    self.sub_pattern(field, load, mutable, failures)?;
                }
            }
            PatternKind::List {
                before,
                rest,
                after,
            } => {
                let test = Op::IsList {
                    slot: subject,
                    exact: rest.is_none(),
                    len: (before.len() + after.len()) as u32,
                };
                self.test(test, failures, span);
                for (i, item) in before.iter().enumerate() {
                    let load = Op::ItemAt {
                        slot: subject,
                        index: i as i32,
                    };
                    self.sub_pattern(item, load, mutable, failures)?;
                }
                if let Some(Some(name)) = rest {
                    let load = Op::RestAt {
                        slot: subject,
                        before: before.len() as u16,
                        after: after.len() as u16,
                    };
                    self.emit(load, name.span);
                    self.bind(&name.name, mutable, name.span)?;
                }
                for (i, item) in after.iter().enumerate() {
                    let load = Op::ItemAt {
                        slot: subject,
                        index: i as i32 - after.len() as i32,
                    };
                    self.sub_pattern(item, load, mutable, failures)?;
                }
            }
            PatternKind::Map(entries) => {
                for (key, value) in entries {
                    let name: Symbol = self.symbols.intern(key);
                    let slot = subject;
                    self.test(Op::HasKey { slot, name }, failures, span);
                    self.sub_pattern(value, Op::KeyAt { slot, name }, mutable, failures)?;
                }
            }
            PatternKind::Or(options) => {
                let mut matched = Vec::new();
                for (i, option) in options.iter().enumerate() {
                    let mut option_failures = Vec::new();
                    self.pattern(option, slot, mutable, &mut option_failures)?;
                    if i == options.len() - 1 {
                        failures.append(&mut option_failures);
                    } else {
                        matched.push(self.emit(Op::Jump(0), span));
                        self.patch_all(option_failures);
                    }
                }
                self.patch_all(matched);
            }
        }
        Ok(())
    }

    fn test(&mut self, op: Op, failures: &mut Vec<usize>, span: Span) {
        self.emit(op, span);
        failures.push(self.emit(Op::JumpIfFalse(0), span));
    }

    /// Matches a part of the subject, which `load` pushes.
    fn sub_pattern(
        &mut self,
        pattern: &Pattern,
        load: Op,
        mutable: bool,
        failures: &mut Vec<usize>,
    ) -> Compile<()> {
        if let PatternKind::Wildcard = pattern.kind {
            return Ok(());
        }
        self.emit(load, pattern.span);
        if let PatternKind::Bind(name) = &pattern.kind {
            return self.bind(name, mutable, pattern.span);
        }
        let slot = self.new_slots(1, pattern.span)?;
        self.emit(Op::SetLocal(slot), pattern.span);
        self.pattern(pattern, slot, mutable, failures)
    }
}

fn required_params(params: &[Param]) -> usize {
    params.iter().filter(|p| p.default.is_none()).count()
}

fn small_int(expr: &Expr) -> Option<i32> {
    match expr.kind {
        ExprKind::Int(n) => i32::try_from(n).ok(),
        _ => None,
    }
}

fn binary_op(op: BinOp) -> Op {
    match op {
        BinOp::Add => Op::Add,
        BinOp::Sub => Op::Sub,
        BinOp::Mul => Op::Mul,
        BinOp::Div => Op::Div,
        BinOp::FloorDiv => Op::FloorDiv,
        BinOp::Rem => Op::Rem,
        BinOp::Pow => Op::Pow,
        BinOp::Eq => Op::Eq,
        BinOp::Ne => Op::Ne,
        BinOp::Lt => Op::Lt,
        BinOp::Le => Op::Le,
        BinOp::Gt => Op::Gt,
        BinOp::Ge => Op::Ge,
        BinOp::In => Op::In,
        BinOp::NotIn => Op::NotIn,
    }
}

/// How an instruction changes the number of values on the stack.
fn stack_effect(op: Op) -> i32 {
    match op {
        Op::Const(_)
        | Op::Int(_)
        | Op::Nil
        | Op::Bool(_)
        | Op::Dup
        | Op::GetLocal(_)
        | Op::GetCell(_)
        | Op::GetCapture(_)
        | Op::GetCaptureCell(_)
        | Op::GetGlobal(_)
        | Op::FieldOfLocal { .. }
        | Op::Closure(_)
        | Op::IsType { .. }
        | Op::IsList { .. }
        | Op::HasKey { .. }
        | Op::FieldAt { .. }
        | Op::ItemAt { .. }
        | Op::KeyAt { .. }
        | Op::RestAt { .. } => 1,
        Op::Dup2 => 2,
        Op::Next { pair, .. } => 1 + i32::from(pair),
        Op::Pop
        | Op::SetLocal(_)
        | Op::NewCell(_)
        | Op::SetCell(_)
        | Op::SetCaptureCell(_)
        | Op::SetGlobal(_)
        | Op::Add
        | Op::Sub
        | Op::Mul
        | Op::Div
        | Op::FloorDiv
        | Op::Rem
        | Op::Pow
        | Op::Eq
        | Op::Ne
        | Op::Lt
        | Op::Le
        | Op::Gt
        | Op::Ge
        | Op::In
        | Op::NotIn
        | Op::JumpIfFalse(_)
        | Op::JumpIfTrue(_)
        | Op::And(_)
        | Op::Or(_)
        | Op::Return
        | Op::Throw
        | Op::GetIndex
        | Op::Range { .. }
        | Op::InRange { .. }
        | Op::Iterate(_)
        | Op::Assert
        | Op::AssertFail => -1,
        Op::JumpIfNotEq(_)
        | Op::JumpIfNotNe(_)
        | Op::JumpIfNotLt(_)
        | Op::JumpIfNotLe(_)
        | Op::JumpIfNotGt(_)
        | Op::JumpIfNotGe(_)
        | Op::SetField { .. }
        | Op::AssertCompare(_) => -2,
        Op::SetIndex => -3,
        Op::Call(n) | Op::TailCall(n) => -(n as i32),
        Op::Invoke { args, .. } => -i32::from(args),
        Op::List(n) | Op::Interpolate(n) => 1 - n as i32,
        Op::Map(n) => 1 - 2 * n as i32,
        Op::EmptyCell(_)
        | Op::AddInt(_)
        | Op::SubInt(_)
        | Op::IncLocal { .. }
        | Op::QuickAdd { .. }
        | Op::Neg
        | Op::Not
        | Op::Jump(_)
        | Op::JumpBack(_)
        | Op::JumpIfPassed { .. }
        | Op::Yield
        | Op::GetField { .. }
        | Op::IndexByLocal(_)
        | Op::AddLocal(_)
        | Op::SubLocal(_)
        | Op::MulLocal(_)
        | Op::SkipIfLocals { .. }
        | Op::SkipIfInt { .. }
        | Op::Type(_)
        | Op::CheckParam { .. }
        | Op::CheckValue { .. }
        | Op::CheckResult(_)
        | Op::NoMatch(_) => 0,
    }
}
