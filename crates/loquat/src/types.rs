//! Type annotations, and what they mean while a program runs.
//!
//! An annotation is a promise that always holds. A value is checked when it
//! enters an annotated variable. A list that was once used as `[float]` keeps
//! that type, so that nothing else can get into it later. Machine code relies
//! on this, and never has to check the items of a list.

use std::collections::HashMap;
use std::rc::Rc;

use crate::context::Context;
use crate::list::List;
use crate::value::{Kind, Obj, Value};

/// A type. Equal types have equal ids.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TypeId(pub u16);

impl TypeId {
    pub const ANY: TypeId = TypeId(0);
    pub const NIL: TypeId = TypeId(1);
    pub const INT: TypeId = TypeId(2);
    pub const FLOAT: TypeId = TypeId(3);
    pub const BOOL: TypeId = TypeId(4);
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Ty {
    Any,
    /// A type without further details, such as `int`, `string` or `map`.
    Kind(Kind),
    List(TypeId),
    Optional(TypeId),
    /// A struct, an enum or a variant, by the global that holds it.
    Named {
        global: u32,
        name: Rc<str>,
    },
}

/// All types that programs have mentioned.
#[derive(Debug)]
pub struct Types {
    all: Vec<Ty>,
    ids: HashMap<Ty, TypeId>,
}

impl Default for Types {
    fn default() -> Self {
        let mut types = Types {
            all: Vec::new(),
            ids: HashMap::new(),
        };
        // In the order of the constants above.
        types.add(Ty::Any);
        for kind in [Kind::Nil, Kind::Int, Kind::Float, Kind::Bool] {
            types.add(Ty::Kind(kind));
        }
        types
    }
}

impl Types {
    /// Returns the id of a type, or `None` if there are far too many types.
    pub fn add(&mut self, ty: Ty) -> Option<TypeId> {
        if let Some(&id) = self.ids.get(&ty) {
            return Some(id);
        }
        let id = TypeId(u16::try_from(self.all.len()).ok()?);
        self.all.push(ty.clone());
        self.ids.insert(ty, id);
        Some(id)
    }

    pub fn get(&self, id: TypeId) -> &Ty {
        &self.all[usize::from(id.0)]
    }

    /// The type as a program would write it.
    pub fn name(&self, id: TypeId) -> String {
        match self.get(id) {
            Ty::Any => "any".into(),
            Ty::Kind(kind) => kind.name().into(),
            Ty::List(item) => format!("[{}]", self.name(*item)),
            Ty::Optional(inner) => format!("{}?", self.name(*inner)),
            Ty::Named { name, .. } => name.to_string(),
        }
    }
}

/// The kind that a type name stands for.
pub fn kind_named(name: &str) -> Option<Kind> {
    Some(match name {
        "nil" => Kind::Nil,
        "int" => Kind::Int,
        "float" => Kind::Float,
        "bool" => Kind::Bool,
        "string" => Kind::Str,
        "list" => Kind::List,
        "map" => Kind::Map,
        "range" => Kind::Range,
        "function" => Kind::Function,
        "generator" => Kind::Generator,
        _ => return None,
    })
}

/// What people who know other languages may write instead of a type.
pub fn better_name(name: &str) -> Option<&'static str> {
    Some(match name {
        "str" | "String" | "char" | "Str" => "string",
        "double" | "f64" | "f32" | "Float" | "number" | "Double" | "real" => "float",
        "integer" | "i64" | "i32" | "u64" | "u32" | "u8" | "usize" | "isize" | "long" | "Int" => {
            "int"
        }
        "boolean" | "Bool" | "Boolean" => "bool",
        "dict" | "Dict" | "object" | "HashMap" | "Map" => "map",
        "fn" | "Function" | "Callable" | "func" => "function",
        "None" | "void" | "null" | "unit" | "Void" => "nil",
        "Any" | "auto" | "unknown" => "any",
        "array" | "Array" | "List" | "Vec" | "vector" | "tuple" => "list",
        _ => return None,
    })
}

impl Context {
    /// Checks that a value has a type, and turns an int into a float where a
    /// float is wanted. The error says what was found instead.
    #[inline]
    pub fn conform(&mut self, value: Value, ty: TypeId) -> Result<Value, String> {
        match (ty, value) {
            (TypeId::ANY, _)
            | (TypeId::INT, Value::Int(_))
            | (TypeId::FLOAT, Value::Float(_))
            | (TypeId::BOOL, Value::True | Value::False) => Ok(value),
            (TypeId::FLOAT, Value::Int(n)) => Ok(Value::float(n as f64)),
            _ => self.conform_object(value, ty),
        }
    }

    fn conform_object(&mut self, value: Value, ty: TypeId) -> Result<Value, String> {
        let fits = match self.heap.types.get(ty) {
            Ty::Any => true,
            Ty::Kind(kind) => self.heap.kind(value) == *kind,
            Ty::Optional(_) if matches!(value, Value::Nil) => true,
            Ty::Optional(inner) => return self.conform(value, *inner),
            Ty::List(item) => {
                let item = *item;
                return self.conform_list(value, item);
            }
            Ty::Named { global, .. } => self.is_instance(value, *global),
        };
        if fits {
            Ok(value)
        } else {
            Err(format!("found {}", self.a(value)))
        }
    }

    fn is_instance(&self, value: Value, global: u32) -> bool {
        let Value::Obj(id) = value else { return false };
        let Obj::Instance { ty, .. } = self.heap.get(id) else {
            return false;
        };
        let ty = self.heap.ty(*ty);
        ty.global == global || ty.parent.is_some_and(|p| self.heap.ty(p).global == global)
    }

    fn conform_list(&mut self, value: Value, item: TypeId) -> Result<Value, String> {
        let Value::Obj(id) = value else {
            return Err(format!("found {}", self.a(value)));
        };
        let Obj::List(list) = self.heap.get(id) else {
            return Err(format!("found {}", self.a(value)));
        };
        match list.item_type() {
            Some(held) if held == item => return Ok(value),
            _ if item == TypeId::ANY => return Ok(value),
            Some(held) => {
                let held = self.heap.types.name(held);
                return Err(format!("found a list that was used as [{held}] before"));
            }
            None => {}
        }
        let converted = if list.holds(item) {
            None
        } else {
            let mut items = list.to_vec();
            for (i, slot) in items.iter_mut().enumerate() {
                *slot = self
                    .conform(*slot, item)
                    .map_err(|found| format!("{found} at index {i}"))?;
            }
            Some(List::new(items))
        };
        if let Obj::List(list) = self.heap.get_mut(id) {
            list.fix_type(item, converted);
        }
        self.heap.set_address(id);
        Ok(value)
    }

    /// Prepares a value to become an item of a list, which may have a type.
    pub fn conform_item(&mut self, list: Value, item: Value) -> Result<Value, String> {
        let Some(ty) = self.heap.as_list(list).and_then(List::item_type) else {
            return Ok(item);
        };
        self.conform(item, ty).map_err(|_| {
            let ty = self.heap.types.name(ty);
            format!("cannot put {} in a [{ty}]", self.a(item))
        })
    }
}
