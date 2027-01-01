//! The virtual machine.
//!
//! Functions never call back into [`Vm::run`]: native functions cannot call
//! Loquat functions, and a generator is resumed by pushing its frame again. So
//! the depth of Loquat calls is limited only by [`MAX_FRAMES`], and garbage is
//! only collected between two instructions.

use std::cmp::Ordering;
use std::rc::Rc;

use crate::ast::BinOp;
use crate::bytecode::{CaptureFrom, Function, Op, Order, TypeTemplate};
use crate::context::{with_article, Context};
use crate::diagnostic::{arity_message, suggest, Diagnostic, TraceEntry};
use crate::habits;
use crate::ir::{Code, FuncId};
use crate::list::List;
use crate::machine::{Failure, Machine, Runtime};
use crate::map::Map;
use crate::natives::{self, Native, NATIVES};
use crate::symbol::Symbol;
use crate::types::TypeId;
use crate::value::*;

/// Powers of ints are ints, so that the type doesn't depend on the exponent.
pub const NEGATIVE_POWER: &str =
    "an int cannot have a negative exponent, use a float as in `2.0 ** -1`";
pub const OVERFLOW: &str = "integer overflow: the result does not fit in 64 bits";
const MAX_FRAMES: usize = 50_000;

pub struct Vm {
    pub cx: Context,
    /// The functions that can run as machine code.
    pub code: Code,
    stack: Vec<Value>,
    frames: Vec<Frame>,
    pub globals: Vec<Value>,
    /// The methods of built-in types, by symbol and then by [`Kind`].
    methods: Vec<[Option<&'static Native>; Kind::COUNT]>,
    /// The globals that `x.f()` falls back to, by symbol.
    pub fallbacks: Vec<Option<u32>>,
    /// The type of errors that the virtual machine raises.
    pub error_type: Option<ObjId>,
    operators: Operators,
    next_symbol: Symbol,
    machine: Option<Box<dyn Machine>>,
    /// The calls in machine code that led to the last error.
    native_trace: Vec<TraceEntry>,
}

struct Operators {
    add: Symbol,
    sub: Symbol,
    mul: Symbol,
    div: Symbol,
    floor_div: Symbol,
    rem: Symbol,
    pow: Symbol,
}

struct Frame {
    /// `None` while the frame is running, because [`Vm::execute`] holds it then.
    function: Option<Rc<Function>>,
    closure: Option<ObjId>,
    /// The next instruction. Only up to date while another frame is running.
    ip: usize,
    /// The stack index of the first local.
    base: usize,
    /// The height of the stack after the call, without the result.
    ret: usize,
    resumed: Option<Resumed>,
}

/// Set for the frame of a generator.
#[derive(Clone, Copy)]
struct Resumed {
    generator: ObjId,
    by: ResumedBy,
}

#[derive(Clone, Copy, PartialEq)]
enum ResumedBy {
    /// A `for` loop, which ends with the generator.
    Loop,
    /// A call to `next`, which then returns `nil`.
    Next,
}

/// Why an instruction failed.
enum Fault {
    /// An error of the virtual machine, which becomes an `Error`.
    Message(String),
    Thrown(Value),
}

impl From<String> for Fault {
    fn from(message: String) -> Self {
        Fault::Message(message)
    }
}

impl From<&str> for Fault {
    fn from(message: &str) -> Self {
        Fault::Message(message.into())
    }
}

type Step<T> = Result<T, Box<Fault>>;

impl From<String> for Box<Fault> {
    fn from(message: String) -> Self {
        Box::new(Fault::Message(message))
    }
}

impl From<&str> for Box<Fault> {
    fn from(message: &str) -> Self {
        Box::new(Fault::Message(message.into()))
    }
}

impl Vm {
    pub fn new(mut cx: Context) -> Self {
        let operators = Operators {
            add: cx.symbols.intern("+"),
            sub: cx.symbols.intern("-"),
            mul: cx.symbols.intern("*"),
            div: cx.symbols.intern("/"),
            floor_div: cx.symbols.intern("//"),
            rem: cx.symbols.intern("%"),
            pow: cx.symbols.intern("**"),
        };
        let mut methods: Vec<[Option<&'static Native>; Kind::COUNT]> = Vec::new();
        for native in NATIVES {
            if let Some(kind) = native.method_of {
                let symbol = cx.symbols.intern(native.name).0 as usize;
                if methods.len() <= symbol {
                    methods.resize(symbol + 1, [None; Kind::COUNT]);
                }
                methods[symbol][kind as usize] = Some(native);
            }
        }
        let next_symbol = cx.symbols.intern("next");
        Vm {
            cx,
            code: Code::default(),
            stack: Vec::new(),
            frames: Vec::new(),
            globals: Vec::new(),
            methods,
            fallbacks: Vec::new(),
            error_type: None,
            operators,
            next_symbol,
            machine: None,
            native_trace: Vec::new(),
        }
    }

    pub fn set_machine(&mut self, machine: Box<dyn Machine>) {
        self.machine = Some(machine);
    }

    /// Calls a function as machine code, with the arguments from stack index
    /// `first` on. Returns `None` if the bytecode has to run instead.
    #[inline(never)]
    fn call_machine(&mut self, id: FuncId, first: usize, ret: usize) -> Step<Option<bool>> {
        let Some(mut machine) = self.machine.take() else {
            return Ok(None);
        };
        let result = self.run_machine(&mut *machine, id, first);
        self.machine = Some(machine);
        let Some(result) = result else {
            return Ok(None);
        };
        match result {
            Ok(value) => {
                self.stack.truncate(ret);
                self.push(value);
                Ok(Some(false))
            }
            Err(failure) => {
                let trace = failure.trace.iter().filter_map(|&(id, span)| {
                    let function = self.code.functions[id as usize].as_ref()?;
                    Some(TraceEntry {
                        function: function.name.to_string(),
                        source: function.source.clone(),
                        span,
                    })
                });
                self.native_trace = trace.collect();
                Err(failure.message.into())
            }
        }
    }

    fn run_machine(
        &mut self,
        machine: &mut dyn Machine,
        id: FuncId,
        first: usize,
    ) -> Option<Result<Value, Failure>> {
        let function = self.code.functions[id as usize].clone()?;
        if self.stack.len() - first != function.params {
            return None;
        }
        for (i, &ty) in function.vars[..function.params].iter().enumerate() {
            // The bytecode reports the mistake.
            self.stack[first + i] = self.cx.conform(self.stack[first + i], ty).ok()?;
        }
        let mut args = [Value::Nil; 8];
        let values = &self.stack[first..];
        if let Some(few) = args.get_mut(..values.len()) {
            few.copy_from_slice(values);
            return Some(machine.call(&mut Runtime { vm: self }, id, &args[..function.params]));
        }
        let args = values.to_vec();
        Some(machine.call(&mut Runtime { vm: self }, id, &args))
    }

    /// Runs a function without parameters, and returns its result.
    pub fn run(&mut self, function: &Rc<Function>) -> Result<Value, Diagnostic> {
        self.stack.clear();
        self.frames.clear();
        self.frames.push(Frame {
            function: Some(function.clone()),
            closure: None,
            ip: 0,
            base: 0,
            ret: 0,
            resumed: None,
        });
        self.stack.resize(function.locals as usize, Value::Undef);
        loop {
            match self.execute() {
                Ok(value) => return Ok(value),
                Err(fault) => {
                    let error = match *fault {
                        Fault::Thrown(value) => value,
                        Fault::Message(message) => self.make_error(&message),
                    };
                    self.unwind(error)?;
                }
            }
        }
    }

    fn make_error(&mut self, message: &str) -> Value {
        let message = self.cx.heap.alloc_str(message);
        match self.error_type {
            Some(ty) => self.cx.heap.alloc(Obj::Instance {
                ty,
                fields: Box::new([message]),
            }),
            None => message,
        }
    }

    /// Continues at the innermost handler, or reports the error if none exists.
    fn unwind(&mut self, error: Value) -> Result<(), Diagnostic> {
        // `ip` is already past the instruction that failed.
        let found = self.frames.iter().enumerate().rev().find_map(|(i, frame)| {
            let handler = frame
                .function
                .as_ref()?
                .handler_for(frame.ip.saturating_sub(1))?;
            Some((i, handler))
        });
        let Some((index, handler)) = found else {
            return Err(self.report(error));
        };
        self.native_trace.clear();
        for frame in self.frames.drain(index + 1..) {
            if let Some(Resumed { generator, .. }) = frame.resumed {
                if let Obj::Generator(generator) = self.cx.heap.get_mut(generator) {
                    generator.state = GeneratorState::Done;
                }
            }
        }
        let frame = &mut self.frames[index];
        frame.ip = handler.target as usize;
        let locals = frame.function.as_ref().map_or(0, |f| f.locals as usize);
        self.stack
            .truncate(frame.base + locals + handler.height as usize);
        self.stack.push(error);
        Ok(())
    }

    fn report(&mut self, error: Value) -> Diagnostic {
        let mut trace = std::mem::take(&mut self.native_trace);
        trace.extend(self.frames.iter().rev().filter_map(|frame| {
            let function = frame.function.as_ref()?;
            Some(TraceEntry {
                function: function.name.to_string(),
                source: function.source.clone(),
                span: function.spans[frame.ip.saturating_sub(1)],
            })
        }));
        let mut message = None;
        if let Value::Obj(id) = error {
            if let Obj::Instance { ty, fields } = self.cx.heap.get(id) {
                if Some(*ty) == self.error_type {
                    message = Some(self.cx.display(fields[0]).to_string());
                }
            }
        }
        let message = message.unwrap_or_else(|| format!("uncaught {}", self.cx.repr(error)));
        // Blame the program rather than the standard library.
        let blamed = trace
            .iter()
            .find(|entry| !entry.source.name.starts_with('<'))
            .unwrap_or(&trace[0]);
        let (source, span) = (blamed.source.clone(), blamed.span);
        let mut diagnostic = Diagnostic::new(&source, span, message);
        diagnostic.trace = trace;
        diagnostic
    }

    pub fn collect_garbage(&mut self) {
        let heap = &mut self.cx.heap;
        for &value in self.stack.iter().chain(&self.globals) {
            heap.mark(value);
        }
        for frame in &self.frames {
            if let Some(closure) = frame.closure {
                heap.mark_obj(closure);
            }
            if let Some(resumed) = frame.resumed {
                heap.mark_obj(resumed.generator);
            }
        }
        if let Some(ty) = self.error_type {
            heap.mark_obj(ty);
        }
        heap.collect();
    }

    // --- Stack ---

    #[inline(always)]
    fn push(&mut self, value: Value) {
        self.stack.push(value);
    }

    #[inline(always)]
    fn pop(&mut self) -> Value {
        match self.stack.pop() {
            Some(value) => value,
            None => unreachable!("the compiler balances the stack"),
        }
    }

    #[inline(always)]
    fn peek(&self, below: usize) -> Value {
        self.stack[self.stack.len() - 1 - below]
    }

    /// Replaces the top two values with the result of an operation on them.
    #[inline(always)]
    fn replace2(&mut self, value: Value) {
        self.stack.pop();
        if let Some(top) = self.stack.last_mut() {
            *top = value;
        }
    }

    // --- The main loop ---

    /// Runs until the first frame returns, or until an instruction fails.
    fn execute(&mut self) -> Step<Value> {
        // The running frame is kept in local variables, which is much faster.
        // Its function is moved there and back, and never cloned.
        let Some(frame) = self.frames.last_mut() else {
            return Ok(Value::Nil);
        };
        let Some(mut function) = frame.function.take() else {
            return Ok(Value::Nil);
        };
        let mut ip = frame.ip;
        let mut base = frame.base;

        macro_rules! save {
            () => {
                if let Some(frame) = self.frames.last_mut() {
                    frame.ip = ip;
                }
            };
        }
        // Continues with the newest frame, and evaluates to the function that
        // was running before.
        macro_rules! switch {
            () => {
                match self.frames.last_mut() {
                    Some(frame) => {
                        ip = frame.ip;
                        base = frame.base;
                        let next = frame.function.take();
                        next.map(|next| std::mem::replace(&mut function, next))
                    }
                    None => None,
                }
            };
        }
        // Unwraps a result. If it is an error, first saves the running frame.
        macro_rules! check {
            ($result:expr) => {
                match $result {
                    Ok(value) => value,
                    Err(fault) => {
                        if let Some(frame) = self.frames.last_mut() {
                            frame.ip = ip;
                            frame.function = Some(function);
                        }
                        return Err(fault.into());
                    }
                }
            };
        }
        // Runs something that may push a frame, and evaluates to whether it did.
        macro_rules! enter {
            ($called:expr) => {{
                save!();
                let entered = check!($called);
                if entered {
                    let caller = switch!();
                    let below = self.frames.len() - 2;
                    self.frames[below].function = caller;
                }
                entered
            }};
        }
        macro_rules! collect_if_needed {
            () => {
                if self.cx.heap.should_collect() {
                    self.collect_garbage();
                }
            };
        }
        // An operation with fast paths for two ints and for two floats.
        macro_rules! arithmetic {
            ($ints:expr, $floats:expr, $op:expr) => {{
                let fast = match (self.peek(1), self.peek(0)) {
                    (Value::Int(a), Value::Int(b)) => $ints(a, b).map(Value::Int),
                    (Value::Float(a), Value::Float(b)) => {
                        Some(Value::float($floats(a.get(), b.get())))
                    }
                    _ => None,
                };
                match fast {
                    Some(value) => self.replace2(value),
                    None => {
                        enter!(self.slow_arithmetic($op));
                    }
                }
            }};
        }
        // The same with the right operand in a local.
        macro_rules! local_arithmetic {
            ($slot:expr, $ints:expr, $floats:expr, $op:expr) => {{
                let right = self.stack[base + $slot as usize];
                let fast = match (self.peek(0), right) {
                    (Value::Int(a), Value::Int(b)) => $ints(a, b).map(Value::Int),
                    (Value::Float(a), Value::Float(b)) => {
                        Some(Value::float($floats(a.get(), b.get())))
                    }
                    _ => None,
                };
                if let (Some(value), Some(top)) = (fast, self.stack.last_mut()) {
                    *top = value;
                } else {
                    self.push(right);
                    enter!(self.slow_arithmetic($op));
                }
            }};
        }
        macro_rules! skip_if {
            ($order:expr, $left:expr, $right:expr) => {{
                let (left, right) = ($left, $right);
                let accepted = match (left, right) {
                    (Value::Int(a), Value::Int(b)) => $order.accepts(&a, &b),
                    (Value::Float(a), Value::Float(b)) => $order.accepts(&a.get(), &b.get()),
                    _ => check!(self.ordered($order, left, right)),
                };
                if accepted {
                    ip += 1;
                } else {
                    unlikely();
                }
            }};
        }
        macro_rules! compare {
            ($ints:expr, $floats:expr, $accept:expr) => {{
                match (self.peek(1), self.peek(0)) {
                    (Value::Int(a), Value::Int(b)) => $ints(&a, &b),
                    (Value::Float(a), Value::Float(b)) => $floats(&a.get(), &b.get()),
                    (a, b) => $accept(check!(self.cx.compare(a, b))),
                }
            }};
        }
        macro_rules! push_comparison {
            ($ints:expr, $floats:expr, $accept:expr) => {{
                let result = compare!($ints, $floats, $accept);
                self.replace2(Value::bool(result));
            }};
        }
        macro_rules! jump_unless {
            ($target:expr, $ints:expr, $floats:expr, $accept:expr) => {{
                let result = compare!($ints, $floats, $accept);
                let len = self.stack.len();
                self.stack.truncate(len - 2);
                if !result {
                    unlikely();
                    ip = $target as usize;
                }
            }};
        }

        loop {
            let op = function.code[ip];
            ip += 1;
            match op {
                Op::Const(i) => self.push(function.constants[i as usize]),
                Op::Int(n) => self.push(Value::Int(i64::from(n))),
                Op::Nil => self.push(Value::Nil),
                Op::Bool(b) => self.push(Value::bool(b)),
                Op::Pop => {
                    self.pop();
                }
                Op::Dup => self.push(self.peek(0)),
                Op::Dup2 => {
                    let (a, b) = (self.peek(1), self.peek(0));
                    self.push(a);
                    self.push(b);
                }

                Op::GetLocal(slot) => self.push(self.stack[base + slot as usize]),
                Op::SetLocal(slot) => {
                    let value = self.pop();
                    self.stack[base + slot as usize] = value;
                }
                Op::NewCell(slot) => {
                    let value = self.pop();
                    self.stack[base + slot as usize] = self.cx.heap.alloc(Obj::Cell(value));
                }
                Op::EmptyCell(slot) => {
                    let cell = self.cx.heap.alloc(Obj::Cell(Value::Undef));
                    self.stack[base + slot as usize] = cell;
                }
                Op::GetCell(slot) => {
                    let cell = self.stack[base + slot as usize];
                    let value = check!(self.cell(cell));
                    self.push(value);
                }
                Op::SetCell(slot) => {
                    let value = self.pop();
                    self.set_cell(self.stack[base + slot as usize], value);
                }
                Op::GetCapture(i) => {
                    let value = self.captured(i);
                    self.push(value);
                }
                Op::GetCaptureCell(i) => {
                    let value = check!(self.cell(self.captured(i)));
                    self.push(value);
                }
                Op::SetCaptureCell(i) => {
                    let value = self.pop();
                    self.set_cell(self.captured(i), value);
                }
                Op::GetGlobal(i) => {
                    let value = self.globals[i as usize];
                    if value.is_undef() {
                        check!(Err("this name is used before it has a value"));
                    }
                    self.push(value);
                }
                Op::SetGlobal(i) => {
                    let value = self.pop();
                    self.globals[i as usize] = value;
                }

                Op::Add => arithmetic!(i64::checked_add, |a, b| a + b, BinOp::Add),
                Op::Sub => arithmetic!(i64::checked_sub, |a, b| a - b, BinOp::Sub),
                Op::Mul => arithmetic!(i64::checked_mul, |a, b| a * b, BinOp::Mul),
                Op::Div => arithmetic!(|_, _| None, |a, b| a / b, BinOp::Div),
                Op::FloorDiv => {
                    arithmetic!(floor_div, |a: f64, b: f64| (a / b).floor(), BinOp::FloorDiv)
                }
                Op::Rem => arithmetic!(floor_rem, float_rem, BinOp::Rem),
                Op::Pow => arithmetic!(int_pow, float_pow, BinOp::Pow),
                Op::AddInt(n) | Op::SubInt(n) => {
                    let is_add = matches!(op, Op::AddInt(_));
                    let n = i64::from(n);
                    let result = match self.peek(0) {
                        Value::Int(a) if is_add => a.checked_add(n).map(Value::Int),
                        Value::Int(a) => a.checked_sub(n).map(Value::Int),
                        _ => None,
                    };
                    if let (Some(value), Some(top)) = (result, self.stack.last_mut()) {
                        *top = value;
                    } else {
                        self.push(Value::Int(n));
                        let op = if is_add { BinOp::Add } else { BinOp::Sub };
                        enter!(self.slow_arithmetic(op));
                    }
                }
                Op::AddLocal(slot) => {
                    local_arithmetic!(slot, i64::checked_add, |a, b| a + b, BinOp::Add)
                }
                Op::SubLocal(slot) => {
                    local_arithmetic!(slot, i64::checked_sub, |a, b| a - b, BinOp::Sub)
                }
                Op::MulLocal(slot) => {
                    local_arithmetic!(slot, i64::checked_mul, |a, b| a * b, BinOp::Mul)
                }
                Op::IncLocal { slot, by } => {
                    let at = base + slot as usize;
                    let by = i64::from(by);
                    match self.stack[at] {
                        Value::Int(n) => match n.checked_add(by) {
                            Some(n) => self.stack[at] = Value::Int(n),
                            None => check!(Err(OVERFLOW)),
                        },
                        Value::Float(n) => self.stack[at] = Value::float(n.get() + by as f64),
                        other => {
                            let (word, to) = if by < 0 {
                                ("subtract", "from")
                            } else {
                                ("add", "to")
                            };
                            let other = self.cx.a(other);
                            check!(Err(format!("cannot {word} an int {to} {other}")));
                        }
                    }
                }
                Op::QuickAdd { slot, from } => {
                    let at = base + slot as usize;
                    let sum = match (self.stack[at], self.stack[base + from as usize]) {
                        (Value::Int(a), Value::Int(b)) => a.checked_add(b).map(Value::Int),
                        (Value::Float(a), Value::Float(b)) => Some(Value::float(a.get() + b.get())),
                        _ => None,
                    };
                    if let Some(sum) = sum {
                        self.stack[at] = sum;
                        ip += 3;
                    }
                }
                Op::Neg => {
                    let value = match self.peek(0) {
                        Value::Int(n) => match n.checked_neg() {
                            Some(n) => Value::Int(n),
                            None => check!(Err(OVERFLOW)),
                        },
                        Value::Float(n) => Value::float(-n.get()),
                        other => check!(Err(format!("cannot negate {}", self.cx.a(other)))),
                    };
                    self.pop();
                    self.push(value);
                }
                Op::Not => {
                    let value = self.pop();
                    self.push(Value::bool(!value.is_truthy()));
                }
                Op::Eq => {
                    let result = self.cx.equals(self.peek(1), self.peek(0));
                    self.replace2(Value::bool(result));
                }
                Op::Ne => {
                    let result = !self.cx.equals(self.peek(1), self.peek(0));
                    self.replace2(Value::bool(result));
                }
                Op::Lt => push_comparison!(i64::lt, f64::lt, Ordering::is_lt),
                Op::Le => push_comparison!(i64::le, f64::le, Ordering::is_le),
                Op::Gt => push_comparison!(i64::gt, f64::gt, Ordering::is_gt),
                Op::Ge => push_comparison!(i64::ge, f64::ge, Ordering::is_ge),
                Op::In | Op::NotIn => {
                    let (item, collection) = (self.peek(1), self.peek(0));
                    let found = check!(natives::contains(&self.cx, collection, item));
                    self.replace2(Value::bool(found == (op == Op::In)));
                }

                Op::Jump(target) => ip = target as usize,
                Op::JumpBack(target) => {
                    ip = target as usize;
                    collect_if_needed!();
                }
                Op::JumpIfFalse(target) => {
                    if !self.pop().is_truthy() {
                        unlikely();
                        ip = target as usize;
                    }
                }
                Op::JumpIfTrue(target) => {
                    if self.pop().is_truthy() {
                        unlikely();
                        ip = target as usize;
                    }
                }
                Op::And(target) => {
                    if self.peek(0).is_truthy() {
                        self.pop();
                    } else {
                        unlikely();
                        ip = target as usize;
                    }
                }
                Op::Or(target) => {
                    if self.peek(0).is_truthy() {
                        unlikely();
                        ip = target as usize;
                    } else {
                        self.pop();
                    }
                }
                Op::JumpIfNotEq(target) | Op::JumpIfNotNe(target) => {
                    let (b, a) = (self.pop(), self.pop());
                    if self.cx.equals(a, b) != matches!(op, Op::JumpIfNotEq(_)) {
                        unlikely();
                        ip = target as usize;
                    }
                }
                Op::JumpIfNotLt(to) => jump_unless!(to, i64::lt, f64::lt, Ordering::is_lt),
                Op::JumpIfNotLe(to) => jump_unless!(to, i64::le, f64::le, Ordering::is_le),
                Op::JumpIfNotGt(to) => jump_unless!(to, i64::gt, f64::gt, Ordering::is_gt),
                Op::JumpIfNotGe(to) => jump_unless!(to, i64::ge, f64::ge, Ordering::is_ge),

                Op::SkipIfLocals { order, left, right } => {
                    let right = self.stack[base + right as usize];
                    skip_if!(order, self.stack[base + left as usize], right);
                }
                Op::SkipIfInt { order, left, right } => {
                    let right = Value::Int(i64::from(right));
                    skip_if!(order, self.stack[base + left as usize], right);
                }

                Op::Call(args) => {
                    let args = args as usize;
                    let callee = self.peek(args);
                    let first = self.stack.len() - args;
                    if enter!(self.call(callee, first, first - 1)) {
                        collect_if_needed!();
                    }
                }
                Op::TailCall(args) => {
                    let args = args as usize;
                    let callee = self.peek(args);
                    save!();
                    let first = self.stack.len() - args;
                    if check!(self.call(callee, first, first - 1)) {
                        self.drop_caller();
                        switch!();
                        collect_if_needed!();
                    }
                }
                Op::Invoke { args, name } => {
                    if enter!(self.invoke(name, args as usize)) {
                        collect_if_needed!();
                    }
                }
                Op::Return => {
                    let value = self.pop();
                    let Some(frame) = self.frames.pop() else {
                        return Ok(value);
                    };
                    self.stack.truncate(frame.ret);
                    if self.frames.is_empty() {
                        return Ok(value);
                    }
                    switch!();
                    match frame.resumed {
                        None => self.push(value),
                        Some(Resumed { generator, by }) => {
                            if let Obj::Generator(g) = self.cx.heap.get_mut(generator) {
                                g.state = GeneratorState::Done;
                            }
                            match (by, function.code[ip - 1]) {
                                (ResumedBy::Loop, Op::Next { exit, .. }) => ip = exit as usize,
                                _ => self.push(Value::Nil),
                            }
                        }
                    }
                }
                Op::Yield => {
                    save!();
                    self.pause_generator();
                    switch!();
                }
                Op::Throw => {
                    let value = self.pop();
                    check!(Err(Box::new(Fault::Thrown(value))));
                }
                Op::Closure(i) => {
                    let (inner, captures) = &function.functions[i as usize];
                    let captures = captures
                        .iter()
                        .map(|from| match *from {
                            CaptureFrom::Local(slot) => self.stack[base + slot as usize],
                            CaptureFrom::Capture(i) => self.captured(i),
                        })
                        .collect();
                    let function = inner.clone();
                    let closure = self.cx.heap.alloc(Obj::Closure { function, captures });
                    self.push(closure);
                }
                Op::JumpIfPassed { slot, target } => {
                    if !self.stack[base + slot as usize].is_undef() {
                        ip = target as usize;
                    }
                }

                Op::CheckParam { slot, ty, name } => {
                    let at = base + usize::from(slot);
                    let result = self.cx.conform(self.stack[at], ty);
                    self.stack[at] = check!(result.map_err(|found| {
                        self.wrong_type(ty, &format!("`{}`", self.cx.symbols.name(name)), &found)
                    }));
                }
                Op::CheckValue { ty, name } => {
                    let value = self.pop();
                    let result = self.cx.conform(value, ty);
                    let value = check!(result.map_err(|found| {
                        self.wrong_type(ty, &format!("`{}`", self.cx.symbols.name(name)), &found)
                    }));
                    self.push(value);
                }
                Op::CheckResult(ty) => {
                    let value = self.pop();
                    let result = self.cx.conform(value, ty);
                    let value = check!(result.map_err(|found| {
                        self.wrong_type(ty, &format!("the result of `{}`", function.name), &found)
                    }));
                    self.push(value);
                }

                Op::List(count) => {
                    let items = self.stack.split_off(self.stack.len() - count as usize);
                    let list = self.cx.heap.alloc_list(items);
                    self.push(list);
                }
                Op::Map(count) => {
                    let first = self.stack.len() - 2 * count as usize;
                    let mut map = Map::default();
                    for i in (first..self.stack.len()).step_by(2) {
                        let key = check!(self.cx.key(self.stack[i]));
                        let original = self.cx.stored_key(self.stack[i]);
                        map.insert(key, original, self.stack[i + 1]);
                    }
                    self.stack.truncate(first);
                    let map = self.cx.heap.alloc(Obj::Map(Box::new(map)));
                    self.push(map);
                }
                Op::Range { inclusive } => {
                    let (start, end) = match (self.peek(1), self.peek(0)) {
                        (Value::Int(a), Value::Int(b)) => (a, b),
                        (Value::Int(_), other) | (other, _) => {
                            let other = self.cx.a(other);
                            check!(Err(format!("a range needs two ints, found {other}")))
                        }
                    };
                    let Some(end) = end.checked_add(i64::from(inclusive)) else {
                        check!(Err(OVERFLOW))
                    };
                    let range = self.cx.heap.alloc(Obj::Range(Range { start, end }));
                    self.replace2(range);
                }
                Op::Interpolate(count) => {
                    let first = self.stack.len() - count as usize;
                    let mut text = String::new();
                    for i in first..self.stack.len() {
                        self.cx.write_display(&mut text, self.stack[i]);
                    }
                    self.stack.truncate(first);
                    let text = self.cx.heap.alloc_str(text);
                    self.push(text);
                }
                Op::FieldOfLocal { slot, hint, name } => {
                    let target = self.stack[base + slot as usize];
                    let value = match self.hinted_field(target, hint, name) {
                        Some(value) => value,
                        None => check!(self.field(target, name)),
                    };
                    self.push(value);
                }
                Op::GetField { hint, name } => {
                    let target = self.peek(0);
                    let value = match self.hinted_field(target, hint, name) {
                        Some(value) => value,
                        None => check!(self.field(target, name)),
                    };
                    self.pop();
                    self.push(value);
                }
                Op::SetField { hint, name } => {
                    check!(self.set_field(self.peek(1), hint, name, self.peek(0)));
                    self.pop();
                    self.pop();
                }
                Op::IndexByLocal(slot) => {
                    let index = self.stack[base + slot as usize];
                    let value = match self.quick_item(self.peek(0), index) {
                        Some(value) => value,
                        None => check!(self.index(self.peek(0), index)),
                    };
                    self.pop();
                    self.push(value);
                }
                Op::GetIndex => {
                    let (target, index) = (self.peek(1), self.peek(0));
                    let value = match self.quick_item(target, index) {
                        Some(value) => value,
                        None => check!(self.index(target, index)),
                    };
                    self.replace2(value);
                }
                Op::SetIndex => {
                    let (target, index, value) = (self.peek(2), self.peek(1), self.peek(0));
                    let quick = match (target, index) {
                        (Value::Obj(id), Value::Int(i)) => match self.cx.heap.get_mut(id) {
                            Obj::List(items) => {
                                items.accepts(value) && items.set(i as usize, value)
                            }
                            _ => false,
                        },
                        _ => false,
                    };
                    if !quick {
                        check!(self.set_index(target, index, value));
                    }
                    let len = self.stack.len();
                    self.stack.truncate(len - 3);
                }
                Op::Type(i) => self.create_type(&function.types[i as usize]),

                Op::Iterate(slot) => {
                    let value = self.pop();
                    let iterable = matches!(
                        self.cx.heap.kind(value),
                        Kind::Str | Kind::List | Kind::Map | Kind::Range | Kind::Generator
                    );
                    if !iterable {
                        check!(Err(format!("cannot loop over {}", self.cx.a(value))));
                    }
                    self.stack[base + slot as usize] = value;
                    self.stack[base + slot as usize + 1] = Value::Int(0);
                }
                Op::Next { pair, slot, exit } => {
                    let at = base + slot as usize;
                    let (Value::Obj(id), Value::Int(position)) =
                        (self.stack[at], self.stack[at + 1])
                    else {
                        unreachable!("`Iterate` prepares both slots");
                    };
                    if let (Obj::Range(range), false) = (self.cx.heap.get(id), pair) {
                        // The most common loop of all.
                        if position < range.len() {
                            let item = Value::Int(range.start + position);
                            self.stack[at + 1] = Value::Int(position + 1);
                            self.push(item);
                        } else {
                            unlikely();
                            ip = exit as usize;
                        }
                        continue;
                    }
                    let mut next_position = position + 1;
                    let mut key = Value::Int(position);
                    let item = match self.cx.heap.get(id) {
                        Obj::Range(range) => match range.start.checked_add(position) {
                            Some(n) if n < range.end => Some(Value::Int(n)),
                            _ => None,
                        },
                        Obj::List(items) => items.get(position as usize),
                        Obj::Map(map) => map.next_from(position as usize).map(|(next, k, v)| {
                            next_position = next as i64;
                            key = k;
                            if pair {
                                v
                            } else {
                                k
                            }
                        }),
                        Obj::Str(text) => {
                            // The position counts bytes, and the key characters.
                            let rest = &text[position as usize..];
                            let c = rest.chars().next();
                            if pair && !text.is_ascii() {
                                let before = text[..position as usize].chars().count();
                                key = Value::Int(before as i64);
                            }
                            c.map(|c| {
                                next_position = position + c.len_utf8() as i64;
                                self.cx.heap.alloc_str(c.to_string())
                            })
                        }
                        Obj::Generator(_) => {
                            let ret = self.stack.len();
                            if !enter!(self.resume(id, ResumedBy::Loop, ret)) {
                                ip = exit as usize;
                            }
                            continue;
                        }
                        other => unreachable!("cannot loop over {other:?}"),
                    };
                    match item {
                        Some(item) => {
                            self.stack[at + 1] = Value::Int(next_position);
                            if pair {
                                self.push(key);
                            }
                            self.push(item);
                        }
                        None => {
                            unlikely();
                            ip = exit as usize;
                        }
                    }
                }

                Op::IsType { slot, global } => {
                    let result = match self.stack[base + slot as usize] {
                        Value::Obj(id) => match self.cx.heap.get(id) {
                            Obj::Instance { ty, .. } => {
                                let wanted = self.globals[global as usize];
                                let is = |id: ObjId| matches!(wanted, Value::Obj(w) if w == id);
                                is(*ty) || self.cx.heap.ty(*ty).parent.is_some_and(is)
                            }
                            _ => false,
                        },
                        _ => false,
                    };
                    self.push(Value::bool(result));
                }
                Op::IsList { slot, exact, len } => {
                    let items = self.cx.heap.as_list(self.stack[base + slot as usize]);
                    let result = items.is_some_and(|items| {
                        items.len() == len as usize || !exact && items.len() > len as usize
                    });
                    self.push(Value::bool(result));
                }
                Op::HasKey { slot, name } => {
                    let value = self.stack[base + slot as usize];
                    let found = self.entry(value, name).is_some();
                    self.push(Value::bool(found));
                }
                Op::KeyAt { slot, name } => {
                    let value = self.stack[base + slot as usize];
                    let entry = self.entry(value, name).unwrap_or(Value::Nil);
                    self.push(entry);
                }
                Op::InRange { slot, inclusive } => {
                    let value = self.stack[base + slot as usize];
                    let (end, start) = (self.pop(), self.pop());
                    // A value of another type is outside, and not an error.
                    let low = self.cx.compare(value, start).is_ok_and(Ordering::is_ge);
                    let high = self.cx.compare(value, end);
                    let high = high.is_ok_and(|o| o.is_lt() || inclusive && o.is_eq());
                    self.push(Value::bool(low && high));
                }
                Op::FieldAt { slot, index } => {
                    let value = match self.stack[base + slot as usize] {
                        Value::Obj(id) => match self.cx.heap.get(id) {
                            Obj::Instance { fields, .. } => fields[index as usize],
                            _ => Value::Nil,
                        },
                        _ => Value::Nil,
                    };
                    self.push(value);
                }
                Op::ItemAt { slot, index } => {
                    let items = self.cx.heap.as_list(self.stack[base + slot as usize]);
                    let item = items.and_then(|items| {
                        let at = natives::position(i64::from(index), items.len())?;
                        items.get(at)
                    });
                    self.push(item.unwrap_or(Value::Nil));
                }
                Op::RestAt {
                    slot,
                    before,
                    after,
                } => {
                    let items = self.cx.heap.as_list(self.stack[base + slot as usize]);
                    let rest = items.map_or(List::new(Vec::new()), |items| {
                        items.slice(before as usize..items.len() - after as usize)
                    });
                    let rest = self.cx.heap.alloc(Obj::List(rest));
                    self.push(rest);
                }
                Op::NoMatch(slot) => {
                    let value = self.stack[base + slot as usize];
                    check!(Err(format!("no pattern matches {}", self.cx.repr(value))));
                }

                Op::Assert => {
                    if !self.pop().is_truthy() {
                        check!(Err("assertion failed"));
                    }
                }
                Op::AssertCompare(op) => {
                    let (right, left) = (self.pop(), self.pop());
                    if !check!(self.compares(op, left, right)) {
                        check!(Err(format!(
                            "assertion failed: `{}` with {} on the left and {} on the right",
                            op.text(),
                            self.cx.repr(left),
                            self.cx.repr(right)
                        )));
                    }
                }
                Op::AssertFail => {
                    let message = self.pop();
                    let message = self.cx.display(message);
                    check!(Err(format!("assertion failed: {message}")));
                }
            }
        }
    }

    // --- Variables ---

    fn captured(&self, index: u32) -> Value {
        let closure = self.frames.last().and_then(|frame| frame.closure);
        match closure.map(|id| self.cx.heap.get(id)) {
            Some(Obj::Closure { captures, .. }) => captures[index as usize],
            _ => unreachable!("only closures have captures"),
        }
    }

    fn cell(&self, cell: Value) -> Step<Value> {
        let value = match cell {
            Value::Obj(id) => match self.cx.heap.get(id) {
                Obj::Cell(value) => *value,
                _ => cell,
            },
            _ => cell,
        };
        if value.is_undef() {
            return Err("this name is used before it has a value".into());
        }
        Ok(value)
    }

    fn set_cell(&mut self, cell: Value, value: Value) {
        if let Value::Obj(id) = cell {
            if let Obj::Cell(content) = self.cx.heap.get_mut(id) {
                *content = value;
            }
        }
    }

    // --- Calls ---

    /// Calls a value with the arguments from stack index `first` on. The result
    /// goes to index `ret`. Returns whether there is a new frame to run.
    fn call(&mut self, callee: Value, first: usize, ret: usize) -> Step<bool> {
        let args = self.stack.len() - first;
        let Value::Obj(id) = callee else {
            return Err(format!("{} cannot be called", self.cx.a(callee)).into());
        };
        match self.cx.heap.get(id) {
            Obj::Closure { function, .. } => {
                let function = function.clone();
                if let (Some(id), true) = (function.native.get(), self.machine.is_some()) {
                    if let Some(entered) = self.call_machine(id, first, ret)? {
                        return Ok(entered);
                    }
                }
                if args < function.required as usize || args > function.params as usize {
                    return Err(arity_message(
                        &function.name,
                        function.required as usize,
                        function.params as usize,
                        args,
                    )
                    .into());
                }
                if self.frames.len() >= MAX_FRAMES {
                    return Err("too many nested calls, is this recursion endless?".into());
                }
                self.stack
                    .resize(first + function.locals as usize, Value::Undef);
                if function.is_generator {
                    let stack = self.stack.split_off(first);
                    self.stack.truncate(ret);
                    let generator = self.cx.heap.alloc(Obj::Generator(Box::new(Generator {
                        closure: id,
                        state: GeneratorState::Paused,
                        stack,
                        ip: 0,
                    })));
                    self.push(generator);
                    return Ok(false);
                }
                self.frames.push(Frame {
                    function: Some(function),
                    closure: Some(id),
                    ip: 0,
                    base: first,
                    ret,
                    resumed: None,
                });
                Ok(true)
            }
            Obj::Native(native) => {
                let result = native.call(&mut self.cx, &self.stack[first..])?;
                self.stack.truncate(ret);
                self.push(result);
                Ok(false)
            }
            Obj::Type(ty) => {
                if !ty.variants.is_empty() {
                    let message = format!("the enum `{}` cannot be called", ty.name);
                    return Err(message.into());
                }
                if ty.fields.len() != args {
                    let fields = ty.fields.len();
                    return Err(arity_message(&ty.name, fields, fields, args).into());
                }
                let typed = !ty.field_types.is_empty();
                if typed {
                    self.conform_fields(id, first)?;
                }
                let fields = self.stack[first..].into();
                let instance = self.cx.heap.alloc(Obj::Instance { ty: id, fields });
                if let (true, Value::Obj(id)) = (typed, instance) {
                    self.cx.heap.set_address(id);
                }
                self.stack.truncate(ret);
                self.push(instance);
                Ok(false)
            }
            Obj::Bound { receiver, method } => {
                let (receiver, method) = (*receiver, *method);
                self.stack.insert(first, receiver);
                self.call(method, first, ret)
            }
            _ => Err(format!("{} cannot be called", self.cx.a(callee)).into()),
        }
    }

    /// Removes the frame below the newest one, which a tail call replaces.
    fn drop_caller(&mut self) {
        let Some(mut callee) = self.frames.pop() else {
            return;
        };
        if let Some(caller) = self.frames.pop() {
            let locals = self.stack.len() - callee.base;
            self.stack.copy_within(callee.base.., caller.base);
            self.stack.truncate(caller.base + locals);
            callee.base = caller.base;
            callee.ret = caller.ret;
        }
        self.frames.push(callee);
    }

    /// Calls a method. The receiver is on the stack, below the arguments.
    fn invoke(&mut self, name: Symbol, args: usize) -> Step<bool> {
        let at = self.stack.len() - args - 1;
        let receiver = self.stack[at];
        let kind = self.cx.heap.kind(receiver);
        let Value::Obj(id) = receiver else {
            return self.invoke_fallback(name, receiver, at);
        };
        match self.cx.heap.get(id) {
            Obj::Instance { ty, fields } => {
                let ty = self.cx.heap.ty(*ty);
                if let Some(method) = ty.methods.get(&name) {
                    if !method.takes_self {
                        let message = format!(
                            "`{}` has no `self` parameter, call it on the type `{}`",
                            self.cx.symbols.name(name),
                            self.cx.heap.type_name(receiver)
                        );
                        return Err(message.into());
                    }
                    return self.call(method.closure, at, at);
                }
                if let Some(field) = ty.fields.iter().position(|&f| f == name) {
                    return self.call(fields[field], at + 1, at);
                }
                Err(self.no_member(receiver, name).into())
            }
            Obj::Type(ty) => {
                let member = ty.methods.get(&name).map(|m| m.closure);
                match member.or_else(|| ty.variants.get(&name).copied()) {
                    Some(member) => self.call(member, at + 1, at),
                    None => Err(self.no_member(receiver, name).into()),
                }
            }
            Obj::Generator(_) if name == self.next_symbol => {
                if args > 0 {
                    return Err(arity_message("next", 0, 0, args).into());
                }
                let resumed = self.resume(id, ResumedBy::Next, at)?;
                if !resumed {
                    self.stack[at] = Value::Nil;
                }
                Ok(resumed)
            }
            other => {
                // A function stored in a map can be called like a method.
                if let Obj::Map(map) = other {
                    let key = crate::map::Key::Str(self.cx.symbols.name(name).clone());
                    if let Some(value) = map.get(&key) {
                        if self.cx.heap.kind(value) == Kind::Function {
                            return self.call(value, at + 1, at);
                        }
                    }
                }
                let methods = self.methods.get(name.0 as usize);
                match methods.and_then(|kinds| kinds[kind as usize]) {
                    Some(native) => {
                        let result = native.call(&mut self.cx, &self.stack[at..])?;
                        self.stack.truncate(at);
                        self.push(result);
                        Ok(false)
                    }
                    None => self.invoke_fallback(name, receiver, at),
                }
            }
        }
    }

    /// `x.f(y)` means `f(x, y)` if `f` is in the standard library.
    fn invoke_fallback(&mut self, name: Symbol, receiver: Value, at: usize) -> Step<bool> {
        match self.fallbacks.get(name.0 as usize) {
            Some(&Some(global)) => self.call(self.globals[global as usize], at, at),
            _ => Err(self.no_member(receiver, name).into()),
        }
    }

    // --- Generators ---

    /// Continues a generator. Its next value goes to stack index `ret`.
    /// Returns false if it has ended.
    fn resume(&mut self, id: ObjId, by: ResumedBy, ret: usize) -> Step<bool> {
        if self.frames.len() >= MAX_FRAMES {
            return Err("too many nested calls, is this recursion endless?".into());
        }
        let Obj::Generator(generator) = self.cx.heap.get_mut(id) else {
            unreachable!("expected a generator");
        };
        match generator.state {
            GeneratorState::Done => return Ok(false),
            GeneratorState::Running => return Err("this generator is already running".into()),
            GeneratorState::Paused => generator.state = GeneratorState::Running,
        }
        let base = self.stack.len();
        self.stack.append(&mut generator.stack);
        let (closure, ip) = (generator.closure, generator.ip);
        let Obj::Closure { function, .. } = self.cx.heap.get(closure) else {
            unreachable!("expected a closure");
        };
        self.frames.push(Frame {
            function: Some(function.clone()),
            closure: Some(closure),
            ip,
            base,
            ret,
            resumed: Some(Resumed { generator: id, by }),
        });
        Ok(true)
    }

    /// Moves the running frame back into its generator, and gives the value on
    /// top of the stack to whoever resumed it.
    fn pause_generator(&mut self) {
        let value = self.pop();
        let Some(frame) = self.frames.pop() else {
            return;
        };
        let Some(Resumed { generator: id, by }) = frame.resumed else {
            unreachable!("only generators can yield");
        };
        if let Obj::Generator(generator) = self.cx.heap.get_mut(id) {
            generator.state = GeneratorState::Paused;
            generator.ip = frame.ip;
            generator.stack.extend(self.stack.drain(frame.base..));
            // The result of the `yield` expression.
            generator.stack.push(Value::Nil);
        }
        self.stack.truncate(frame.ret);
        if by == ResumedBy::Loop {
            let caller = self
                .frames
                .last()
                .and_then(|f| Some((f.base, f.function.as_ref()?.code[f.ip - 1])));
            if let Some((base, Op::Next { pair, slot, .. })) = caller {
                let at = base + slot as usize + 1;
                let position = self.stack[at];
                if let Value::Int(n) = position {
                    self.stack[at] = Value::Int(n + 1);
                }
                if pair {
                    self.push(position);
                }
            }
        }
        self.push(value);
    }

    // --- Fields and indexes ---

    fn no_member(&self, value: Value, name: Symbol) -> String {
        let wanted = self.cx.symbols.name(name);
        let mut names: Vec<&str> = Vec::new();
        if let Value::Obj(id) = value {
            let ty = match self.cx.heap.get(id) {
                Obj::Instance { ty, .. } => Some(self.cx.heap.ty(*ty)),
                Obj::Type(ty) => Some(&**ty),
                _ => None,
            };
            if let Some(ty) = ty {
                let members = ty.fields.iter().chain(ty.methods.keys());
                names.extend(members.map(|&s| &**self.cx.symbols.name(s)));
            }
        }
        let kind = self.cx.heap.kind(value);
        if kind != Kind::Instance && kind != Kind::Type {
            let methods = NATIVES.iter().filter(|n| n.method_of == Some(kind));
            names.extend(methods.map(|n| n.name));
        }
        let mut message = match value {
            Value::Nil => format!("nil has no field or method `{wanted}`"),
            _ => format!("{} has no field or method `{wanted}`", self.cx.a(value)),
        };
        if let Some(hint) = habits::method_hint(wanted) {
            message.push_str(&format!(", {hint}"));
        } else if let Some(better) = suggest(wanted, names) {
            message.push_str(&format!(", did you mean `{better}`?"));
        }
        message
    }

    /// Looks up a field of an instance, or a key of a map.
    fn entry(&self, value: Value, name: Symbol) -> Option<Value> {
        let Value::Obj(id) = value else { return None };
        match self.cx.heap.get(id) {
            Obj::Instance { ty, fields } => {
                let ty = self.cx.heap.ty(*ty);
                let index = ty.fields.iter().position(|&f| f == name)?;
                Some(fields[index])
            }
            Obj::Map(map) => {
                let name = self.cx.symbols.name(name).clone();
                map.get(&crate::map::Key::Str(name))
            }
            _ => None,
        }
    }

    /// Finds a field at the position where the compiler expects it.
    #[inline(always)]
    fn hinted_field(&self, value: Value, hint: u8, name: Symbol) -> Option<Value> {
        let Value::Obj(id) = value else { return None };
        let Obj::Instance { ty, fields } = self.cx.heap.get(id) else {
            return None;
        };
        let found = self.cx.heap.ty(*ty).fields.get(usize::from(hint));
        (found == Some(&name)).then(|| fields[usize::from(hint)])
    }

    /// Finds an item of a list, unless the index counts from the end.
    #[inline(always)]
    fn quick_item(&self, target: Value, index: Value) -> Option<Value> {
        let (Value::Obj(id), Value::Int(i)) = (target, index) else {
            return None;
        };
        match self.cx.heap.get(id) {
            Obj::List(items) => items.get(i as usize),
            _ => None,
        }
    }

    fn field(&mut self, value: Value, name: Symbol) -> Step<Value> {
        if let Some(found) = self.entry(value, name) {
            return Ok(found);
        }
        if let Value::Obj(id) = value {
            match self.cx.heap.get(id) {
                Obj::Instance { ty, .. } => {
                    if let Some(method) = self.cx.heap.ty(*ty).methods.get(&name) {
                        let method = method.closure;
                        let receiver = value;
                        return Ok(self.cx.heap.alloc(Obj::Bound { receiver, method }));
                    }
                }
                Obj::Type(ty) => {
                    let method = ty.methods.get(&name).map(|m| m.closure);
                    if let Some(member) = method.or_else(|| ty.variants.get(&name).copied()) {
                        return Ok(member);
                    }
                }
                Obj::Map(_) => {
                    let name = self.cx.symbols.name(name);
                    return Err(format!("this map has no key `{name}`").into());
                }
                _ => {}
            }
        }
        Err(self.no_member(value, name).into())
    }

    fn set_field(&mut self, target: Value, hint: u8, name: Symbol, value: Value) -> Step<()> {
        let Value::Obj(id) = target else {
            return Err(format!("cannot set a field of {}", self.cx.a(target)).into());
        };
        let field = match self.cx.heap.get(id) {
            Obj::Instance { ty, .. } => {
                let ty = self.cx.heap.ty(*ty);
                let hint = usize::from(hint);
                let is_right = ty.fields.get(hint) == Some(&name);
                let index = if is_right {
                    Some(hint)
                } else {
                    ty.fields.iter().position(|&f| f == name)
                };
                match index {
                    Some(index) => index,
                    None => return Err(self.no_member(target, name).into()),
                }
            }
            Obj::Map(_) => {
                let text = self.cx.symbols.name(name).clone();
                let key = self.cx.heap.constant_str(&text);
                return self.set_index(target, key, value);
            }
            _ => return Err(format!("cannot set a field of {}", self.cx.a(target)).into()),
        };
        let value = match self.field_type(id, field) {
            Some(ty) => self.conform_field(value, ty, name)?,
            None => value,
        };
        if let Obj::Instance { fields, .. } = self.cx.heap.get_mut(id) {
            fields[field] = value;
        }
        Ok(())
    }

    fn field_type(&self, instance: ObjId, field: usize) -> Option<TypeId> {
        match self.cx.heap.get(instance) {
            Obj::Instance { ty, .. } => self.cx.heap.ty(*ty).field_types.get(field).copied(),
            _ => None,
        }
    }

    fn conform_field(&mut self, value: Value, ty: TypeId, name: Symbol) -> Step<Value> {
        let result = self.cx.conform(value, ty);
        result.map_err(|found| {
            self.wrong_type(
                ty,
                &format!("the field `{}`", self.cx.symbols.name(name)),
                &found,
            )
            .into()
        })
    }

    /// Checks the arguments of a constructor, which start at index `first`.
    fn conform_fields(&mut self, ty: ObjId, first: usize) -> Step<()> {
        for at in first..self.stack.len() {
            let ty = self.cx.heap.ty(ty);
            let (wanted, name) = (ty.field_types[at - first], ty.fields[at - first]);
            self.stack[at] = self.conform_field(self.stack[at], wanted, name)?;
        }
        Ok(())
    }

    fn wrong_type(&self, ty: TypeId, what: &str, found: &str) -> String {
        format!(
            "{what} must be {}, {found}",
            with_article(&self.cx.heap.types.name(ty))
        )
    }

    fn index(&mut self, target: Value, index: Value) -> Step<Value> {
        let Value::Obj(id) = target else {
            return Err(format!("cannot index {}", self.cx.a(target)).into());
        };
        // `items[a..b]` takes a slice.
        if let Value::Obj(index_id) = index {
            if let Obj::Range(range) = self.cx.heap.get(index_id) {
                let range = *range;
                return self.slice(target, range);
            }
        }
        match (self.cx.heap.get(id), index) {
            (Obj::List(items), Value::Int(i)) => {
                match natives::position(i, items.len()).and_then(|at| items.get(at)) {
                    Some(item) => Ok(item),
                    None => Err(natives::out_of_bounds(i, items.len()).into()),
                }
            }
            (Obj::Map(map), _) => {
                let key = self.cx.key(index)?;
                map.get(&key)
                    .ok_or_else(|| format!("this map has no key {}", self.cx.repr(index)).into())
            }
            (Obj::Str(text), Value::Int(i)) => {
                let c = if text.is_ascii() {
                    natives::position(i, text.len()).map(|at| text[at..=at].to_string())
                } else {
                    let len = text.chars().count();
                    let at = natives::position(i, len);
                    at.and_then(|at| text.chars().nth(at)).map(String::from)
                };
                match c {
                    Some(c) => Ok(self.cx.heap.alloc_str(c)),
                    None => Err(natives::out_of_bounds(i, text.chars().count()).into()),
                }
            }
            (Obj::Range(range), Value::Int(i)) => {
                let len = range.len() as usize;
                match natives::position(i, len) {
                    Some(at) => Ok(Value::Int(range.start + at as i64)),
                    None => Err(natives::out_of_bounds(i, len).into()),
                }
            }
            (Obj::List(_) | Obj::Str(_) | Obj::Range(_), _) => Err(format!(
                "{} is indexed by an int or a range, not by {}",
                self.cx.a(target),
                self.cx.a(index)
            )
            .into()),
            _ => Err(format!("cannot index {}", self.cx.a(target)).into()),
        }
    }

    fn slice(&mut self, target: Value, range: Range) -> Step<Value> {
        let bounds = |len: usize| natives::slice_bounds(range.start, range.end, len);
        if let Some(items) = self.cx.heap.as_list(target) {
            let items = items.slice(bounds(items.len()));
            return Ok(self.cx.heap.alloc(Obj::List(items)));
        }
        if let Some(text) = self.cx.heap.as_str(target) {
            let part: String = if text.is_ascii() {
                text[bounds(text.len())].into()
            } else {
                let range = bounds(text.chars().count());
                text.chars().skip(range.start).take(range.len()).collect()
            };
            return Ok(self.cx.heap.alloc_str(part));
        }
        Err(format!("cannot take a slice of {}", self.cx.a(target)).into())
    }

    fn set_index(&mut self, target: Value, index: Value, value: Value) -> Step<()> {
        let fail = |vm: &Self| {
            let target = vm.cx.a(target);
            Err(format!("cannot assign to an index of {target}").into())
        };
        let Value::Obj(id) = target else {
            return fail(self);
        };
        match self.cx.heap.get(id) {
            Obj::List(_) => {
                let Value::Int(i) = index else {
                    let index = self.cx.a(index);
                    return Err(format!("a list is indexed by an int, not by {index}").into());
                };
                let value = self.cx.conform_item(target, value)?;
                if let Obj::List(items) = self.cx.heap.get_mut(id) {
                    match natives::position(i, items.len()) {
                        Some(at) => {
                            items.set(at, value);
                        }
                        None => return Err(natives::out_of_bounds(i, items.len()).into()),
                    }
                }
                Ok(())
            }
            Obj::Map(map) => {
                let key = self.cx.key(index)?;
                let is_new = !map.contains(&key);
                let original = if is_new {
                    self.cx.heap.grew(6 * std::mem::size_of::<Value>());
                    self.cx.stored_key(index)
                } else {
                    index
                };
                if let Obj::Map(map) = self.cx.heap.get_mut(id) {
                    map.insert(key, original, value);
                }
                Ok(())
            }
            _ => fail(self),
        }
    }

    // --- Operators ---

    /// Handles what the fast paths do not: mixed numbers, text, lists, errors
    /// and operators of structs. Returns whether there is a new frame to run.
    #[cold]
    #[inline(never)]
    fn slow_arithmetic(&mut self, op: BinOp) -> Step<bool> {
        let (a, b) = (self.peek(1), self.peek(0));
        let numbers = match (a, b) {
            (Value::Int(a), Value::Int(b)) => Some((a as f64, b as f64)),
            (Value::Int(a), Value::Float(b)) => Some((a as f64, b.get())),
            (Value::Float(a), Value::Int(b)) => Some((a.get(), b as f64)),
            _ => None,
        };
        if let Some((x, y)) = numbers {
            if let (Value::Int(_), Value::Int(b)) = (a, b) {
                match op {
                    BinOp::Div if b == 0 => return Err("division by zero".into()),
                    BinOp::FloorDiv | BinOp::Rem if b == 0 => return Err("division by zero".into()),
                    BinOp::Div => {}
                    BinOp::Pow if b < 0 => return Err(NEGATIVE_POWER.into()),
                    _ => {
                        let error = OVERFLOW;
                        return Err(error.into());
                    }
                }
            }
            let result = match op {
                BinOp::Add => x + y,
                BinOp::Sub => x - y,
                BinOp::Mul => x * y,
                BinOp::Div => x / y,
                BinOp::FloorDiv => (x / y).floor(),
                BinOp::Rem => float_rem(x, y),
                _ => float_pow(x, y),
            };
            self.replace2(Value::float(result));
            return Ok(false);
        }

        if let Value::Obj(id) = a {
            if let Obj::Instance { ty, .. } = self.cx.heap.get(id) {
                let name = match op {
                    BinOp::Add => self.operators.add,
                    BinOp::Sub => self.operators.sub,
                    BinOp::Mul => self.operators.mul,
                    BinOp::Div => self.operators.div,
                    BinOp::FloorDiv => self.operators.floor_div,
                    BinOp::Rem => self.operators.rem,
                    _ => self.operators.pow,
                };
                if let Some(method) = self.cx.heap.ty(*ty).methods.get(&name) {
                    let first = self.stack.len() - 2;
                    return self.call(method.closure, first, first);
                }
            }
        }

        let result = match op {
            BinOp::Add => self.concatenate(a, b),
            BinOp::Mul => self.repeat(a, b)?,
            _ => None,
        };
        if let Some(result) = result {
            self.replace2(result);
            return Ok(false);
        }

        let (left, right) = (self.cx.a(a), self.cx.a(b));
        let mut message = match op {
            BinOp::Add => format!("cannot add {right} to {left}"),
            BinOp::Sub => format!("cannot subtract {right} from {left}"),
            BinOp::Mul => format!("cannot multiply {left} by {right}"),
            BinOp::Pow => format!("cannot raise {left} to the power of {right}"),
            _ => format!("cannot divide {left} by {right}"),
        };
        let has_text = self.cx.heap.as_str(a).is_some() || self.cx.heap.as_str(b).is_some();
        if op == BinOp::Add && has_text {
            message.push_str(", put values in text with \"{value}\"");
        }
        Err(message.into())
    }

    fn concatenate(&mut self, a: Value, b: Value) -> Option<Value> {
        let heap = &mut self.cx.heap;
        if let (Some(a), Some(b)) = (heap.as_str(a), heap.as_str(b)) {
            let text = [&**a, &**b].concat();
            return Some(heap.alloc_str(text));
        }
        let mut items = heap.as_list(a)?.copy();
        items.extend(heap.as_list(b)?);
        Some(heap.alloc(Obj::List(items)))
    }

    fn repeat(&mut self, a: Value, b: Value) -> Step<Option<Value>> {
        let (content, times) = match (a, b) {
            (content @ Value::Obj(_), Value::Int(n)) | (Value::Int(n), content @ Value::Obj(_)) => {
                (content, n)
            }
            _ => return Ok(None),
        };
        let heap = &mut self.cx.heap;
        if let Some(text) = heap.as_str(content) {
            let times = times.max(0) as usize;
            let len = text.len().checked_mul(times);
            if len.is_none_or(|len| len > natives::MAX_REPEAT) {
                return Err("this string is too long".into());
            }
            let text = text.repeat(times);
            return Ok(Some(heap.alloc_str(text)));
        }
        let Some(items) = heap.as_list(content) else {
            return Ok(None);
        };
        let items = natives::repeat_list(items, times)?;
        Ok(Some(heap.alloc(Obj::List(items))))
    }

    #[cold]
    fn ordered(&self, order: Order, a: Value, b: Value) -> Step<bool> {
        let op = match order {
            Order::Less => BinOp::Lt,
            Order::LessOrEqual => BinOp::Le,
            Order::Greater => BinOp::Gt,
            Order::GreaterOrEqual => BinOp::Ge,
        };
        self.compares(op, a, b)
    }

    fn compares(&self, op: BinOp, a: Value, b: Value) -> Step<bool> {
        Ok(match op {
            BinOp::Eq => self.cx.equals(a, b),
            BinOp::Ne => !self.cx.equals(a, b),
            BinOp::In => natives::contains(&self.cx, b, a)?,
            BinOp::NotIn => !natives::contains(&self.cx, b, a)?,
            _ => {
                let order = self.cx.compare(a, b)?;
                match op {
                    BinOp::Lt => order.is_lt(),
                    BinOp::Le => order.is_le(),
                    BinOp::Gt => order.is_gt(),
                    _ => order.is_ge(),
                }
            }
        })
    }

    // --- Types ---

    fn create_type(&mut self, template: &TypeTemplate) {
        let heap = &mut self.cx.heap;
        let methods: crate::symbol::SymbolMap<Method> = template
            .methods
            .iter()
            .map(|(name, function, takes_self)| {
                let closure = heap.alloc(Obj::Closure {
                    function: function.clone(),
                    captures: Box::new([]),
                });
                let method = Method {
                    closure,
                    takes_self: *takes_self,
                };
                (*name, method)
            })
            .collect();

        let mut parent = None;
        if template.is_enum {
            let value = heap.alloc(Obj::Type(Box::new(Type {
                name: template.name.clone(),
                parent: None,
                fields: Vec::new(),
                field_types: Vec::new(),
                global: template.type_global,
                methods: methods.clone(),
                variants: Default::default(),
            })));
            self.globals[template.global as usize] = value;
            self.globals[template.type_global as usize] = value;
            if let Value::Obj(id) = value {
                parent = Some(id);
            }
        }
        for variant in &template.variants {
            let ty = heap.alloc(Obj::Type(Box::new(Type {
                name: variant.name.clone(),
                parent,
                fields: variant.fields.clone(),
                field_types: variant.field_types.clone(),
                global: variant.type_global,
                methods: methods.clone(),
                variants: Default::default(),
            })));
            let Value::Obj(ty_id) = ty else { continue };
            // A variant without fields has only one value, so use that.
            let value = if template.is_enum && variant.fields.is_empty() {
                heap.alloc(Obj::Instance {
                    ty: ty_id,
                    fields: Box::new([]),
                })
            } else {
                ty
            };
            self.globals[variant.type_global as usize] = ty;
            self.globals[variant.value_global as usize] = value;
            if let Some(parent) = parent {
                if let Obj::Type(parent) = heap.get_mut(parent) {
                    parent.variants.insert(variant.symbol, value);
                }
            }
        }
    }
}

/// Keeps the compiler from turning a jump into a conditional move. The processor
/// can guess which way a jump goes and run ahead. With a conditional move it has
/// to wait for the condition before it knows the next instruction.
#[cold]
#[inline(never)]
fn unlikely() {}

/// Division that rounds down, so that `a == a // b * b + a % b`.
fn floor_div(a: i64, b: i64) -> Option<i64> {
    let quotient = a.checked_div(b)?;
    let inexact = a % b != 0;
    Some(quotient - i64::from(inexact && (a < 0) != (b < 0)))
}

/// A remainder with the sign of the divisor.
fn floor_rem(a: i64, b: i64) -> Option<i64> {
    if b == 0 {
        return None;
    }
    // The remainder fits even when the quotient does not.
    let rem = a.wrapping_rem(b);
    Some(if rem != 0 && (rem < 0) != (b < 0) {
        rem + b
    } else {
        rem
    })
}

pub fn float_rem(a: f64, b: f64) -> f64 {
    let rem = a % b;
    if rem != 0.0 && (rem < 0.0) != (b < 0.0) {
        rem + b
    } else {
        rem
    }
}

/// Squares are so common that they are worth a shortcut.
pub fn float_pow(a: f64, b: f64) -> f64 {
    if b == 2.0 {
        a * a
    } else {
        a.powf(b)
    }
}

pub fn int_pow(a: i64, b: i64) -> Option<i64> {
    a.checked_pow(u32::try_from(b).ok()?)
}
