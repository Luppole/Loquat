//! Runtime values, and the objects that values can refer to.

use std::rc::Rc;

use crate::bytecode::Function;
use crate::heap::Heap;
use crate::list::List;
use crate::map::Map;
use crate::natives::Native;
use crate::symbol::{Symbol, SymbolMap};
use crate::types::TypeId;

/// The index of an object on the [`Heap`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ObjId(pub u64);

/// A value that fits in a variable. Copying one never touches the heap.
///
/// Every payload is a 64-bit integer, even that of a float. This lets Rust pass
/// and copy values as two integers in registers. Otherwise it copies all 16
/// bytes at once, which is slow for values that were just written in two parts.
#[derive(Clone, Copy, Debug)]
pub enum Value {
    /// Marks a variable that has no value yet. Programs never see it.
    Undef,
    Nil,
    False,
    True,
    Int(i64),
    Float(Float),
    Obj(ObjId),
}

/// A float, stored as its bits.
#[derive(Clone, Copy)]
pub struct Float(u64);

impl Float {
    #[inline]
    pub fn get(self) -> f64 {
        f64::from_bits(self.0)
    }
}

impl std::fmt::Debug for Float {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        self.get().fmt(f)
    }
}

impl Value {
    #[inline]
    pub fn float(n: f64) -> Value {
        Value::Float(Float(n.to_bits()))
    }

    #[inline]
    pub fn bool(b: bool) -> Value {
        if b {
            Value::True
        } else {
            Value::False
        }
    }

    #[inline]
    pub fn as_int(self) -> Option<i64> {
        match self {
            Value::Int(n) => Some(n),
            _ => None,
        }
    }

    #[inline]
    pub fn as_float(self) -> Option<f64> {
        match self {
            Value::Float(n) => Some(n.get()),
            _ => None,
        }
    }

    #[inline]
    pub fn as_bool(self) -> Option<bool> {
        match self {
            Value::True => Some(true),
            Value::False => Some(false),
            _ => None,
        }
    }

    pub fn same_object(self, other: Value) -> bool {
        matches!((self, other), (Value::Obj(a), Value::Obj(b)) if a == b)
    }

    #[inline]
    pub fn is_truthy(self) -> bool {
        !matches!(self, Value::Nil | Value::False)
    }

    #[inline]
    pub fn is_undef(self) -> bool {
        matches!(self, Value::Undef)
    }
}

#[derive(Debug)]
pub enum Obj {
    /// An unused slot, linked to the next unused one.
    Free(Option<u32>),
    Str(Rc<str>),
    List(List),
    Map(Box<Map>),
    Range(Range),
    Closure {
        function: Rc<Function>,
        captures: Box<[Value]>,
    },
    Native(&'static Native),
    /// A variable shared between closures.
    Cell(Value),
    Type(Box<Type>),
    Instance {
        ty: ObjId,
        fields: Box<[Value]>,
    },
    /// A method together with the value it was taken from.
    Bound {
        receiver: Value,
        method: Value,
    },
    Generator(Box<Generator>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub start: i64,
    /// The first integer after the range.
    pub end: i64,
}

impl Range {
    pub fn len(self) -> i64 {
        self.end.saturating_sub(self.start).max(0)
    }

    pub fn is_empty(self) -> bool {
        self.len() == 0
    }
}

/// A struct, an enum, or one variant of an enum.
#[derive(Debug)]
pub struct Type {
    pub name: Rc<str>,
    /// The enum that a variant belongs to.
    pub parent: Option<ObjId>,
    pub fields: Vec<Symbol>,
    /// The type of each field, or nothing if all of them can hold anything.
    pub field_types: Vec<TypeId>,
    /// The global that patterns and annotations know the type by.
    pub global: u32,
    pub methods: SymbolMap<Method>,
    /// The variants of an enum, by name.
    pub variants: SymbolMap<Value>,
}

#[derive(Clone, Copy, Debug)]
pub struct Method {
    pub closure: Value,
    /// Whether the first parameter is `self`.
    pub takes_self: bool,
}

#[derive(Debug)]
pub struct Generator {
    pub closure: ObjId,
    pub state: GeneratorState,
    /// The part of the value stack that belongs to the paused call.
    pub stack: Vec<Value>,
    pub ip: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeneratorState {
    Paused,
    Running,
    Done,
}

/// The kind of a value, as far as built-in methods are concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Nil,
    Bool,
    Int,
    Float,
    Str,
    List,
    Map,
    Range,
    Function,
    Type,
    Instance,
    Generator,
}

impl Kind {
    pub const COUNT: usize = Kind::Generator as usize + 1;

    pub fn name(self) -> &'static str {
        match self {
            Kind::Nil => "nil",
            Kind::Bool => "bool",
            Kind::Int => "int",
            Kind::Float => "float",
            Kind::Str => "string",
            Kind::List => "list",
            Kind::Map => "map",
            Kind::Range => "range",
            Kind::Function => "function",
            Kind::Type => "type",
            Kind::Instance => "instance",
            Kind::Generator => "generator",
        }
    }
}

impl Heap {
    pub fn kind(&self, value: Value) -> Kind {
        match value {
            Value::Undef | Value::Nil => Kind::Nil,
            Value::True | Value::False => Kind::Bool,
            Value::Int(_) => Kind::Int,
            Value::Float(_) => Kind::Float,
            Value::Obj(id) => match self.get(id) {
                Obj::Str(_) => Kind::Str,
                Obj::List(_) => Kind::List,
                Obj::Map(_) => Kind::Map,
                Obj::Range(_) => Kind::Range,
                Obj::Closure { .. } | Obj::Native(_) | Obj::Bound { .. } => Kind::Function,
                Obj::Type(_) => Kind::Type,
                Obj::Instance { .. } => Kind::Instance,
                Obj::Generator(_) => Kind::Generator,
                Obj::Cell(_) | Obj::Free(_) => Kind::Nil,
            },
        }
    }

    /// The name of a value's type, as `type(x)` reports it. Variants report
    /// the enum they belong to.
    pub fn type_name(&self, value: Value) -> Rc<str> {
        if let Value::Obj(id) = value {
            if let Obj::Instance { ty, .. } = self.get(id) {
                let ty = self.ty(*ty);
                return ty.parent.map_or(&ty.name, |p| &self.ty(p).name).clone();
            }
        }
        self.kind(value).name().into()
    }
}
