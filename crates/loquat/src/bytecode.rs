//! The instructions that the compiler emits and the virtual machine runs.

use std::cell::Cell;
use std::collections::HashMap;
use std::fmt::Write;
use std::rc::Rc;

use crate::ast::BinOp;
use crate::diagnostic::{Source, Span};
use crate::symbol::{Symbol, Symbols};
use crate::types::TypeId;
use crate::value::Value;

/// One instruction. "Pushes" and "pops" refer to the value stack.
///
/// Every function owns a fixed block of local slots at the bottom of its part
/// of the stack, and temporaries live above it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    Const(u32),
    Int(i32),
    Nil,
    Bool(bool),
    Pop,
    Dup,
    /// Duplicates the top two values.
    Dup2,

    GetLocal(u32),
    SetLocal(u32),
    /// Puts the top value in a fresh cell, and the cell in a local.
    NewCell(u32),
    /// Like `NewCell`, for a variable that gets its value later.
    EmptyCell(u32),
    GetCell(u32),
    SetCell(u32),
    GetCapture(u32),
    GetCaptureCell(u32),
    SetCaptureCell(u32),
    GetGlobal(u32),
    SetGlobal(u32),

    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Rem,
    Pow,
    /// Adds a constant to the top value.
    AddInt(i32),
    SubInt(i32),
    /// Adds a constant to a local, without using the stack.
    IncLocal {
        slot: u16,
        by: i32,
    },
    /// Adds one local to another, if both are integers or both are floats, and
    /// skips the next three instructions. They do the same for other values.
    QuickAdd {
        slot: u16,
        from: u32,
    },
    /// Like `Add` and so on, with a local on the right.
    AddLocal(u32),
    SubLocal(u32),
    MulLocal(u32),
    Neg,
    Not,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    NotIn,

    Jump(u32),
    /// A jump to the start of a loop, where garbage may be collected.
    JumpBack(u32),
    JumpIfFalse(u32),
    JumpIfTrue(u32),
    /// Jumps and keeps the value if it is false, and pops it otherwise.
    And(u32),
    /// Jumps and keeps the value if it is true, and pops it otherwise.
    Or(u32),
    /// Compares the top two values, and jumps if the result is false.
    JumpIfNotEq(u32),
    JumpIfNotNe(u32),
    JumpIfNotLt(u32),
    JumpIfNotLe(u32),
    JumpIfNotGt(u32),
    JumpIfNotGe(u32),
    /// Compares two locals, and skips the next instruction if the result is
    /// true. That instruction is a jump, so together they are one test.
    SkipIfLocals {
        order: Order,
        left: u16,
        right: u32,
    },
    /// The same for a local and a constant.
    SkipIfInt {
        order: Order,
        left: u16,
        right: i32,
    },

    Call(u32),
    /// A call in tail position, which replaces the current frame.
    TailCall(u32),
    Invoke {
        args: u8,
        name: Symbol,
    },
    Return,
    Yield,
    Throw,
    Closure(u32),
    /// Jumps if the caller passed a value for the parameter.
    JumpIfPassed {
        slot: u16,
        target: u32,
    },

    /// Checks that a parameter has its type. Turns an int into a float where a
    /// float is wanted.
    CheckParam {
        slot: u8,
        ty: TypeId,
        name: Symbol,
    },
    /// The same for the top value, which is about to go into a variable.
    CheckValue {
        ty: TypeId,
        name: Symbol,
    },
    /// The same for the top value, which is about to be returned.
    CheckResult(TypeId),

    List(u32),
    Map(u32),
    Range {
        inclusive: bool,
    },
    /// Joins values into a string.
    Interpolate(u32),
    GetField {
        hint: u8,
        name: Symbol,
    },
    SetField {
        hint: u8,
        name: Symbol,
    },
    /// Pushes a field of a local.
    FieldOfLocal {
        slot: u16,
        hint: u8,
        name: Symbol,
    },
    GetIndex,
    /// Replaces the top value with its item at the index in a local.
    IndexByLocal(u32),
    SetIndex,
    Type(u32),

    /// Starts a loop: pops the iterable into `slot`, and its position into the
    /// slot after it.
    Iterate(u32),
    /// Pushes the next item, or jumps when there is none. With `pair`, pushes
    /// the index or key first.
    Next {
        pair: bool,
        slot: u16,
        exit: u32,
    },

    /// Pushes whether a local is an instance of the type in a global.
    IsType {
        slot: u16,
        global: u32,
    },
    /// Pushes whether a local is a list with this length, or at least it.
    IsList {
        slot: u16,
        exact: bool,
        len: u32,
    },
    /// Pushes whether a local has a key or field.
    HasKey {
        slot: u16,
        name: Symbol,
    },
    /// Pops both ends, and pushes whether a local lies between them.
    InRange {
        slot: u16,
        inclusive: bool,
    },
    /// Pushes a field of an instance by position.
    FieldAt {
        slot: u16,
        index: u32,
    },
    /// Pushes an item of a list. A negative index counts from the end.
    ItemAt {
        slot: u16,
        index: i32,
    },
    /// Pushes the value of a key or field.
    KeyAt {
        slot: u16,
        name: Symbol,
    },
    /// Pushes the items without the first `before` and the last `after`.
    RestAt {
        slot: u16,
        before: u16,
        after: u16,
    },
    /// Fails, because no pattern matches the value in a local.
    NoMatch(u32),

    /// Pops a value, and fails if it is false.
    Assert,
    /// Pops two values, and fails if they do not compare as expected.
    AssertCompare(BinOp),
    /// Pops a message, and fails with it.
    AssertFail,
}

const _: () = assert!(std::mem::size_of::<Op>() == 8);

/// An order that a comparison accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
}

impl Order {
    #[inline(always)]
    pub fn accepts<T: PartialOrd>(self, a: &T, b: &T) -> bool {
        match self {
            Order::Less => a < b,
            Order::LessOrEqual => a <= b,
            Order::Greater => a > b,
            Order::GreaterOrEqual => a >= b,
        }
    }
}

/// A range of instructions whose errors are handled at `target`.
#[derive(Clone, Copy, Debug)]
pub struct Handler {
    pub start: u32,
    pub end: u32,
    pub target: u32,
    /// How many temporaries to keep on the stack.
    pub height: u32,
}

/// Where a closure finds a variable when it is created.
#[derive(Clone, Copy, Debug)]
pub enum CaptureFrom {
    Local(u32),
    /// A variable that the surrounding function captured itself.
    Capture(u32),
}

#[derive(Debug)]
pub struct TypeTemplate {
    pub name: Rc<str>,
    pub is_enum: bool,
    pub variants: Vec<VariantTemplate>,
    pub methods: Vec<(Symbol, Rc<Function>, bool)>,
    /// The global that programs use to refer to the type.
    pub global: u32,
    /// The global that patterns use.
    pub type_global: u32,
}

#[derive(Debug)]
pub struct VariantTemplate {
    pub name: Rc<str>,
    pub symbol: Symbol,
    pub fields: Vec<Symbol>,
    pub field_types: Vec<TypeId>,
    /// The global that programs use: a constructor, or a value if the variant
    /// has no fields.
    pub value_global: u32,
    /// The global that patterns use.
    pub type_global: u32,
}

#[derive(Debug)]
pub struct Function {
    pub name: Rc<str>,
    pub source: Rc<Source>,
    /// The number of parameters without a default.
    pub required: u32,
    pub params: u32,
    pub locals: u32,
    pub is_generator: bool,
    /// The typed form of the function, if it can run as machine code.
    pub native: Cell<Option<u32>>,
    pub code: Vec<Op>,
    /// The source of each instruction.
    pub spans: Vec<Span>,
    pub constants: Vec<Value>,
    pub functions: Vec<(Rc<Function>, Vec<CaptureFrom>)>,
    pub types: Vec<TypeTemplate>,
    /// Innermost first.
    pub handlers: Vec<Handler>,
}

impl Function {
    pub fn handler_for(&self, ip: usize) -> Option<Handler> {
        let ip = ip as u32;
        self.handlers
            .iter()
            .copied()
            .find(|h| (h.start..h.end).contains(&ip))
    }

    /// Lists the instructions of this function and of the ones inside it.
    pub fn disassemble(&self, names: &Names, show: &dyn Fn(Value) -> String) -> String {
        let symbols = names.symbols;
        let mut out = format!(
            "== {} ({} params, {} locals) ==\n",
            self.name, self.params, self.locals
        );
        let mut last_line = 0;
        for (i, op) in self.code.iter().enumerate() {
            let (line, _) = self.source.position(self.spans[i].start);
            let shown = if line == last_line {
                "|".to_string()
            } else {
                line.to_string()
            };
            last_line = line;
            let _ = write!(out, "{i:04} {shown:>4}  ");
            let text = match *op {
                Op::Const(c) => format!("Const {}", show(self.constants[c as usize])),
                Op::GetGlobal(slot) => format!("GetGlobal {}", names.global(slot)),
                Op::SetGlobal(slot) => format!("SetGlobal {}", names.global(slot)),
                Op::GetField { name, .. } => format!("GetField .{}", symbols.name(name)),
                Op::SetField { name, .. } => format!("SetField .{}", symbols.name(name)),
                Op::FieldOfLocal { slot, name, .. } => {
                    format!("FieldOfLocal {slot} .{}", symbols.name(name))
                }
                Op::SkipIfLocals { order, left, right } => {
                    format!("SkipIf local {left} {order:?} local {right}")
                }
                Op::SkipIfInt { order, left, right } => {
                    format!("SkipIf local {left} {order:?} {right}")
                }
                Op::Invoke { args, name } => {
                    format!("Invoke .{} with {args} args", symbols.name(name))
                }
                Op::HasKey { slot, name } => format!("HasKey local {slot} .{}", symbols.name(name)),
                Op::KeyAt { slot, name } => format!("KeyAt local {slot} .{}", symbols.name(name)),
                Op::Closure(f) => format!("Closure {}", self.functions[f as usize].0.name),
                Op::Type(t) => format!("Type {}", self.types[t as usize].name),
                Op::IncLocal { slot, by } => format!("IncLocal {slot} by {by}"),
                other => plain_text(&format!("{other:?}")),
            };
            let _ = writeln!(out, "{text}");
        }
        for handler in &self.handlers {
            let _ = writeln!(
                out,
                "     errors in {:04}..{:04} go to {:04}",
                handler.start, handler.end, handler.target
            );
        }
        let methods = self.types.iter().flat_map(|t| &t.methods);
        let nested = self.functions.iter().map(|(f, _)| f);
        for function in nested.chain(methods.map(|(_, f, _)| f)) {
            out.push('\n');
            out.push_str(&function.disassemble(names, show));
        }
        out
    }
}

/// What [`Function::disassemble`] needs to show names instead of numbers.
pub struct Names<'a> {
    pub symbols: &'a Symbols,
    /// By slot.
    pub globals: HashMap<u32, &'a str>,
}

impl Names<'_> {
    fn global(&self, slot: u32) -> String {
        match self.globals.get(&slot) {
            Some(name) => name.to_string(),
            None => slot.to_string(),
        }
    }
}

/// Turns `Jump(12)` into `Jump 12`, and drops the braces of named fields.
fn plain_text(debug: &str) -> String {
    debug
        .replace(['(', '{'], " ")
        .replace([')', '}'], "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
