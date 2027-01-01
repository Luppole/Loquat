//! Translates typed code to Cranelift's intermediate representation.
//!
//! Every function returns whether it failed, and then its result. After each
//! call the caller looks at the first, and returns too if the call failed.
//! Code for errors is marked as cold, which keeps it away from the loops.

mod ranges;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    types, AbiParam, Block, BlockArg, InstBuilder, MemFlagsData, SigRef, Type, Value,
};
use cranelift_frontend::{FunctionBuilder, Variable};
use cranelift_module::{FuncId as ModuleFuncId, Linkage, Module};
use loquat::ast::BinOp;
use loquat::diagnostic::Span;
use loquat::ir::{Builtin, Expr, ExprKind, FuncId, Function, VarId, NEVER};
use loquat::machine::{Layout, Runtime};
use loquat::types::TypeId;

use crate::helpers::{self, Error, Helper};
use crate::{is_object, roots, Effects, Jit};

use ranges::{Copies, Proven};

/// The types of the machine values that hold a value of a program. An object is
/// its position on the heap and its address.
pub fn parts(layout: &Layout) -> Vec<Type> {
    match layout {
        Layout::Nil => vec![],
        Layout::Int => vec![types::I64],
        Layout::Float => vec![types::F64],
        Layout::Bool => vec![types::I8],
        Layout::List(_) | Layout::Struct(_) => vec![types::I64, types::I64],
    }
}

/// Results only have the position of an object.
pub fn result_type(layout: &Layout) -> Option<Type> {
    parts(layout).first().copied()
}

#[derive(Clone, Copy, Debug)]
enum Val {
    Nil,
    Scalar(Value),
    Object(Object),
}

#[derive(Clone, Copy, Debug)]
struct Object {
    id: Value,
    address: Value,
    /// The address of the first item and the length, where they can't change.
    items: Option<(Value, Value)>,
}

#[derive(Clone, Copy)]
enum Var {
    Nil,
    Scalar(Variable),
    Object {
        id: Variable,
        address: Variable,
        items: Option<(Variable, Variable)>,
    },
}

/// A function whose code is being written, which can be inside another one.
#[derive(Clone, Copy)]
struct Frame<'a> {
    id: FuncId,
    function: &'a Function,
    /// Where its variables start.
    base: usize,
    /// Where a function inside another one continues when it returns.
    exit: Option<Block>,
}

/// What stays the same during the loops around the current code.
#[derive(Clone, Default)]
struct Known {
    /// The address and the length of the items of lists.
    items: HashMap<Path, (Value, Value)>,
    /// Numbers in the fields of structs.
    fields: HashMap<Path, Value>,
    /// Where the addresses of all objects are.
    table: Option<Value>,
}

#[derive(Clone, Copy)]
struct Loop {
    next: Block,
    exit: Block,
}

/// An object that the same few steps always lead to, as long as the variables
/// stay the same. Variables are counted over all frames.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Path {
    Var(VarId),
    Index(Box<Path>, Index),
    Field(Box<Path>, usize),
}

/// What a loop reads again and again.
#[derive(Default)]
struct Paths {
    lists: Vec<Path>,
    fields: Vec<(Path, TypeId)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Index {
    Constant(i64),
    Var(VarId),
}

impl Path {
    /// `None` if the expression is something else. `find` says where a variable
    /// leads to, unless it changes.
    fn of(expr: &Expr, find: &dyn Fn(VarId) -> Option<Path>) -> Option<Path> {
        Some(match &expr.kind {
            ExprKind::Var(name) => find(*name)?,
            ExprKind::Field(object, field) => {
                Path::Field(Box::new(Path::of(object, find)?), *field)
            }
            ExprKind::Index(list, index) => {
                let index = match index.kind {
                    ExprKind::Int(n) => Index::Constant(n),
                    ExprKind::Var(name) => match find(name)? {
                        Path::Var(name) => Index::Var(name),
                        _ => return None,
                    },
                    _ => return None,
                };
                Path::Index(Box::new(Path::of(list, find)?), index)
            }
            _ => return None,
        })
    }

    /// Whether following it can fail.
    fn has_index(&self) -> bool {
        match self {
            Path::Var(_) => false,
            Path::Field(object, _) => object.has_index(),
            Path::Index(..) => true,
        }
    }
}

impl Jit {
    pub(crate) fn define(
        &mut self,
        runtime: &Runtime,
        id: FuncId,
        function: &Function,
        bodies: &HashMap<FuncId, Rc<Function>>,
    ) -> Result<(), String> {
        let compiled = self.functions[&id].clone();
        let mut context = self.module.make_context();
        context.func.signature = compiled.signature;
        let mut builder = std::mem::take(&mut self.builder);
        {
            let mut b = FunctionBuilder::new(&mut context.func, &mut builder);
            let entry = b.create_block();
            b.append_block_params_for_function_params(entry);
            b.switch_to_block(entry);
            b.seal_block(entry);
            let params = b.block_params(entry).to_vec();
            let fail = b.create_block();
            b.set_cold_block(fail);
            let (integer, float) = (AbiParam::new(types::I64), AbiParam::new(types::F64));
            let mut signature = self.module.make_signature();
            signature.params = vec![integer; 5];
            signature.returns = vec![integer];
            let helper = b.import_signature(signature);
            let mut signature = self.module.make_signature();
            signature.params = vec![float];
            signature.returns = vec![float];
            let unary = b.import_signature(signature.clone());
            signature.params.push(float);
            let binary = b.import_signature(signature);
            let mut generator = Generator {
                b,
                jit: self,
                runtime,
                frame: Frame {
                    id,
                    function,
                    base: 0,
                    exit: None,
                },
                callers: Vec::new(),
                bodies,
                inlined: 0,
                known: Known::default(),
                aliases: HashMap::new(),
                copies: Copies::default(),
                proven: Proven::default(),
                is_cold: false,
                effects: compiled.effects,
                context: params[0],
                vars: Vec::new(),
                fail,
                loops: Vec::new(),
                roots: HashMap::new(),
                roots_base: None,
                var_roots: HashMap::new(),
                helper,
                unary,
                binary,
            };
            generator.function(&params[1..]);
            let config = generator.jit.module.target_config();
            generator.b.finalize(config);
        }
        self.builder = builder;
        let defined = self.module.define_function(compiled.id, &mut context);
        defined.map_err(|e| format!("{e:?}"))
    }

    /// Makes a function that Rust can call: it takes its arguments from memory.
    pub(crate) fn define_entry(
        &mut self,
        runtime: &Runtime,
        id: FuncId,
    ) -> Result<ModuleFuncId, String> {
        let function = runtime.function(id).ok_or("the function is missing")?;
        let target = self.functions[&id].id;
        let mut signature = self.module.make_signature();
        signature.params = vec![AbiParam::new(types::I64); 3];
        signature.returns = vec![AbiParam::new(types::I8)];
        let mut context = self.module.make_context();
        context.func.signature = signature.clone();
        let target = self.module.declare_func_in_func(target, &mut context.func);
        let mut builder = std::mem::take(&mut self.builder);
        {
            let mut b = FunctionBuilder::new(&mut context.func, &mut builder);
            let entry = b.create_block();
            b.append_block_params_for_function_params(entry);
            b.switch_to_block(entry);
            b.seal_block(entry);
            let params = b.block_params(entry).to_vec();
            let flags = MemFlagsData::trusted();
            let mut args = vec![params[0]];
            for (i, &ty) in function.vars[..function.params].iter().enumerate() {
                let layout = runtime.layout(ty);
                let offset = i as i32 * 8;
                let Some(kind) = result_type(&layout) else {
                    continue;
                };
                let value = b.ins().load(kind, flags, params[1], offset);
                args.push(value);
                if is_object(&layout) {
                    let table = b.ins().load(types::I64, flags, params[0], helpers::TABLE);
                    let offset = b.ins().ishl_imm_s(value, 3);
                    let place = b.ins().iadd(table, offset);
                    args.push(b.ins().load(types::I64, flags, place, 0));
                }
            }
            let call = b.ins().call(target, &args);
            let results = b.inst_results(call).to_vec();
            if let Some(&result) = results.get(1) {
                let result = match b.func.dfg.value_type(result) {
                    types::I8 => b.ins().uextend(types::I64, result),
                    _ => result,
                };
                b.ins().store(flags, result, params[2], 0);
            }
            b.ins().return_(&results[..1]);
            b.finalize(self.module.target_config());
        }
        self.builder = builder;
        let entry = self
            .module
            .declare_function(&format!("entry#{id}"), Linkage::Local, &signature)
            .map_err(|e| e.to_string())?;
        let defined = self.module.define_function(entry, &mut context);
        defined.map_err(|e| format!("{e:?}"))?;
        Ok(entry)
    }
}

struct Generator<'a, 'b> {
    b: FunctionBuilder<'b>,
    jit: &'a mut Jit,
    runtime: &'a Runtime<'a>,
    frame: Frame<'a>,
    /// The calls that lead from the function to the one inside it.
    callers: Vec<(FuncId, Span)>,
    bodies: &'a HashMap<FuncId, Rc<Function>>,
    /// How many expressions of other functions are in this one.
    inlined: usize,
    known: Known,
    /// What the parameters of functions inside this one stand for.
    aliases: HashMap<VarId, Path>,
    copies: Copies,
    /// What was checked before the current loop.
    proven: Proven,
    /// Whether the code being written is unlikely to run.
    is_cold: bool,
    effects: Effects,
    context: Value,
    vars: Vec<Var>,
    /// Returns to the caller with an error.
    fail: Block,
    loops: Vec<Loop>,
    /// Where the garbage collector finds the object that an expression gives.
    roots: HashMap<*const Expr, i32>,
    var_roots: HashMap<VarId, i32>,
    roots_base: Option<Value>,
    helper: SigRef,
    unary: SigRef,
    binary: SigRef,
}

impl<'a> Generator<'a, '_> {
    // --- The function ---

    fn function(&mut self, params: &[Value]) {
        for &ty in &self.frame.function.vars {
            let var = self.declare(ty);
            self.vars.push(var);
        }
        let mut params = params.iter().copied();
        for var in 0..self.frame.function.params {
            let ty = self.frame.function.vars[var];
            let count = parts(&self.layout(ty)).len();
            let values: Vec<Value> = params.by_ref().take(count).collect();
            let value = self.unflatten(ty, &values);
            self.set_var(var as VarId, value);
        }
        let mut calls = false;
        crate::each_expr(&self.frame.function.body, &mut |expr| {
            calls |= matches!(expr.kind, ExprKind::Call(..));
        });
        if calls {
            let pointer = self.b.ins().get_stack_pointer(types::I64);
            let limit = self.load(types::I64, self.context, helpers::STACK_LIMIT);
            let too_deep = self.b.ins().icmp(IntCC::UnsignedLessThan, pointer, limit);
            self.fail_if(too_deep, Error::TooDeep, None, self.frame.function.span);
        }
        if self.effects.allocates {
            self.reserve_roots();
        }
        let value = self.expr(&self.frame.function.body);
        if self.frame.function.body.ty != NEVER {
            self.return_value(value);
        } else {
            self.b.ins().jump(self.fail, &[]);
        }
        // Whoever jumps here has given back its roots.
        self.b.switch_to_block(self.fail);
        let failed = self.b.ins().iconst(types::I8, 1);
        let result = result_type(&self.layout(self.frame.function.returns));
        let zero = result.map(|ty| self.zero(ty));
        let results: Vec<Value> = [failed].into_iter().chain(zero).collect();
        self.b.ins().return_(&results);
        self.b.seal_all_blocks();
    }

    /// Takes space for every object that this function can hold.
    fn reserve_roots(&mut self) {
        let mut count = 0;
        let mut next = || {
            count += 1;
            (count - 1) * 8
        };
        let (runtime, roots) = (self.runtime, &mut self.roots);
        for (var, &ty) in self.frame.function.vars.iter().enumerate() {
            if is_object(&runtime.layout(ty)) {
                self.var_roots.insert(var as VarId, next());
            }
        }
        let needs_root = roots::find(self.frame.function);
        crate::each_expr(&self.frame.function.body, &mut |expr| {
            if is_object(&runtime.layout(expr.ty)) && needs_root(expr) {
                roots.insert(std::ptr::from_ref(expr), next());
            }
        });
        if count == 0 {
            return;
        }
        let base = self.load(types::I64, self.context, helpers::ROOTS_TOP);
        let end = self.load(types::I64, self.context, helpers::ROOTS_END);
        let top = self.b.ins().iadd_imm_s(base, i64::from(count) * 8);
        let full = self.b.ins().icmp(IntCC::UnsignedGreaterThan, top, end);
        self.fail_if(full, Error::TooDeep, None, self.frame.function.span);
        let none = self.b.ins().iconst(types::I64, -1);
        for slot in 0..count {
            self.store(none, base, slot * 8);
        }
        self.store(top, self.context, helpers::ROOTS_TOP);
        self.roots_base = Some(base);
        for var in 0..self.frame.function.params {
            let value = self.get_var(var as VarId);
            self.root_var(var as VarId, value);
        }
    }

    fn return_value(&mut self, value: Val) {
        if let Some(exit) = self.frame.exit {
            let ty = self.frame.function.returns;
            let values = self.flatten_as(value, ty);
            return self.jump(exit, &values);
        }
        self.free_roots();
        let ok = self.b.ins().iconst(types::I8, 0);
        let mut results = vec![ok];
        match value {
            Val::Nil => {}
            Val::Scalar(value) => results.push(value),
            Val::Object(object) => results.push(object.id),
        }
        let result = result_type(&self.layout(self.frame.function.returns));
        if let (Some(ty), 1) = (result, results.len()) {
            results.push(self.zero(ty));
        }
        self.b.ins().return_(&results);
    }

    fn free_roots(&mut self) {
        if let Some(base) = self.roots_base {
            self.store(base, self.context, helpers::ROOTS_TOP);
        }
    }

    // --- Small things ---

    fn layout(&self, ty: TypeId) -> Layout {
        self.runtime.layout(ty)
    }

    fn zero(&mut self, ty: Type) -> Value {
        match ty {
            types::F64 => self.b.ins().f64const(0.0),
            _ => self.b.ins().iconst(ty, 0),
        }
    }

    fn int(&mut self, n: i64) -> Value {
        self.b.ins().iconst(types::I64, n)
    }

    fn load(&mut self, ty: Type, address: Value, offset: i32) -> Value {
        let flags = MemFlagsData::trusted();
        self.b.ins().load(ty, flags, address, offset)
    }

    fn store(&mut self, value: Value, address: Value, offset: i32) {
        let flags = MemFlagsData::trusted();
        self.b.ins().store(flags, value, address, offset);
    }

    fn block(&mut self) -> Block {
        let block = self.b.create_block();
        if self.is_cold {
            self.b.set_cold_block(block);
        }
        block
    }

    fn jump(&mut self, to: Block, args: &[Value]) {
        let args: Vec<BlockArg> = args.iter().map(|&v| v.into()).collect();
        self.b.ins().jump(to, &args);
    }

    fn branch(&mut self, condition: Value, then: Block, otherwise: Block) {
        self.b.ins().brif(condition, then, &[], otherwise, &[]);
    }

    /// Continues in a block that nothing leads to, after a jump away.
    fn unreachable(&mut self) {
        let block = self.block();
        self.b.switch_to_block(block);
    }

    /// The raw 64 bits of a value.
    fn raw(&mut self, value: Val) -> Value {
        match value {
            Val::Nil => self.int(0),
            Val::Object(object) => object.id,
            Val::Scalar(value) => match self.b.func.dfg.value_type(value) {
                types::F64 => self.b.ins().bitcast(types::I64, MemFlagsData::new(), value),
                types::I8 => self.b.ins().uextend(types::I64, value),
                _ => value,
            },
        }
    }

    fn unpack(&mut self, raw: Value, ty: TypeId) -> Val {
        match self.layout(ty) {
            Layout::Nil => Val::Nil,
            Layout::Int => Val::Scalar(raw),
            Layout::Float => {
                let value = self.b.ins().bitcast(types::F64, MemFlagsData::new(), raw);
                Val::Scalar(value)
            }
            Layout::Bool => Val::Scalar(self.b.ins().ireduce(types::I8, raw)),
            Layout::List(_) | Layout::Struct(_) => Val::Object(self.object(raw)),
        }
    }

    /// Looks up where an object is.
    fn object(&mut self, id: Value) -> Object {
        let table = match self.known.table {
            Some(table) => table,
            None => self.load(types::I64, self.context, helpers::TABLE),
        };
        let offset = self.b.ins().ishl_imm_s(id, 3);
        let place = self.b.ins().iadd(table, offset);
        let address = self.load(types::I64, place, 0);
        Object {
            id,
            address,
            items: None,
        }
    }

    fn flatten(&self, value: Val) -> Vec<Value> {
        match value {
            Val::Nil => vec![],
            Val::Scalar(value) => vec![value],
            Val::Object(object) => vec![object.id, object.address],
        }
    }

    /// Like `flatten`, but a missing value becomes zeros.
    fn flatten_as(&mut self, value: Val, ty: TypeId) -> Vec<Value> {
        let values = self.flatten(value);
        if values.len() == parts(&self.layout(ty)).len() {
            return values;
        }
        // Only if this code is never reached, or if nobody wants the value.
        let value = self.nothing(ty);
        self.flatten(value)
    }

    fn unflatten(&self, ty: TypeId, values: &[Value]) -> Val {
        match (values, self.layout(ty)) {
            (&[id, address], _) => Val::Object(Object {
                id,
                address,
                items: None,
            }),
            (&[value], _) => Val::Scalar(value),
            _ => Val::Nil,
        }
    }

    /// A value for code that is never reached.
    fn nothing(&mut self, ty: TypeId) -> Val {
        let values: Vec<Value> = parts(&self.layout(ty))
            .into_iter()
            .map(|ty| self.zero(ty))
            .collect();
        self.unflatten(ty, &values)
    }

    // --- Variables ---

    fn declare(&mut self, ty: TypeId) -> Var {
        match self.layout(ty) {
            Layout::Nil => Var::Nil,
            layout if is_object(&layout) => {
                let mut var = || self.b.declare_var(types::I64);
                let is_list = matches!(layout, Layout::List(_));
                Var::Object {
                    id: var(),
                    address: var(),
                    items: (is_list && !self.effects.resizes).then(|| (var(), var())),
                }
            }
            layout => Var::Scalar(self.b.declare_var(parts(&layout)[0])),
        }
    }

    fn set_var(&mut self, var: VarId, value: Val) {
        match (self.vars[self.frame.base + var as usize], value) {
            (Var::Scalar(var), Val::Scalar(value)) => self.b.def_var(var, value),
            (Var::Object { id, address, items }, Val::Object(object)) => {
                self.b.def_var(id, object.id);
                self.b.def_var(address, object.address);
                if let Some((data, len)) = items {
                    let found = self.items(object);
                    self.b.def_var(data, found.0);
                    self.b.def_var(len, found.1);
                }
            }
            _ => {}
        }
    }

    fn get_var(&mut self, var: VarId) -> Val {
        match self.vars[self.frame.base + var as usize] {
            Var::Nil => Val::Nil,
            Var::Scalar(var) => Val::Scalar(self.b.use_var(var)),
            Var::Object { id, address, items } => Val::Object(Object {
                id: self.b.use_var(id),
                address: self.b.use_var(address),
                items: items.map(|(data, len)| (self.b.use_var(data), self.b.use_var(len))),
            }),
        }
    }

    fn root_var(&mut self, var: VarId, value: Val) {
        let slot = self.var_roots.get(&var).copied();
        if let (Some(base), Some(slot), Val::Object(object)) = (self.roots_base, slot, value) {
            self.store(object.id, base, slot);
        }
    }

    /// Keeps an object alive while the expression around it needs it.
    fn root(&mut self, expr: &Expr, value: Val) -> Val {
        let slot = self.roots.get(&std::ptr::from_ref(expr)).copied();
        if let (Some(base), Some(slot), Val::Object(object)) = (self.roots_base, slot, value) {
            self.store(object.id, base, slot);
        }
        value
    }

    // --- Errors ---

    fn site(&mut self, span: Span) -> Value {
        self.jit.sites.push((self.frame.id, span));
        self.int(self.jit.sites.len() as i64 - 1)
    }

    fn fail_if(
        &mut self,
        condition: Value,
        error: Error,
        details: Option<(Value, Value)>,
        span: Span,
    ) {
        let (bad, good) = (self.block(), self.block());
        self.b.set_cold_block(bad);
        self.branch(condition, bad, good);
        self.b.switch_to_block(bad);
        self.raise(error, details, span);
        self.b.switch_to_block(good);
    }

    /// Ends the block.
    fn raise(&mut self, error: Error, details: Option<(Value, Value)>, span: Span) {
        let zero = self.int(0);
        let (a, b) = details.unwrap_or((zero, zero));
        let code = self.int(error as i64);
        self.help(helpers::raise, &[code, a, b], span);
        self.go_to_failure();
    }

    fn go_to_failure(&mut self) {
        for i in (0..self.callers.len()).rev() {
            self.jit.sites.push(self.callers[i]);
            let site = self.int(self.jit.sites.len() as i64 - 1);
            self.call_helper(helpers::unwound, &[], site);
        }
        self.free_roots();
        self.b.ins().jump(self.fail, &[]);
    }

    fn help(&mut self, helper: Helper, args: &[Value], span: Span) -> Value {
        let site = self.site(span);
        self.call_helper(helper, args, site)
    }

    fn call_helper(&mut self, helper: Helper, args: &[Value], site: Value) -> Value {
        let address = self.int(helper as usize as i64);
        let mut all = vec![self.context];
        all.extend(args);
        while all.len() < 4 {
            all.push(self.int(0));
        }
        all.push(site);
        let call = self.b.ins().call_indirect(self.helper, address, &all);
        self.b.inst_results(call)[0]
    }

    /// Calls a helper that can fail.
    fn try_help(&mut self, helper: Helper, args: &[Value], span: Span) -> Value {
        let result = self.help(helper, args, span);
        let failed = self.load(types::I64, self.context, helpers::FAILED);
        let (bad, good) = (self.block(), self.block());
        self.b.set_cold_block(bad);
        self.branch(failed, bad, good);
        self.b.switch_to_block(bad);
        self.go_to_failure();
        self.b.switch_to_block(good);
        result
    }

    // --- Expressions ---

    fn scalar(&mut self, expr: &'a Expr) -> Value {
        match self.expr(expr) {
            Val::Scalar(value) => value,
            Val::Object(object) => object.id,
            Val::Nil => self.int(0),
        }
    }

    fn reference(&mut self, expr: &'a Expr) -> Object {
        match self.expr(expr) {
            Val::Object(object) => object,
            _ => {
                let zero = self.int(0);
                Object {
                    id: zero,
                    address: zero,
                    items: None,
                }
            }
        }
    }

    fn expr(&mut self, expr: &'a Expr) -> Val {
        let value = self.expr_kind(expr);
        self.root(expr, value)
    }

    fn expr_kind(&mut self, expr: &'a Expr) -> Val {
        let span = expr.span;
        match &expr.kind {
            ExprKind::Nil => Val::Nil,
            ExprKind::Bool(b) => Val::Scalar(self.b.ins().iconst(types::I8, i64::from(*b))),
            ExprKind::Int(n) => Val::Scalar(self.int(*n)),
            ExprKind::Float(n) => Val::Scalar(self.b.ins().f64const(*n)),
            ExprKind::Var(var) => self.get_var(*var),
            ExprKind::ToFloat(inner) => {
                let n = self.scalar(inner);
                Val::Scalar(self.b.ins().fcvt_from_sint(types::F64, n))
            }
            ExprKind::Neg(inner) => {
                let n = self.scalar(inner);
                if inner.ty == TypeId::FLOAT {
                    return Val::Scalar(self.b.ins().fneg(n));
                }
                let zero = self.int(0);
                let (result, overflow) = self.b.ins().ssub_overflow(zero, n);
                self.fail_if(overflow, Error::Overflow, None, span);
                Val::Scalar(result)
            }
            ExprKind::Not(inner) => {
                let b = self.scalar(inner);
                Val::Scalar(self.b.ins().bxor_imm_s(b, 1))
            }
            ExprKind::And(..) | ExprKind::Or(..) => {
                let (yes, no, done) = (self.block(), self.block(), self.block());
                let result = self.b.append_block_param(done, types::I8);
                self.condition(expr, yes, no);
                for (block, value) in [(yes, 1), (no, 0)] {
                    self.b.switch_to_block(block);
                    let value = self.b.ins().iconst(types::I8, value);
                    self.jump(done, &[value]);
                }
                self.b.switch_to_block(done);
                Val::Scalar(result)
            }
            ExprKind::Binary(op, left, right) => {
                if let Some(power) = self.simple_power(*op, left, right, span) {
                    return Val::Scalar(power);
                }
                if let Some(result) = self.proven_result(expr) {
                    return Val::Scalar(result);
                }
                let (a, b) = (self.scalar(left), self.scalar(right));
                if self.is_proven(expr) {
                    return Val::Scalar(match op {
                        BinOp::Add => self.b.ins().iadd(a, b),
                        BinOp::Sub => self.b.ins().isub(a, b),
                        BinOp::Mul => self.b.ins().imul(a, b),
                        _ => unreachable!("only these are ever proven"),
                    });
                }
                let divisor = match right.kind {
                    ExprKind::Int(n) => Some(n),
                    _ => None,
                };
                Val::Scalar(self.binary(*op, left.ty, a, b, divisor, span))
            }
            ExprKind::Call(id, args) => self.call(*id, args, expr),
            ExprKind::Builtin(builtin, args) => self.builtin(*builtin, args, expr),
            ExprKind::List(items) => self.list(items, expr),
            ExprKind::EmptyFor(var) => {
                let ty = self.frame.function.vars[*var as usize];
                self.new_list(ty, 0, span)
            }
            ExprKind::Index(list, index) => {
                let place = match self.hoisted_items(list, index) {
                    Some(_) if self.is_proven(expr) => self.proven_place(expr, index, expr.ty),
                    Some(items) => {
                        self.fail_if_missing(list, items, &[index]);
                        let index = self.scalar(index);
                        self.hoisted_place(list, items, index, expr.ty, span)
                    }
                    None => {
                        let list = self.reference(list);
                        let index = self.scalar(index);
                        self.place(list, index, expr.ty, span)
                    }
                };
                self.read(place, expr.ty)
            }
            ExprKind::New(fields) => {
                let values: Vec<Val> = fields.iter().map(|field| self.expr(field)).collect();
                let ty = self.int(i64::from(expr.ty.0));
                let id = self.help(helpers::new_struct, &[ty], span);
                let object = self.object(id);
                for (i, (value, field)) in values.into_iter().zip(fields).enumerate() {
                    self.write_field(object, i, value, field.ty, span);
                }
                Val::Object(object)
            }
            ExprKind::Field(object, field) => {
                if !self.known.fields.is_empty() {
                    let path = Path::of(expr, &|var| self.find(var));
                    if let Some(&value) = path.and_then(|path| self.known.fields.get(&path)) {
                        return Val::Scalar(value);
                    }
                }
                let object = self.reference(object);
                self.read_field(object, *field, expr.ty, span)
            }
            ExprKind::Block(parts) => {
                let mut last = Val::Nil;
                for part in parts {
                    last = self.expr(part);
                }
                match expr.ty {
                    TypeId::NIL | NEVER => Val::Nil,
                    _ => last,
                }
            }
            ExprKind::If(..) if self.is_proven(expr) => Val::Nil,
            ExprKind::If(condition, then, otherwise) => {
                self.if_expr(expr, condition, then, otherwise.as_deref())
            }
            ExprKind::Set(var, value) => {
                let value = self.expr(value);
                self.set_var(*var, value);
                self.root_var(*var, value);
                Val::Nil
            }
            ExprKind::SetIndex {
                list,
                index,
                op,
                value,
            } => {
                self.set_index(expr, list, index, *op, value);
                Val::Nil
            }
            ExprKind::SetField {
                object,
                field,
                op,
                value,
            } => {
                let of = self.reference(object);
                let ty = self.field_type(object.ty, *field);
                let value = match op {
                    Some(op) => {
                        let Val::Scalar(old) = self.read_field(of, *field, ty, span) else {
                            unreachable!("only numbers have operators here");
                        };
                        let change = self.scalar(value);
                        Val::Scalar(self.binary(*op, ty, old, change, None, span))
                    }
                    None => self.expr(value),
                };
                self.write_field(of, *field, value, ty, span);
                Val::Nil
            }
            ExprKind::While(condition, body) => {
                let (start, again, exit) = (self.block(), self.block(), self.block());
                let before = self.hoist(&[condition, body], &[]);
                // Testing at the end saves a jump in every round.
                self.condition(condition, start, exit);
                self.b.switch_to_block(start);
                self.loop_body(body, again, exit);
                self.b.switch_to_block(again);
                self.condition(condition, start, exit);
                self.b.switch_to_block(exit);
                self.known = before;
                Val::Nil
            }
            ExprKind::ForRange {
                var,
                start,
                end,
                inclusive,
                step,
                body,
            } => {
                let start_value = self.scalar(start);
                let mut end_value = self.scalar(end);
                if *inclusive {
                    let one = self.int(1);
                    let (after, overflow) = self.b.ins().sadd_overflow(end_value, one);
                    self.fail_if(overflow, Error::Overflow, None, end.span);
                    end_value = after;
                }
                let counts_up = match step.as_deref().map(|step| &step.kind) {
                    None => true,
                    Some(ExprKind::Int(step)) => *step > 0,
                    _ => false,
                };
                let step = step.as_deref().map(|step| {
                    let value = self.scalar(step);
                    let zero = self.b.ins().icmp_imm_s(IntCC::Equal, value, 0);
                    self.fail_if(zero, Error::DivisionByZero, None, step.span);
                    self.b.ins().iabs(value)
                });
                self.for_range(*var, start_value, end_value, step, counts_up, body);
                Val::Nil
            }
            ExprKind::ForList {
                index,
                item,
                list,
                body,
            } => {
                self.for_list(*index, *item, list, body);
                Val::Nil
            }
            ExprKind::Return(value) => {
                let value = value.as_deref().map_or(Val::Nil, |value| self.expr(value));
                self.return_value(value);
                self.unreachable();
                Val::Nil
            }
            ExprKind::Break | ExprKind::Continue => {
                if let Some(current) = self.loops.last() {
                    let to = match expr.kind {
                        ExprKind::Break => current.exit,
                        _ => current.next,
                    };
                    self.b.ins().jump(to, &[]);
                    self.unreachable();
                }
                Val::Nil
            }
            ExprKind::Fail(message) => {
                self.jit.messages.push(Rc::clone(message));
                let index = self.int(self.jit.messages.len() as i64 - 1);
                let zero = self.int(0);
                self.raise(Error::Message, Some((index, zero)), span);
                self.unreachable();
                Val::Nil
            }
        }
    }

    /// Jumps to one of two blocks.
    fn condition(&mut self, expr: &'a Expr, yes: Block, no: Block) {
        match &expr.kind {
            ExprKind::And(left, right) => {
                let more = self.block();
                self.condition(left, more, no);
                self.b.switch_to_block(more);
                self.condition(right, yes, no);
            }
            ExprKind::Or(left, right) => {
                let more = self.block();
                self.condition(left, yes, more);
                self.b.switch_to_block(more);
                self.condition(right, yes, no);
            }
            ExprKind::Not(inner) => self.condition(inner, no, yes),
            ExprKind::Bool(b) => {
                let to = if *b { yes } else { no };
                self.b.ins().jump(to, &[]);
            }
            _ => {
                let value = self.scalar(expr);
                self.branch(value, yes, no);
            }
        }
    }

    fn if_expr(
        &mut self,
        expr: &'a Expr,
        condition: &'a Expr,
        then: &'a Expr,
        otherwise: Option<&'a Expr>,
    ) -> Val {
        let (yes, no, done) = (self.block(), self.block(), self.block());
        let results: Vec<Value> = parts(&self.layout(expr.ty))
            .into_iter()
            .map(|ty| self.b.append_block_param(done, ty))
            .collect();
        self.condition(condition, yes, no);
        let is_guard = then.ty == NEVER && ranges::is_guard(then, self.copies.current != 0);
        for (block, body) in [(yes, Some(then)), (no, otherwise)] {
            self.b.switch_to_block(block);
            let was_cold = self.is_cold;
            if is_guard && block == yes {
                self.b.set_cold_block(block);
                self.is_cold = true;
            }
            let value = body.map_or(Val::Nil, |body| self.expr(body));
            self.is_cold = was_cold;
            let values = self.flatten_as(value, expr.ty);
            self.jump(done, &values);
        }
        self.b.switch_to_block(done);
        self.unflatten(expr.ty, &results)
    }

    // --- Loops ---

    fn loop_body(&mut self, body: &'a Expr, next: Block, exit: Block) {
        self.loops.push(Loop { next, exit });
        self.expr(body);
        self.loops.pop();
        self.b.ins().jump(next, &[]);
    }

    fn for_range(
        &mut self,
        var: VarId,
        start: Value,
        end: Value,
        step: Option<Value>,
        counts_up: bool,
        body: &'a Expr,
    ) {
        let (top, exit) = (self.block(), self.block());
        self.set_var(var, Val::Scalar(start));
        let before = self.hoist(&[body], &[var]);
        let runs = self.b.ins().icmp(IntCC::SignedLessThan, start, end);
        self.branch(runs, top, exit);
        self.b.switch_to_block(top);
        let proof = if counts_up {
            self.prove(body, var, start, end)
        } else {
            None
        };
        if let Some((all, proven)) = proof {
            let (unchecked, checked) = (self.block(), self.block());
            self.branch(all, unchecked, checked);
            self.b.switch_to_block(unchecked);
            let outer = std::mem::replace(&mut self.proven, proven);
            self.rounds(var, end, step, body, exit);
            self.proven = outer;
            self.b.switch_to_block(checked);
        }
        self.rounds(var, end, step, body, exit);
        self.b.switch_to_block(exit);
        self.known = before;
    }

    /// The rounds of a loop that has at least one.
    fn rounds(&mut self, var: VarId, end: Value, step: Option<Value>, body: &'a Expr, exit: Block) {
        let (top, next) = (self.block(), self.block());
        self.b.ins().jump(top, &[]);
        self.b.switch_to_block(top);
        self.loop_body(body, next, exit);
        self.b.switch_to_block(next);
        let Val::Scalar(now) = self.get_var(var) else {
            unreachable!("a loop over a range counts with ints");
        };
        let after = match step {
            // This cannot overflow, because `now` is less than `end`.
            None => self.b.ins().iadd_imm_s(now, 1),
            Some(step) => {
                let (after, overflow) = self.b.ins().sadd_overflow(now, step);
                let fits = self.block();
                self.branch(overflow, exit, fits);
                self.b.switch_to_block(fits);
                after
            }
        };
        self.set_var(var, Val::Scalar(after));
        let runs = self.b.ins().icmp(IntCC::SignedLessThan, after, end);
        self.branch(runs, top, exit);
    }

    /// If the list can change during the loop, its length is read every time.
    fn for_list(&mut self, index: VarId, item: VarId, list: &'a Expr, body: &'a Expr) {
        let mut object = self.reference(list);
        if !self.changes(&[body]).1.resizes {
            object.items = Some(self.items(object));
        }
        let before = self.hoist(&[body], &[index, item]);
        let (top, run, next, exit) = (self.block(), self.block(), self.block(), self.block());
        let zero = self.int(0);
        self.set_var(index, Val::Scalar(zero));
        self.b.ins().jump(top, &[]);
        self.b.switch_to_block(top);
        let Val::Scalar(now) = self.get_var(index) else {
            unreachable!("lists are counted with ints");
        };
        let (data, len) = self.items(object);
        let runs = self.b.ins().icmp(IntCC::SignedLessThan, now, len);
        self.branch(runs, run, exit);
        self.b.switch_to_block(run);
        let ty = self.frame.function.vars[item as usize];
        let place = self.item_place(data, now, ty);
        let value = self.read(place, ty);
        self.set_var(item, value);
        self.root_var(item, value);
        self.loop_body(body, next, exit);
        self.b.switch_to_block(next);
        let after = self.b.ins().iadd_imm_s(now, 1);
        self.set_var(index, Val::Scalar(after));
        self.b.ins().jump(top, &[]);
        self.b.switch_to_block(exit);
        self.known = before;
    }

    // --- Lists that stay the same during a loop ---

    /// The variables that code sets, and what else it does.
    fn changes(&self, code: &[&'a Expr]) -> (HashSet<VarId>, Effects) {
        let mut vars = HashSet::new();
        let mut effects = Effects::default();
        for part in code {
            crate::each_expr(part, &mut |expr| {
                match expr.kind {
                    ExprKind::Set(var, _) | ExprKind::ForRange { var, .. } => {
                        vars.insert(var);
                    }
                    ExprKind::ForList { index, item, .. } => vars.extend([index, item]),
                    _ => {}
                }
                effects.add(self.jit.effects_of(expr));
            });
        }
        (vars, effects)
    }

    /// Finds the items of lists before a loop that reads them again and again,
    /// as in `rows[i][j]` in a loop over `j`. Nothing can fail here: if there is
    /// no such list, its length is noted as 0, and the loop finds the error when
    /// it gets there. Gives what was known before.
    fn hoist(&mut self, code: &[&'a Expr], set: &[VarId]) -> Known {
        let before = self.known.clone();
        let (mut vars, effects) = self.changes(code);
        if effects.allocates {
            self.known.table = None;
        } else if self.known.table.is_none() {
            let table = self.load(types::I64, self.context, helpers::TABLE);
            self.known.table = Some(table);
        }
        if effects.resizes || effects.replaces {
            return before;
        }
        vars.extend(set);
        let mut paths = Paths::default();
        let find = |var| (!vars.contains(&var)).then(|| self.find(var)).flatten();
        for part in code {
            self.paths(part, &find, self.callers.len(), &mut paths);
        }
        if !effects.sets_fields {
            for (path, ty) in paths.fields {
                let Path::Field(object, field) = &path else {
                    continue;
                };
                // Without an index on the way, the object is always there.
                if path.has_index() || self.known.fields.contains_key(&path) {
                    continue;
                }
                let missing = self.fail;
                let object = self.follow(object, missing);
                let Val::Scalar(value) = self.read_field(object, *field, ty, Span::default())
                else {
                    unreachable!("only numbers are noted");
                };
                self.known.fields.insert(path, value);
            }
        }
        for path in paths.lists {
            if self.known.items.contains_key(&path) {
                continue;
            }
            let done = self.block();
            let data = self.b.append_block_param(done, types::I64);
            let len = self.b.append_block_param(done, types::I64);
            let missing = self.block();
            let list = self.follow(&path, missing);
            let found = self.items(list);
            self.jump(done, &[found.0, found.1]);
            self.b.switch_to_block(missing);
            let zero = self.int(0);
            self.jump(done, &[zero, zero]);
            self.b.switch_to_block(done);
            self.known.items.insert(path, (data, len));
        }
        before
    }

    /// Where a variable of the current function leads to.
    fn find(&self, var: VarId) -> Option<Path> {
        let var = self.frame.base as VarId + var;
        Some(self.aliases.get(&var).cloned().unwrap_or(Path::Var(var)))
    }

    /// Collects the lists and the numbers in structs that code reads, also in
    /// the small functions that will be copied into it.
    fn paths(
        &self,
        code: &'a Expr,
        find: &dyn Fn(VarId) -> Option<Path>,
        depth: usize,
        paths: &mut Paths,
    ) {
        crate::each_expr(code, &mut |expr| match &expr.kind {
            ExprKind::Index(list, _) | ExprKind::SetIndex { list, .. } => {
                paths.lists.extend(Path::of(list, find));
            }
            ExprKind::Field(..) if [TypeId::INT, TypeId::FLOAT].contains(&expr.ty) => {
                paths
                    .fields
                    .extend(Path::of(expr, find).map(|path| (path, expr.ty)));
            }
            ExprKind::Call(id, args) => {
                let Some(function) = self.small(*id, depth) else {
                    return;
                };
                let changing = self.changes(&[&function.body]).0;
                let args: Vec<_> = args.iter().map(|arg| Path::of(arg, find)).collect();
                let find = |var: VarId| match args.get(var as usize) {
                    Some(path) if !changing.contains(&var) => path.clone(),
                    _ => None,
                };
                self.paths(&function.body, &find, depth + 1, paths);
            }
            _ => {}
        });
    }

    /// Finds an object, or jumps to `missing`.
    fn follow(&mut self, path: &Path, missing: Block) -> Object {
        let id = match path {
            Path::Var(var) => {
                let frame = self.frame.base;
                self.frame.base = 0;
                let value = self.get_var(*var);
                self.frame.base = frame;
                let Val::Object(object) = value else {
                    unreachable!("paths start at objects");
                };
                return object;
            }
            Path::Field(object, field) => {
                let object = self.follow(object, missing);
                self.load(types::I64, object.address, self.field_offset(*field))
            }
            Path::Index(list, index) => {
                let (data, len) = match self.known.items.get(&**list) {
                    Some(&items) => items,
                    None => {
                        let list = self.follow(list, missing);
                        self.items(list)
                    }
                };
                let index = match *index {
                    Index::Constant(n) => self.int(n),
                    Index::Var(var) => match self.vars[var as usize] {
                        Var::Scalar(var) => self.b.use_var(var),
                        _ => unreachable!("indexes are ints"),
                    },
                };
                let inside = self.b.ins().icmp(IntCC::UnsignedLessThan, index, len);
                let found = self.block();
                self.branch(inside, found, missing);
                self.b.switch_to_block(found);
                let offset = self.b.ins().ishl_imm_s(index, 4);
                let place = self.b.ins().iadd(data, offset);
                self.load(types::I64, place, self.jit.offsets.payload)
            }
        };
        self.object(id)
    }

    /// The items of a list, if they were found before the loop. The index is
    /// worked out first then, so it must not do anything that shows.
    fn hoisted_items(&self, list: &Expr, index: &Expr) -> Option<(Value, Value)> {
        if self.known.items.is_empty() || roots::allocates(index) {
            return None;
        }
        let path = Path::of(list, &|var| self.find(var))?;
        self.known.items.get(&path).copied()
    }

    /// Reports that there is no such list before `next` can do anything else.
    fn fail_if_missing(&mut self, list: &'a Expr, items: (Value, Value), next: &[&Expr]) {
        let is_silent = |expr: &&Expr| {
            use ExprKind::{Bool, Float, Int, Var};
            matches!(expr.kind, Var(_) | Int(_) | Float(_) | Bool(_))
        };
        let mut can_miss = false;
        crate::each_expr(list, &mut |expr| {
            can_miss |= matches!(expr.kind, ExprKind::Index(..));
        });
        if !can_miss || next.iter().all(is_silent) {
            return;
        }
        let was_cold = std::mem::replace(&mut self.is_cold, true);
        let missing = self.block();
        self.is_cold = was_cold;
        let go_on = self.block();
        self.branch(items.1, go_on, missing);
        self.b.switch_to_block(missing);
        self.is_cold = true;
        // The list can also be empty, and then this finds it.
        self.reference(list);
        self.is_cold = was_cold;
        self.jump(go_on, &[]);
        self.b.switch_to_block(go_on);
    }

    fn hoisted_place(
        &mut self,
        list: &'a Expr,
        (data, len): (Value, Value),
        index: Value,
        ty: TypeId,
        span: Span,
    ) -> Value {
        let (slow, done) = (self.block(), self.block());
        self.b.set_cold_block(slow);
        let place = self.b.append_block_param(done, types::I64);
        let fast = self.block();
        let inside = self.b.ins().icmp(IntCC::UnsignedLessThan, index, len);
        self.branch(inside, fast, slow);
        self.b.switch_to_block(slow);
        let was_cold = std::mem::replace(&mut self.is_cold, true);
        let list = self.reference(list);
        let found = self.place(list, index, ty, span);
        self.is_cold = was_cold;
        self.jump(done, &[found]);
        self.b.switch_to_block(fast);
        let found = self.item_place(data, index, ty);
        self.jump(done, &[found]);
        self.b.switch_to_block(done);
        place
    }

    // --- Arithmetic ---

    /// Small constant powers become multiplications.
    fn simple_power(
        &mut self,
        op: BinOp,
        left: &'a Expr,
        right: &Expr,
        span: Span,
    ) -> Option<Value> {
        let squares = match right.kind {
            ExprKind::Int(2) => true,
            ExprKind::Float(n) => n == 2.0,
            _ => false,
        };
        if op != BinOp::Pow || !squares {
            return None;
        }
        let value = self.scalar(left);
        Some(self.binary(BinOp::Mul, left.ty, value, value, None, span))
    }

    /// `constant` is the right operand if it is known.
    fn binary(
        &mut self,
        op: BinOp,
        ty: TypeId,
        a: Value,
        b: Value,
        constant: Option<i64>,
        span: Span,
    ) -> Value {
        if ty == TypeId::FLOAT {
            return self.float_binary(op, a, b);
        }
        let compare = match op {
            BinOp::Eq => Some(IntCC::Equal),
            BinOp::Ne => Some(IntCC::NotEqual),
            BinOp::Lt => Some(IntCC::SignedLessThan),
            BinOp::Le => Some(IntCC::SignedLessThanOrEqual),
            BinOp::Gt => Some(IntCC::SignedGreaterThan),
            BinOp::Ge => Some(IntCC::SignedGreaterThanOrEqual),
            _ => None,
        };
        if let Some(compare) = compare {
            return self.b.ins().icmp(compare, a, b);
        }
        let (result, overflow) = match op {
            BinOp::Add => self.b.ins().sadd_overflow(a, b),
            BinOp::Sub => self.b.ins().ssub_overflow(a, b),
            BinOp::Mul => self.b.ins().smul_overflow(a, b),
            BinOp::Div => {
                let zero = self.b.ins().icmp_imm_s(IntCC::Equal, b, 0);
                self.fail_if(zero, Error::DivisionByZero, None, span);
                let a = self.b.ins().fcvt_from_sint(types::F64, a);
                let b = self.b.ins().fcvt_from_sint(types::F64, b);
                return self.b.ins().fdiv(a, b);
            }
            BinOp::FloorDiv | BinOp::Rem => {
                return self.divide(op == BinOp::Rem, a, b, constant, span);
            }
            _ => return self.try_help(helpers::power, &[a, b], span),
        };
        self.fail_if(overflow, Error::Overflow, None, span);
        result
    }

    /// Division that rounds down, or its remainder.
    fn divide(
        &mut self,
        remainder: bool,
        a: Value,
        b: Value,
        constant: Option<i64>,
        span: Span,
    ) -> Value {
        if let Some(n) = constant.filter(|&n| n > 0 && n & (n - 1) == 0) {
            return match remainder {
                true => self.b.ins().band_imm_s(a, n - 1),
                false => self.b.ins().sshr_imm_s(a, i64::from(n.trailing_zeros())),
            };
        }
        let done = self.block();
        let result = self.b.append_block_param(done, types::I64);
        if constant.is_none_or(|n| n == 0 || n == -1) {
            let zero = self.b.ins().icmp_imm_s(IntCC::Equal, b, 0);
            self.fail_if(zero, Error::DivisionByZero, None, span);
            // The processor cannot divide the smallest int by -1.
            let (negate, usual) = (self.block(), self.block());
            self.b.set_cold_block(negate);
            let special = self.b.ins().icmp_imm_s(IntCC::Equal, b, -1);
            self.branch(special, negate, usual);
            self.b.switch_to_block(negate);
            let zero = self.int(0);
            let value = match remainder {
                true => zero,
                false => {
                    let (value, overflow) = self.b.ins().ssub_overflow(zero, a);
                    self.fail_if(overflow, Error::Overflow, None, span);
                    value
                }
            };
            self.jump(done, &[value]);
            self.b.switch_to_block(usual);
        }
        let quotient = self.b.ins().sdiv(a, b);
        let product = self.b.ins().imul(quotient, b);
        let rest = self.b.ins().isub(a, product);
        // Correct the result if it was rounded up.
        let wrong = match constant {
            Some(n) if n > 0 => self.b.ins().icmp_imm_s(IntCC::SignedLessThan, rest, 0),
            _ => {
                let inexact = self.b.ins().icmp_imm_s(IntCC::NotEqual, rest, 0);
                let signs = self.b.ins().bxor(rest, b);
                let differ = self.b.ins().icmp_imm_s(IntCC::SignedLessThan, signs, 0);
                self.b.ins().band(inexact, differ)
            }
        };
        let value = match remainder {
            true => {
                let corrected = self.b.ins().iadd(rest, b);
                self.b.ins().select(wrong, corrected, rest)
            }
            false => {
                let wrong = self.b.ins().uextend(types::I64, wrong);
                self.b.ins().isub(quotient, wrong)
            }
        };
        self.jump(done, &[value]);
        self.b.switch_to_block(done);
        result
    }

    fn float_binary(&mut self, op: BinOp, a: Value, b: Value) -> Value {
        let compare = match op {
            BinOp::Add => return self.b.ins().fadd(a, b),
            BinOp::Sub => return self.b.ins().fsub(a, b),
            BinOp::Mul => return self.b.ins().fmul(a, b),
            BinOp::Div => return self.b.ins().fdiv(a, b),
            BinOp::FloorDiv => {
                let quotient = self.b.ins().fdiv(a, b);
                return self.b.ins().floor(quotient);
            }
            BinOp::Rem => return self.math2(helpers::rem, a, b),
            BinOp::Pow => return self.math2(helpers::pow, a, b),
            BinOp::Eq => FloatCC::Equal,
            BinOp::Ne => FloatCC::NotEqual,
            BinOp::Lt => FloatCC::LessThan,
            BinOp::Le => FloatCC::LessThanOrEqual,
            BinOp::Gt => FloatCC::GreaterThan,
            _ => FloatCC::GreaterThanOrEqual,
        };
        self.b.ins().fcmp(compare, a, b)
    }

    fn math(&mut self, f: extern "C" fn(f64) -> f64, x: Value) -> Value {
        let address = self.int(f as usize as i64);
        let call = self.b.ins().call_indirect(self.unary, address, &[x]);
        self.b.inst_results(call)[0]
    }

    fn math2(&mut self, f: extern "C" fn(f64, f64) -> f64, a: Value, b: Value) -> Value {
        let address = self.int(f as usize as i64);
        let call = self.b.ins().call_indirect(self.binary, address, &[a, b]);
        self.b.inst_results(call)[0]
    }

    /// Converts a float that has no fraction, or whose fraction is not wanted.
    fn float_to_int(&mut self, x: Value, span: Span) -> Value {
        let size = self.b.ins().fabs(x);
        let limit = self.b.ins().f64const(9.2e18);
        let fits = self.b.ins().fcmp(FloatCC::LessThan, size, limit);
        let bad = self.b.ins().bxor_imm_s(fits, 1);
        let bits = self.b.ins().bitcast(types::I64, MemFlagsData::new(), x);
        self.fail_if(bad, Error::NotAnInt, Some((bits, bits)), span);
        self.b.ins().fcvt_to_sint_sat(types::I64, x)
    }

    // --- Calls ---

    fn call(&mut self, id: FuncId, args: &'a [Expr], expr: &Expr) -> Val {
        let mut values = Vec::new();
        for arg in args {
            let value = self.expr(arg);
            values.push(match value {
                // The argument never has a value, but the call needs one.
                Val::Nil => self.nothing(arg.ty),
                value => value,
            });
        }
        if let Some(function) = self.inlinable(id) {
            return self.inline(id, function, args, &values, expr);
        }
        let flat = values.iter().flat_map(|&value| self.flatten(value));
        let values: Vec<Value> = [self.context].into_iter().chain(flat).collect();
        let callee = self.jit.functions[&id].id;
        let callee = self.jit.module.declare_func_in_func(callee, self.b.func);
        let call = self.b.ins().call(callee, &values);
        let results = self.b.inst_results(call).to_vec();
        let (bad, good) = (self.block(), self.block());
        self.b.set_cold_block(bad);
        self.branch(results[0], bad, good);
        self.b.switch_to_block(bad);
        self.help(helpers::unwound, &[], expr.span);
        self.go_to_failure();
        self.b.switch_to_block(good);
        match (results.get(1), self.layout(expr.ty)) {
            (None, _) => Val::Nil,
            (Some(&id), layout) if is_object(&layout) => Val::Object(self.object(id)),
            (Some(&value), _) => Val::Scalar(value),
        }
    }

    /// A function that is small enough to be copied into its callers.
    fn small(&self, id: FuncId, depth: usize) -> Option<&'a Function> {
        const MAX_SIZE: usize = 80;
        const MAX_DEPTH: usize = 3;
        let function: &'a Function = self.bodies.get(&id)?;
        // A function that makes objects needs places for its roots.
        if self.jit.functions[&id].effects.allocates || depth >= MAX_DEPTH {
            return None;
        }
        (size(function) <= MAX_SIZE).then_some(function)
    }

    /// Small functions are copied into their callers, which saves the call.
    fn inlinable(&mut self, id: FuncId) -> Option<&'a Function> {
        const MAX_TOTAL: usize = 600;
        if self.is_cold {
            return None;
        }
        let function = self.small(id, self.callers.len())?;
        let chain = self.callers.iter().map(|caller| caller.0);
        if chain.chain([self.frame.id]).filter(|&f| f == id).count() > 2 {
            return None;
        }
        if self.inlined + size(function) > MAX_TOTAL {
            return None;
        }
        self.inlined += size(function);
        Some(function)
    }

    /// What the parameters of a function stand for, as long as it runs.
    fn aliases(&self, id: FuncId, function: &'a Function, args: &'a [Expr]) -> Vec<Option<Path>> {
        let all: Vec<&Expr> = args.iter().collect();
        let (vars, effects) = self.changes(&all);
        if !vars.is_empty() || effects.replaces {
            return Vec::new();
        }
        let changing = self.changes(&[&function.body]).0;
        let replaces = self.jit.functions[&id].effects.replaces;
        let alias = |(var, arg)| {
            let path = Path::of(arg, &|var| self.find(var))?;
            // The function can put another object where the path leads to.
            let stays = !replaces || matches!(path, Path::Var(_));
            (stays && !changing.contains(&(var as VarId))).then_some(path)
        };
        args.iter().enumerate().map(alias).collect()
    }

    fn inline(
        &mut self,
        id: FuncId,
        function: &'a Function,
        args: &'a [Expr],
        values: &[Val],
        expr: &Expr,
    ) -> Val {
        let aliases = self.aliases(id, function, args);
        let done = self.block();
        let results: Vec<Value> = parts(&self.layout(function.returns))
            .into_iter()
            .map(|ty| self.b.append_block_param(done, ty))
            .collect();
        self.callers.push((self.frame.id, expr.span));
        let frame = Frame {
            id,
            function,
            base: self.vars.len(),
            exit: Some(done),
        };
        for &ty in &function.vars {
            let var = self.declare(ty);
            self.vars.push(var);
        }
        for (var, path) in aliases.into_iter().enumerate() {
            let var = (frame.base + var) as VarId;
            self.aliases.extend(path.map(|path| (var, path)));
        }
        let copy = self.copies.current;
        self.copies.current = self.copies.number(copy, expr);
        let caller = std::mem::replace(&mut self.frame, frame);
        for (var, &value) in values.iter().enumerate() {
            self.set_var(var as VarId, value);
        }
        let value = self.expr(&function.body);
        self.return_value(value);
        self.frame = caller;
        self.copies.current = copy;
        self.callers.pop();
        self.b.switch_to_block(done);
        self.unflatten(function.returns, &results)
    }

    fn builtin(&mut self, builtin: Builtin, args: &'a [Expr], expr: &Expr) -> Val {
        let span = expr.span;
        let simple: Option<extern "C" fn(f64) -> f64> = match builtin {
            Builtin::Sin => Some(helpers::sin),
            Builtin::Cos => Some(helpers::cos),
            Builtin::Tan => Some(helpers::tan),
            Builtin::Exp => Some(helpers::exp),
            Builtin::Log => Some(helpers::log),
            _ => None,
        };
        if let Some(f) = simple {
            let x = self.scalar(&args[0]);
            return Val::Scalar(self.math(f, x));
        }
        let helper: Option<(Helper, bool)> = match builtin {
            Builtin::Random => Some((helpers::random, false)),
            Builtin::RandomInt => Some((helpers::random_int, true)),
            Builtin::Insert => Some((helpers::insert, true)),
            Builtin::Remove => Some((helpers::remove, true)),
            Builtin::Copy => Some((helpers::copy, false)),
            Builtin::Reverse => Some((helpers::reverse, false)),
            Builtin::Extend => Some((helpers::extend, false)),
            Builtin::Contains => Some((helpers::contains, false)),
            Builtin::Sum => Some((helpers::sum, true)),
            Builtin::Smallest => Some((helpers::smallest, true)),
            Builtin::Largest => Some((helpers::largest, true)),
            Builtin::Sort => Some((helpers::sort, true)),
            Builtin::Concat => Some((helpers::concat, false)),
            Builtin::Repeat => Some((helpers::repeat, true)),
            Builtin::Slice => Some((helpers::slice, false)),
            _ => None,
        };
        if let Some((helper, can_fail)) = helper {
            let mut raw = Vec::new();
            for arg in args {
                let value = self.expr(arg);
                raw.push(self.raw(value));
            }
            let result = match can_fail {
                true => self.try_help(helper, &raw, span),
                false => self.help(helper, &raw, span),
            };
            return self.unpack(result, expr.ty);
        }
        let is_float = args[0].ty == TypeId::FLOAT;
        Val::Scalar(match builtin {
            Builtin::Sqrt => {
                let x = self.scalar(&args[0]);
                self.b.ins().sqrt(x)
            }
            Builtin::Atan2 => {
                let (y, x) = (self.scalar(&args[0]), self.scalar(&args[1]));
                self.math2(helpers::atan2, y, x)
            }
            Builtin::Floor | Builtin::Ceil | Builtin::Round => {
                let x = self.scalar(&args[0]);
                let whole = match builtin {
                    Builtin::Floor => self.b.ins().floor(x),
                    Builtin::Ceil => self.b.ins().ceil(x),
                    _ => self.math(helpers::round, x),
                };
                self.float_to_int(whole, span)
            }
            Builtin::ToInt => {
                let x = self.scalar(&args[0]);
                match is_float {
                    true => self.float_to_int(x, span),
                    false => self.b.ins().uextend(types::I64, x),
                }
            }
            Builtin::Abs if is_float => {
                let x = self.scalar(&args[0]);
                self.b.ins().fabs(x)
            }
            Builtin::Abs => {
                let n = self.scalar(&args[0]);
                let smallest = self.b.ins().icmp_imm_s(IntCC::Equal, n, i64::MIN);
                self.fail_if(smallest, Error::Overflow, None, span);
                self.b.ins().iabs(n)
            }
            Builtin::Min | Builtin::Max => {
                let (a, b) = (self.scalar(&args[0]), self.scalar(&args[1]));
                let is_min = builtin == Builtin::Min;
                let better = if is_float {
                    let unordered = self.b.ins().fcmp(FloatCC::Unordered, a, b);
                    self.fail_if(unordered, Error::NanOrder, None, span);
                    let order = if is_min {
                        FloatCC::LessThan
                    } else {
                        FloatCC::GreaterThan
                    };
                    self.b.ins().fcmp(order, b, a)
                } else {
                    let order = match is_min {
                        true => IntCC::SignedLessThan,
                        false => IntCC::SignedGreaterThan,
                    };
                    self.b.ins().icmp(order, b, a)
                };
                self.b.ins().select(better, b, a)
            }
            Builtin::BitAnd | Builtin::BitOr | Builtin::BitXor => {
                let (a, b) = (self.scalar(&args[0]), self.scalar(&args[1]));
                match builtin {
                    Builtin::BitAnd => self.b.ins().band(a, b),
                    Builtin::BitOr => self.b.ins().bor(a, b),
                    _ => self.b.ins().bxor(a, b),
                }
            }
            Builtin::ShiftLeft => {
                let (n, by) = (self.scalar(&args[0]), self.scalar(&args[1]));
                let shifted = self.b.ins().ishl(n, by);
                let fits = self.b.ins().icmp_imm_s(IntCC::UnsignedLessThan, by, 64);
                let zero = self.int(0);
                self.b.ins().select(fits, shifted, zero)
            }
            Builtin::ShiftRight => {
                let (n, by) = (self.scalar(&args[0]), self.scalar(&args[1]));
                let (zero, most) = (self.int(0), self.int(63));
                let by = self.b.ins().smax(by, zero);
                let by = self.b.ins().smin(by, most);
                self.b.ins().sshr(n, by)
            }
            Builtin::Len => {
                let list = self.reference(&args[0]);
                self.items(list).1
            }
            Builtin::Clear => {
                let list = self.reference(&args[0]);
                let zero = self.int(0);
                self.store(zero, list.address, self.jit.offsets.len);
                return Val::Nil;
            }
            Builtin::Push => {
                self.push(&args[0], &args[1], span);
                return Val::Nil;
            }
            Builtin::Pop => {
                let list = self.reference(&args[0]);
                let (data, len) = self.items(list);
                let empty = self.b.ins().icmp_imm_s(IntCC::Equal, len, 0);
                self.fail_if(empty, Error::NothingToPop, None, span);
                let last = self.b.ins().iadd_imm_s(len, -1);
                self.store(last, list.address, self.jit.offsets.len);
                let place = self.item_place(data, last, expr.ty);
                return self.read(place, expr.ty);
            }
            other => unreachable!("{other:?} was handled above"),
        })
    }

    // --- Lists ---

    /// The address of the first item, and the length.
    fn items(&mut self, list: Object) -> (Value, Value) {
        list.items.unwrap_or_else(|| {
            let offsets = self.jit.offsets;
            let data = self.load(types::I64, list.address, offsets.data);
            let len = self.load(types::I64, list.address, offsets.len);
            (data, len)
        })
    }

    /// Where the item at a valid index is.
    fn item_offset(&mut self, index: Value, ty: TypeId) -> Value {
        match self.layout(ty) {
            Layout::Bool => index,
            Layout::Int | Layout::Float => self.b.ins().ishl_imm_s(index, 3),
            _ => self.b.ins().ishl_imm_s(index, 4),
        }
    }

    fn item_place(&mut self, data: Value, index: Value, ty: TypeId) -> Value {
        let offset = self.item_offset(index, ty);
        let place = self.b.ins().iadd(data, offset);
        match self.layout(ty) {
            Layout::Bool | Layout::Int | Layout::Float => place,
            _ => {
                let payload = i64::from(self.jit.offsets.payload);
                self.b.ins().iadd_imm_s(place, payload)
            }
        }
    }

    /// Where an item is. Fails if the list does not have it.
    fn place(&mut self, list: Object, index: Value, ty: TypeId, span: Span) -> Value {
        let (data, len) = self.items(list);
        let (from_end, found) = (self.block(), self.block());
        self.b.set_cold_block(from_end);
        let position = self.b.append_block_param(found, types::I64);
        let inside = self.b.ins().icmp(IntCC::UnsignedLessThan, index, len);
        let args = [BlockArg::from(index)];
        self.b.ins().brif(inside, found, &args, from_end, &[]);
        // A negative index counts from the end.
        self.b.switch_to_block(from_end);
        let wrapped = self.b.ins().iadd(index, len);
        let inside = self.b.ins().icmp(IntCC::UnsignedLessThan, wrapped, len);
        let outside = self.block();
        let args = [BlockArg::from(wrapped)];
        self.b.ins().brif(inside, found, &args, outside, &[]);
        self.b.set_cold_block(outside);
        self.b.switch_to_block(outside);
        self.raise(Error::OutOfBounds, Some((index, len)), span);
        self.b.switch_to_block(found);
        self.item_place(data, position, ty)
    }

    fn read(&mut self, place: Value, ty: TypeId) -> Val {
        let layout = self.layout(ty);
        let Some(kind) = result_type(&layout) else {
            return Val::Nil;
        };
        let value = self.load(kind, place, 0);
        match is_object(&layout) {
            true => Val::Object(self.object(value)),
            false => Val::Scalar(value),
        }
    }

    fn write(&mut self, place: Value, value: Val) {
        match value {
            Val::Nil => {}
            Val::Scalar(value) => self.store(value, place, 0),
            Val::Object(object) => self.store(object.id, place, 0),
        }
    }

    fn set_index(
        &mut self,
        expr: &'a Expr,
        list: &'a Expr,
        index: &'a Expr,
        op: Option<BinOp>,
        value: &'a Expr,
    ) {
        let span = expr.span;
        let item = match self.layout(list.ty) {
            Layout::List(item) => item,
            _ => return,
        };
        if let Some(items) = self.hoisted_items(list, index) {
            // The list cannot move during this loop, so its item can't either.
            let place = if self.is_proven(expr) {
                self.proven_place(expr, index, item)
            } else {
                self.fail_if_missing(list, items, &[index, value]);
                let index = self.scalar(index);
                if op.is_none() {
                    let value = self.expr(value);
                    let place = self.hoisted_place(list, items, index, item, span);
                    return self.write(place, value);
                }
                self.hoisted_place(list, items, index, item, span)
            };
            let Some(op) = op else {
                let value = self.expr(value);
                return self.write(place, value);
            };
            let Val::Scalar(old) = self.read(place, item) else {
                unreachable!("only numbers have operators here");
            };
            let change = self.scalar(value);
            let new = self.binary(op, item, old, change, None, span);
            return self.store(new, place, 0);
        }
        let list = self.reference(list);
        let index = self.scalar(index);
        let Some(op) = op else {
            let value = self.expr(value);
            let place = self.place(list, index, item, span);
            return self.write(place, value);
        };
        let place = self.place(list, index, item, span);
        let Val::Scalar(old) = self.read(place, item) else {
            unreachable!("only numbers have operators here");
        };
        let change = self.scalar(value);
        let new = self.binary(op, item, old, change, None, span);
        // Working out the value could have changed the length of the list.
        let mut is_simple = true;
        crate::each_expr(value, &mut |part| {
            is_simple &= !matches!(part.kind, ExprKind::Call(..) | ExprKind::Block(_));
            if let ExprKind::Builtin(builtin, _) = part.kind {
                is_simple &= !matches!(builtin, Builtin::Pop | Builtin::Remove);
            }
        });
        let place = match is_simple {
            true => place,
            false => self.place(list, index, item, span),
        };
        self.store(new, place, 0);
    }

    fn new_list(&mut self, ty: TypeId, len: usize, span: Span) -> Val {
        let Layout::List(item) = self.layout(ty) else {
            unreachable!("expected the type of a list");
        };
        let item = self.int(i64::from(item.0));
        let len = self.int(len as i64);
        let id = self.help(helpers::new_list, &[item, len], span);
        Val::Object(self.object(id))
    }

    fn list(&mut self, items: &'a [Expr], expr: &Expr) -> Val {
        let values: Vec<Val> = items.iter().map(|item| self.expr(item)).collect();
        let list = self.new_list(expr.ty, items.len(), expr.span);
        let Val::Object(object) = list else {
            return list;
        };
        if !items.is_empty() {
            let (data, _) = self.items(object);
            for (i, (value, item)) in values.into_iter().zip(items).enumerate() {
                let index = self.int(i as i64);
                let place = self.item_place(data, index, item.ty);
                self.write(place, value);
            }
        }
        list
    }

    fn push(&mut self, list: &'a Expr, item: &'a Expr, span: Span) {
        let list = self.reference(list);
        let value = self.expr(item);
        if let Val::Object(object) = value {
            self.help(helpers::push, &[list.id, object.id], span);
            return;
        }
        let offsets = self.jit.offsets;
        let len = self.load(types::I64, list.address, offsets.len);
        let capacity = self.load(types::I64, list.address, offsets.capacity);
        let (full, ready) = (self.block(), self.block());
        self.b.set_cold_block(full);
        let is_full = self.b.ins().icmp(IntCC::Equal, len, capacity);
        self.branch(is_full, full, ready);
        self.b.switch_to_block(full);
        self.help(helpers::reserve, &[list.id], span);
        self.b.ins().jump(ready, &[]);
        self.b.switch_to_block(ready);
        let data = self.load(types::I64, list.address, offsets.data);
        let place = self.item_place(data, len, item.ty);
        self.write(place, value);
        let after = self.b.ins().iadd_imm_s(len, 1);
        self.store(after, list.address, offsets.len);
    }

    // --- Structs ---

    fn field_type(&self, ty: TypeId, field: usize) -> TypeId {
        match self.layout(ty) {
            Layout::Struct(fields) => fields[field],
            _ => TypeId::NIL,
        }
    }

    fn field_offset(&self, field: usize) -> i32 {
        field as i32 * 16 + self.jit.offsets.payload
    }

    fn read_field(&mut self, object: Object, field: usize, ty: TypeId, span: Span) -> Val {
        if ty == TypeId::BOOL {
            let field = self.int(field as i64);
            let value = self.help(helpers::bool_field, &[object.id, field], span);
            return Val::Scalar(self.b.ins().ireduce(types::I8, value));
        }
        let offset = i64::from(self.field_offset(field));
        let place = self.b.ins().iadd_imm_s(object.address, offset);
        self.read(place, ty)
    }

    fn write_field(&mut self, object: Object, field: usize, value: Val, ty: TypeId, span: Span) {
        if ty == TypeId::BOOL {
            let field = self.int(field as i64);
            let value = self.raw(value);
            self.help(helpers::set_bool_field, &[object.id, field, value], span);
            return;
        }
        let offset = i64::from(self.field_offset(field));
        let place = self.b.ins().iadd_imm_s(object.address, offset);
        self.write(place, value);
    }
}

fn size(function: &Function) -> usize {
    let mut size = 0;
    crate::each_expr(&function.body, &mut |_| size += 1);
    size
}
