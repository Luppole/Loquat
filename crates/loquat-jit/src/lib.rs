//! Compiles typed Loquat functions to machine code with Cranelift.
//!
//! A function is compiled when it is called for the first time, together with
//! all functions that it calls. This crate is the only part of Loquat that needs
//! `unsafe`: generated code reads and writes lists and structs directly.

mod codegen;
mod helpers;
mod layout;
mod roots;

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::transmute;
use std::rc::Rc;

use cranelift_codegen::ir::{types, AbiParam, Signature};
use cranelift_codegen::isa::CallConv;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::FunctionBuilderContext;
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{default_libcall_names, FuncId as ModuleFuncId, Linkage, Module};
use loquat::diagnostic::Span;
use loquat::ir::{Builtin, Expr, ExprKind, FuncId, Function};
use loquat::machine::{Failure, Layout, Machine, Runtime};
use loquat::types::TypeId;
use loquat::value::Value;

use crate::helpers::Context;
use crate::layout::Offsets;

/// Space for the objects that running functions use, so that the garbage
/// collector can find them.
const ROOTS: usize = 1 << 20;
/// What stays free of the stack for helpers and for the interpreter.
const STACK_MARGIN: usize = 256 * 1024;

/// `(context, arguments, result) -> failed`
type Entry = unsafe extern "C" fn(*mut Context, *const u64, *mut u64) -> u8;

pub struct Jit {
    module: JITModule,
    builder: FunctionBuilderContext,
    offsets: Offsets,
    entries: HashMap<FuncId, Entry>,
    functions: HashMap<FuncId, Compiled>,
    bodies: HashMap<FuncId, Rc<Function>>,
    sites: Vec<(FuncId, Span)>,
    messages: Vec<Rc<str>>,
    roots: Vec<u64>,
    stack: usize,
}

/// A function in the module.
#[derive(Clone)]
struct Compiled {
    id: ModuleFuncId,
    signature: Signature,
    effects: Effects,
}

/// What a function does, directly or through the functions it calls.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Effects {
    /// Makes objects, so the garbage collector can run.
    allocates: bool,
    /// Changes the length of a list.
    resizes: bool,
    /// Puts another object into a list or a struct.
    replaces: bool,
    /// Changes a field of a struct.
    sets_fields: bool,
}

impl Effects {
    fn add(&mut self, other: Effects) {
        self.allocates |= other.allocates;
        self.resizes |= other.resizes;
        self.replaces |= other.replaces;
        self.sets_fields |= other.sets_fields;
    }
}

impl Jit {
    /// Prepares the code generator for this computer. `stack` is how many bytes
    /// of the stack the running thread can use for machine code.
    pub fn new(stack: usize) -> Result<Jit, String> {
        let mut flags = settings::builder();
        for (name, value) in [
            ("opt_level", "speed"),
            ("is_pic", "false"),
            ("use_colocated_libcalls", "false"),
            (
                "enable_verifier",
                if cfg!(debug_assertions) {
                    "true"
                } else {
                    "false"
                },
            ),
        ] {
            flags.set(name, value).map_err(|e| e.to_string())?;
        }
        let isa = cranelift_native::builder()?
            .finish(settings::Flags::new(flags))
            .map_err(|e| e.to_string())?;
        if isa.pointer_bytes() != 8 {
            return Err("machine code needs a 64-bit processor".into());
        }
        let builder = JITBuilder::with_isa(isa, default_libcall_names());
        Ok(Jit {
            module: JITModule::new(builder),
            builder: FunctionBuilderContext::new(),
            offsets: Offsets::find().ok_or("the layout of lists is unusual")?,
            entries: HashMap::new(),
            functions: HashMap::new(),
            bodies: HashMap::new(),
            sites: Vec::new(),
            messages: Vec::new(),
            roots: Vec::new(),
            stack: stack.saturating_sub(STACK_MARGIN),
        })
    }

    fn entry(&mut self, runtime: &Runtime, id: FuncId) -> Result<Entry, String> {
        if let Some(&entry) = self.entries.get(&id) {
            return Ok(entry);
        }
        let new = self.reachable(runtime, id);
        self.declare(runtime, &new)?;
        self.bodies.extend(new.iter().cloned());
        let bodies = std::mem::take(&mut self.bodies);
        for (id, function) in &new {
            self.define(runtime, *id, function, &bodies)?;
        }
        self.bodies = bodies;
        let entry = self.define_entry(runtime, id)?;
        self.module
            .finalize_definitions()
            .map_err(|e| e.to_string())?;
        let address = self.module.get_finalized_function(entry);
        // SAFETY: `define_entry` gives the function exactly this signature.
        let entry = unsafe { transmute::<*const u8, Entry>(address) };
        self.entries.insert(id, entry);
        Ok(entry)
    }

    /// The function and all that it calls, without those that exist already.
    fn reachable(&self, runtime: &Runtime, id: FuncId) -> Vec<(FuncId, Rc<Function>)> {
        let mut seen = HashSet::new();
        let mut waiting = vec![id];
        let mut found = Vec::new();
        while let Some(id) = waiting.pop() {
            if self.functions.contains_key(&id) || !seen.insert(id) {
                continue;
            }
            if let Some(function) = runtime.function(id) {
                each_expr(&function.body, &mut |expr| {
                    if let ExprKind::Call(callee, _) = expr.kind {
                        waiting.push(callee);
                    }
                });
                found.push((id, function));
            }
        }
        found
    }

    fn declare(&mut self, runtime: &Runtime, new: &[(FuncId, Rc<Function>)]) -> Result<(), String> {
        let effects = self.effects(new);
        for (id, function) in new {
            let mut signature = self.module.make_signature();
            signature.call_conv = CallConv::Fast;
            signature.params.push(AbiParam::new(types::I64));
            for &ty in &function.vars[..function.params] {
                let parts = codegen::parts(&runtime.layout(ty));
                signature
                    .params
                    .extend(parts.iter().map(|&t| AbiParam::new(t)));
            }
            signature.returns.push(AbiParam::new(types::I8));
            let result = codegen::result_type(&runtime.layout(function.returns));
            signature.returns.extend(result.map(AbiParam::new));
            let name = format!("{}#{id}", function.name);
            let declared = self
                .module
                .declare_function(&name, Linkage::Local, &signature)
                .map_err(|e| e.to_string())?;
            self.functions.insert(
                *id,
                Compiled {
                    id: declared,
                    signature,
                    effects: effects[id],
                },
            );
        }
        Ok(())
    }

    /// What an expression does, without its parts. Functions have to be declared
    /// before their effects are known.
    fn effects_of(&self, expr: &Expr) -> Effects {
        let mut effects = Effects::default();
        match &expr.kind {
            ExprKind::New(_) | ExprKind::List(_) | ExprKind::EmptyFor(_) => {
                effects.allocates = true;
            }
            ExprKind::Builtin(builtin, _) => {
                effects.allocates = roots::makes_object(*builtin);
                effects.resizes = matches!(
                    builtin,
                    Builtin::Push
                        | Builtin::Pop
                        | Builtin::Insert
                        | Builtin::Remove
                        | Builtin::Clear
                        | Builtin::Extend
                );
            }
            ExprKind::SetIndex { value, .. } | ExprKind::SetField { value, .. } => {
                let is_plain = [TypeId::INT, TypeId::FLOAT, TypeId::BOOL, TypeId::NIL];
                effects.replaces = !is_plain.contains(&value.ty);
                effects.sets_fields = matches!(expr.kind, ExprKind::SetField { .. });
            }
            ExprKind::Call(id, _) => {
                effects = self.functions.get(id).map_or(effects, |f| f.effects);
            }
            _ => {}
        }
        effects
    }

    fn effects(&self, new: &[(FuncId, Rc<Function>)]) -> HashMap<FuncId, Effects> {
        let mut effects: HashMap<FuncId, Effects> = HashMap::new();
        for (id, function) in new {
            let mut own = Effects::default();
            each_expr(&function.body, &mut |expr| own.add(self.effects_of(expr)));
            effects.insert(*id, own);
        }
        // A caller does everything that the functions it calls do.
        loop {
            let mut changed = false;
            for (id, function) in new {
                let mut all = effects[id];
                each_expr(&function.body, &mut |expr| {
                    if let ExprKind::Call(callee, _) = expr.kind {
                        let known = self.functions.get(&callee).map(|f| f.effects);
                        let callee = known.or(effects.get(&callee).copied()).unwrap_or_default();
                        all.add(callee);
                    }
                });
                changed |= effects.insert(*id, all) != Some(all);
            }
            if !changed {
                return effects;
            }
        }
    }
}

fn each_expr<'a>(expr: &'a Expr, f: &mut dyn FnMut(&'a Expr)) {
    f(expr);
    expr.each_part(&mut |part| each_expr(part, f));
}

impl Machine for Jit {
    fn call(
        &mut self,
        runtime: &mut Runtime,
        id: FuncId,
        args: &[Value],
    ) -> Result<Value, Failure> {
        let fail = |message| Failure {
            message,
            trace: Vec::new(),
        };
        let entry = self.entry(runtime, id);
        let entry = entry.map_err(|e| fail(format!("machine code failed to compile: {e}")))?;
        let returns = runtime.function(id).map_or(TypeId::NIL, |f| f.returns);
        let mut raw = [0; 8];
        let many: Vec<u64>;
        let raw: &[u64] = match raw.get_mut(..args.len()) {
            Some(few) => {
                let values = args.iter().map(|&arg| runtime.to_raw(arg));
                few.iter_mut()
                    .zip(values)
                    .for_each(|(slot, value)| *slot = value);
                few
            }
            None => {
                many = args.iter().map(|&arg| runtime.to_raw(arg)).collect();
                &many
            }
        };
        if self.roots.is_empty() {
            self.roots = vec![u64::MAX; ROOTS];
        }
        let here = std::ptr::from_ref(&returns) as usize;
        let roots = self.roots.as_mut_ptr_range();
        let mut context = Context {
            table: runtime.addresses().as_ptr(),
            roots_top: roots.start,
            roots_end: roots.end,
            stack_limit: here.saturating_sub(self.stack),
            failed: 0,
            roots: roots.start,
            runtime: std::ptr::from_mut(runtime).cast::<c_void>(),
            sites: &self.sites,
            messages: &self.messages,
            message: String::new(),
            trace: Vec::new(),
        };
        let mut result = 0;
        // SAFETY: the arguments have the types that the function expects. The
        // context and all it points to outlive the call, and nothing else uses
        // the runtime until it returns.
        let failed = unsafe { entry(&mut context, raw.as_ptr(), &mut result) };
        if failed != 0 {
            return Err(Failure {
                message: context.message,
                trace: context.trace,
            });
        }
        Ok(runtime.from_raw(result, returns))
    }
}

/// Whether values of this layout are objects on the heap.
fn is_object(layout: &Layout) -> bool {
    matches!(layout, Layout::List(_) | Layout::Struct(_))
}
