//! The syntax tree produced by the parser.

use std::collections::HashSet;
use std::rc::Rc;

use crate::diagnostic::Span;

pub type Name = Rc<str>;

#[derive(Clone, Debug)]
pub struct Ident {
    pub name: Name,
    pub span: Span,
}

#[derive(Debug)]
pub struct Program {
    pub body: Block,
    /// Names mentioned inside any function of the program.
    pub inner_names: HashSet<Name>,
}

#[derive(Debug)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

#[derive(Debug)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug)]
pub enum StmtKind {
    Let {
        pattern: Pattern,
        mutable: bool,
        ty: Option<TypeExpr>,
        value: Expr,
    },
    Fn(FnDecl),
    Type(TypeDecl),
    Import {
        path: Name,
        path_span: Span,
        alias: Ident,
    },
    Test {
        name: Name,
        body: FnDecl,
    },
    Assert {
        condition: Expr,
        message: Option<Expr>,
    },
    Expr(Expr),
}

#[derive(Debug)]
pub struct FnDecl {
    pub name: Option<Ident>,
    pub params: Vec<Param>,
    /// The type after `->`.
    pub returns: Option<TypeExpr>,
    pub body: Block,
    pub is_generator: bool,
    /// Declared with `fast fn`, so it has to run as machine code.
    pub is_fast: bool,
    /// Names mentioned by functions nested in this one. A `var` whose name is
    /// in this set might be shared with a closure, so it has to live on the
    /// heap.
    pub inner_names: HashSet<Name>,
    pub span: Span,
}

#[derive(Debug)]
pub struct Param {
    /// For a pattern, a name that no program can contain.
    pub ident: Ident,
    /// `fn([x, y]) => ...` takes its argument apart.
    pub pattern: Option<Pattern>,
    pub ty: Option<TypeExpr>,
    pub default: Option<Expr>,
}

/// A `struct` has one variant that shares its name. An `enum` has any number.
#[derive(Debug)]
pub struct TypeDecl {
    pub name: Ident,
    pub is_enum: bool,
    pub variants: Vec<VariantDecl>,
    pub methods: Vec<FnDecl>,
}

#[derive(Debug)]
pub struct VariantDecl {
    pub name: Ident,
    pub fields: Vec<FieldDecl>,
}

#[derive(Debug)]
pub struct FieldDecl {
    pub ident: Ident,
    pub ty: Option<TypeExpr>,
}

/// A type that a program writes down, as in `n: int`.
#[derive(Clone, Debug)]
pub struct TypeExpr {
    pub kind: TypeExprKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum TypeExprKind {
    Name(TypePath),
    /// `[float]`
    List(Box<TypeExpr>),
    /// `string?`, which also allows `nil`.
    Optional(Box<TypeExpr>),
}

#[derive(Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug)]
pub enum ExprKind {
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(Name),
    Interpolation(Vec<Expr>),
    Ident(Name),
    List(Vec<Expr>),
    Map(Vec<(Expr, Expr)>),
    Range {
        start: Box<Expr>,
        end: Box<Expr>,
        inclusive: bool,
    },
    Neg(Box<Expr>),
    Not(Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Call(Box<Expr>, Vec<Expr>),
    Method(Box<Expr>, Ident, Vec<Expr>),
    Field(Box<Expr>, Ident),
    Index(Box<Expr>, Box<Expr>),
    Assign {
        target: Box<Expr>,
        op: Option<BinOp>,
        value: Box<Expr>,
    },
    If {
        condition: Box<Expr>,
        then: Block,
        otherwise: Option<Box<Expr>>,
    },
    Match(Box<Expr>, Vec<Arm>),
    Block(Block),
    While(Box<Expr>, Block),
    For {
        patterns: Vec<Pattern>,
        iterable: Box<Expr>,
        body: Block,
    },
    Lambda(Box<FnDecl>),
    Try {
        body: Block,
        name: Option<Ident>,
        handler: Block,
    },
    Throw(Box<Expr>),
    Return(Option<Box<Expr>>),
    Yield(Option<Box<Expr>>),
    Break,
    Continue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Rem,
    Pow,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    NotIn,
}

impl BinOp {
    pub fn text(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::FloorDiv => "//",
            BinOp::Rem => "%",
            BinOp::Pow => "**",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::In => "in",
            BinOp::NotIn => "not in",
        }
    }
}

#[derive(Debug)]
pub struct Arm {
    pub pattern: Pattern,
    pub guard: Option<Expr>,
    pub body: Expr,
}

#[derive(Debug)]
pub struct Pattern {
    pub kind: PatternKind,
    pub span: Span,
}

#[derive(Debug)]
pub enum PatternKind {
    Wildcard,
    Bind(Name),
    Literal(Expr),
    Range {
        start: Expr,
        end: Expr,
        inclusive: bool,
    },
    /// `[a, b, ..rest, z]`
    List {
        before: Vec<Pattern>,
        /// `None` without a `..`, `Some(None)` for a bare `..`.
        rest: Option<Option<Ident>>,
        after: Vec<Pattern>,
    },
    Map(Vec<(Name, Pattern)>),
    /// `Circle(r)`, or just `Circle` to ignore the fields.
    Variant(TypePath, Option<Vec<Pattern>>),
    Or(Vec<Pattern>),
}

/// A type, which may be in another module: `Circle` or `shapes.Circle`.
#[derive(Clone, Debug)]
pub struct TypePath {
    pub module: Option<Ident>,
    pub name: Ident,
}

impl Pattern {
    /// Whether the pattern matches every value.
    pub fn is_irrefutable(&self) -> bool {
        match &self.kind {
            PatternKind::Wildcard | PatternKind::Bind(_) => true,
            PatternKind::Or(options) => options.iter().any(Pattern::is_irrefutable),
            _ => false,
        }
    }

    /// Calls `f` with the name and span of every variable the pattern binds.
    pub fn each_binding(&self, f: &mut impl FnMut(&Name, Span)) {
        match &self.kind {
            PatternKind::Bind(name) => f(name, self.span),
            PatternKind::List {
                before,
                rest,
                after,
            } => {
                before.iter().for_each(|p| p.each_binding(f));
                if let Some(Some(rest)) = rest {
                    f(&rest.name, rest.span);
                }
                after.iter().for_each(|p| p.each_binding(f));
            }
            PatternKind::Map(entries) => entries.iter().for_each(|(_, p)| p.each_binding(f)),
            PatternKind::Variant(_, Some(fields)) => {
                fields.iter().for_each(|p| p.each_binding(f));
            }
            PatternKind::Or(options) => options.iter().for_each(|p| p.each_binding(f)),
            _ => {}
        }
    }
}
