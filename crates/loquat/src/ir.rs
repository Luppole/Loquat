//! The typed form of functions that can run as machine code.
//!
//! [`lower`](crate::lower) makes it from the syntax tree of functions with type
//! annotations. Every conversion is explicit here, and every operation has
//! operands of known types, so a code generator has no decisions left to make.

use std::rc::Rc;

use crate::ast::{BinOp, Name};
use crate::diagnostic::{Source, Span};
use crate::types::TypeId;

/// The type of an expression that never has a value, such as `return`.
pub const NEVER: TypeId = TypeId(u16::MAX);

pub type VarId = u32;
/// The index of a function in [`Code::functions`].
pub type FuncId = u32;

/// All functions that can run as machine code.
#[derive(Debug, Default)]
pub struct Code {
    /// Empty while the function is not ready, and if it has to be interpreted.
    pub functions: Vec<Option<Rc<Function>>>,
}

#[derive(Debug)]
pub struct Function {
    pub name: Name,
    pub source: Rc<Source>,
    /// The parameters are the first variables.
    pub params: usize,
    /// The type of every variable.
    pub vars: Vec<TypeId>,
    pub returns: TypeId,
    pub body: Expr,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub ty: TypeId,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
    Var(VarId),
    /// Converts an int.
    ToFloat(Box<Expr>),
    Neg(Box<Expr>),
    Not(Box<Expr>),
    /// Arithmetic or a comparison of two ints, two floats or two bools.
    Binary(BinOp, Box<Expr>, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Call(FuncId, Vec<Expr>),
    Builtin(Builtin, Vec<Expr>),
    List(Vec<Expr>),
    /// A list without items. Its type is that of the variable it goes into.
    EmptyFor(VarId),
    Index(Box<Expr>, Box<Expr>),
    /// Makes an instance of the struct that is the type of the expression.
    New(Vec<Expr>),
    Field(Box<Expr>, usize),
    /// The value is that of the last expression. Without one it is `nil`.
    Block(Vec<Expr>),
    If(Box<Expr>, Box<Expr>, Option<Box<Expr>>),
    /// Gives a variable its first value, or another one.
    Set(VarId, Box<Expr>),
    /// `list[index] = value`, or `list[index] += value` with an operator.
    SetIndex {
        list: Box<Expr>,
        index: Box<Expr>,
        op: Option<BinOp>,
        value: Box<Expr>,
    },
    SetField {
        object: Box<Expr>,
        field: usize,
        op: Option<BinOp>,
        value: Box<Expr>,
    },
    While(Box<Expr>, Box<Expr>),
    /// Counts from `start` up to `end`.
    ForRange {
        var: VarId,
        start: Box<Expr>,
        end: Box<Expr>,
        inclusive: bool,
        step: Option<Box<Expr>>,
        body: Box<Expr>,
    },
    ForList {
        index: VarId,
        item: VarId,
        list: Box<Expr>,
        body: Box<Expr>,
    },
    Return(Option<Box<Expr>>),
    Break,
    Continue,
    /// Fails with a message.
    Fail(Rc<str>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Builtin {
    Sqrt,
    Sin,
    Cos,
    Tan,
    Exp,
    Log,
    Atan2,
    Floor,
    Ceil,
    Round,
    Abs,
    Min,
    Max,
    /// Converts a float or a bool to an int.
    ToInt,
    BitAnd,
    BitOr,
    BitXor,
    ShiftLeft,
    ShiftRight,
    Random,
    RandomInt,

    // Lists. The list is the first argument.
    Len,
    Push,
    Pop,
    Insert,
    Remove,
    Clear,
    Copy,
    Reverse,
    Extend,
    Contains,
    Sum,
    Smallest,
    Largest,
    Sort,
    Concat,
    Repeat,
    /// A list, the start and the end.
    Slice,
}

impl Expr {
    /// Calls `f` for every direct part of this expression.
    pub fn each_part<'a>(&'a self, f: &mut dyn FnMut(&'a Expr)) {
        match &self.kind {
            ExprKind::Nil
            | ExprKind::Bool(_)
            | ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Var(_)
            | ExprKind::EmptyFor(_)
            | ExprKind::Return(None)
            | ExprKind::Break
            | ExprKind::Continue
            | ExprKind::Fail(_) => {}
            ExprKind::ToFloat(a)
            | ExprKind::Neg(a)
            | ExprKind::Not(a)
            | ExprKind::Field(a, _)
            | ExprKind::Set(_, a)
            | ExprKind::Return(Some(a)) => f(a),
            ExprKind::Binary(_, a, b)
            | ExprKind::And(a, b)
            | ExprKind::Or(a, b)
            | ExprKind::Index(a, b)
            | ExprKind::While(a, b) => {
                f(a);
                f(b);
            }
            ExprKind::Call(_, all)
            | ExprKind::Builtin(_, all)
            | ExprKind::List(all)
            | ExprKind::New(all)
            | ExprKind::Block(all) => all.iter().for_each(f),
            ExprKind::If(condition, then, otherwise) => {
                f(condition);
                f(then);
                if let Some(otherwise) = otherwise {
                    f(otherwise);
                }
            }
            ExprKind::SetIndex {
                list, index, value, ..
            } => {
                f(list);
                f(index);
                f(value);
            }
            ExprKind::SetField { object, value, .. } => {
                f(object);
                f(value);
            }
            ExprKind::ForRange {
                start,
                end,
                step,
                body,
                ..
            } => {
                f(start);
                f(end);
                if let Some(step) = step {
                    f(step);
                }
                f(body);
            }
            ExprKind::ForList { list, body, .. } => {
                f(list);
                f(body);
            }
        }
    }
}
