//! The connection to a code generator, which lives in a crate of its own.
//!
//! The virtual machine hands a call to the [`Machine`] when the function has a
//! [typed form](crate::ir). Without a machine, as in the browser, the bytecode
//! of the same function runs instead, with the same result.
//!
//! Machine code works with raw values of 64 bits: ints and floats as they are,
//! bools as 0 or 1, and objects as their position on the heap. It reads and
//! writes lists and structs directly, at the address that
//! [`Runtime::addresses`] has for them. That is safe because typed objects never
//! change their type, and because their items stay where they are until the list
//! grows.

use std::cmp::Ordering;
use std::rc::Rc;

use crate::diagnostic::Span;
use crate::ir::{FuncId, Function};
use crate::list::List;
use crate::natives;
use crate::types::{Ty, TypeId};
use crate::value::{Kind, Obj, ObjId, Value};
use crate::vm::{Vm, OVERFLOW};

pub trait Machine {
    /// Calls a function with arguments that have the types of its parameters.
    fn call(&mut self, runtime: &mut Runtime, id: FuncId, args: &[Value])
        -> Result<Value, Failure>;
}

/// An error in machine code.
#[derive(Debug)]
pub struct Failure {
    pub message: String,
    /// The calls that led to it, innermost first.
    pub trace: Vec<(FuncId, Span)>,
}

/// How machine code sees a type.
#[derive(Clone, Debug, PartialEq)]
pub enum Layout {
    Nil,
    Int,
    Float,
    Bool,
    /// A list and the type of its items.
    List(TypeId),
    /// A struct and the types of its fields.
    Struct(Rc<[TypeId]>),
}

/// What machine code can do with the rest of the program.
pub struct Runtime<'a> {
    pub(crate) vm: &'a mut Vm,
}

type Op<T> = Result<T, String>;

impl Runtime<'_> {
    pub fn function(&self, id: FuncId) -> Option<Rc<Function>> {
        self.vm.code.functions[id as usize].clone()
    }

    pub fn layout(&self, ty: TypeId) -> Layout {
        if ty == crate::ir::NEVER {
            return Layout::Nil;
        }
        match self.vm.cx.heap.types.get(ty) {
            Ty::Kind(Kind::Int) => Layout::Int,
            Ty::Kind(Kind::Float) => Layout::Float,
            Ty::Kind(Kind::Bool) => Layout::Bool,
            Ty::List(item) => Layout::List(*item),
            Ty::Named { global, .. } => Layout::Struct(self.field_types(*global)),
            _ => Layout::Nil,
        }
    }

    fn field_types(&self, global: u32) -> Rc<[TypeId]> {
        match self.vm.globals[global as usize] {
            Value::Obj(id) => self.vm.cx.heap.ty(id).field_types.as_slice().into(),
            _ => unreachable!("types are created before any function runs"),
        }
    }

    pub fn to_raw(&self, value: Value) -> u64 {
        match value {
            Value::Undef | Value::Nil | Value::False => 0,
            Value::True => 1,
            Value::Int(n) => n as u64,
            Value::Float(n) => n.get().to_bits(),
            Value::Obj(ObjId(id)) => id,
        }
    }

    pub fn from_raw(&self, raw: u64, ty: TypeId) -> Value {
        match ty {
            TypeId::NIL => Value::Nil,
            TypeId::INT => Value::Int(raw as i64),
            TypeId::FLOAT => Value::float(f64::from_bits(raw)),
            TypeId::BOOL => Value::bool(raw != 0),
            _ => Value::Obj(ObjId(raw)),
        }
    }

    /// Where the vector of every typed list and the fields of every typed
    /// struct are, by position on the heap. New objects can move this table.
    pub fn addresses(&self) -> &[usize] {
        self.vm.cx.heap.addresses()
    }

    /// Frees memory if it is time for that. `roots` are the objects that
    /// machine code still uses.
    pub fn collect_garbage(&mut self, roots: &[u64]) {
        if self.vm.cx.heap.should_collect() {
            for &id in roots {
                if id != u64::MAX {
                    self.vm.cx.heap.mark(Value::Obj(ObjId(id)));
                }
            }
            self.vm.collect_garbage();
        }
    }

    pub fn random_bits(&mut self) -> u64 {
        self.vm.cx.random_bits()
    }

    pub fn random_int(&mut self, low: i64, high: i64) -> Op<i64> {
        natives::random_between(&mut self.vm.cx, low, high)
    }

    // --- Objects ---

    fn list(&self, id: u64) -> &List {
        match self.vm.cx.heap.get(ObjId(id)) {
            Obj::List(list) => list,
            other => unreachable!("expected a list, found {other:?}"),
        }
    }

    fn list_mut(&mut self, id: u64) -> &mut List {
        match self.vm.cx.heap.get_mut(ObjId(id)) {
            Obj::List(list) => list,
            other => unreachable!("expected a list, found {other:?}"),
        }
    }

    fn item_type(&self, id: u64) -> TypeId {
        self.list(id).item_type().unwrap_or(TypeId::ANY)
    }

    fn add_list(&mut self, mut list: List, item: TypeId) -> u64 {
        let converted = (!list.holds(item)).then(|| List::new(list.to_vec()));
        list.fix_type(item, converted);
        self.add(Obj::List(list))
    }

    fn add(&mut self, obj: Obj) -> u64 {
        let heap = &mut self.vm.cx.heap;
        let Value::Obj(id) = heap.alloc(obj) else {
            unreachable!("objects are on the heap");
        };
        heap.set_address(id);
        id.0
    }

    /// A list with items that the caller replaces at once.
    pub fn new_list(&mut self, item: TypeId, len: usize) -> u64 {
        let zero = self.from_raw(0, item);
        self.add_list(List::new(vec![zero; len]), item)
    }

    /// A struct with fields that the caller replaces at once.
    pub fn new_struct(&mut self, ty: TypeId) -> u64 {
        let Ty::Named { global, .. } = self.vm.cx.heap.types.get(ty) else {
            unreachable!("expected a struct");
        };
        let Value::Obj(ty) = self.vm.globals[*global as usize] else {
            unreachable!("types are created before any function runs");
        };
        let types = &self.vm.cx.heap.ty(ty).field_types;
        let fields = types.iter().map(|&ty| self.from_raw(0, ty)).collect();
        self.add(Obj::Instance { ty, fields })
    }

    pub fn bool_field(&self, id: u64, field: usize) -> bool {
        match self.vm.cx.heap.get(ObjId(id)) {
            Obj::Instance { fields, .. } => fields[field].is_truthy(),
            other => unreachable!("expected a struct, found {other:?}"),
        }
    }

    pub fn set_bool_field(&mut self, id: u64, field: usize, value: bool) {
        if let Obj::Instance { fields, .. } = self.vm.cx.heap.get_mut(ObjId(id)) {
            fields[field] = Value::bool(value);
        }
    }

    // --- Lists ---

    /// Runs code that may make a list larger.
    fn growing<T>(&mut self, id: u64, f: impl FnOnce(&mut List) -> T) -> T {
        let before = self.list(id).bytes();
        let result = f(self.list_mut(id));
        let grown = self.list(id).bytes().saturating_sub(before);
        self.vm.cx.heap.grew(grown);
        result
    }

    /// Makes room for at least one more item.
    pub fn reserve(&mut self, id: u64) {
        self.growing(id, List::reserve);
    }

    pub fn push(&mut self, id: u64, raw: u64) {
        let value = self.from_raw(raw, self.item_type(id));
        self.growing(id, |list| list.push(value));
    }

    pub fn insert(&mut self, id: u64, index: i64, raw: u64) -> Op<()> {
        let value = self.from_raw(raw, self.item_type(id));
        let len = self.list(id).len();
        let at = match index == len as i64 {
            true => len,
            false => position(index, len)?,
        };
        self.growing(id, |list| list.insert(at, value));
        Ok(())
    }

    pub fn remove(&mut self, id: u64, index: i64) -> Op<u64> {
        let at = position(index, self.list(id).len())?;
        let value = self.list_mut(id).remove(at);
        Ok(self.to_raw(value))
    }

    pub fn copy(&mut self, id: u64) -> u64 {
        let copy = self.list(id).copy();
        self.add_list(copy, self.item_type(id))
    }

    pub fn reversed(&mut self, id: u64) -> u64 {
        let list = self.list(id).reversed();
        self.add_list(list, self.item_type(id))
    }

    pub fn extend(&mut self, id: u64, other: u64) {
        let other = self.list(other).copy();
        self.growing(id, |list| list.extend(&other));
    }

    pub fn concatenate(&mut self, a: u64, b: u64) -> u64 {
        let mut list = self.list(a).copy();
        list.extend(self.list(b));
        self.add_list(list, self.item_type(a))
    }

    pub fn repeat(&mut self, id: u64, times: i64) -> Op<u64> {
        let list = natives::repeat_list(self.list(id), times)?;
        Ok(self.add_list(list, self.item_type(id)))
    }

    pub fn slice(&mut self, id: u64, start: i64, end: i64) -> u64 {
        let range = natives::slice_bounds(start, end, self.list(id).len());
        let list = self.list(id).slice(range);
        self.add_list(list, self.item_type(id))
    }

    pub fn contains(&self, id: u64, raw: u64) -> bool {
        let item = self.from_raw(raw, self.item_type(id));
        let mut items = self.list(id).iter();
        items.any(|other| self.vm.cx.equals(other, item))
    }

    pub fn sum(&self, id: u64) -> Op<u64> {
        let list = self.list(id);
        if let Some(floats) = list.floats() {
            return Ok(floats.iter().fold(0.0, |sum, n| sum + n).to_bits());
        }
        let mut ints = list.iter().filter_map(Value::as_int);
        let sum = ints.try_fold(0i64, i64::checked_add);
        sum.map(|n| n as u64).ok_or_else(|| OVERFLOW.into())
    }

    /// The smallest or the largest item.
    pub fn extreme(&self, id: u64, wanted: Ordering) -> Op<u64> {
        let list = self.list(id);
        if list.is_empty() {
            return Err("this list is empty, so it has no smallest or largest item".into());
        }
        let best = natives::extreme_of(&self.vm.cx, list.iter(), wanted)?;
        Ok(self.to_raw(best))
    }

    pub fn sorted(&mut self, id: u64) -> Op<u64> {
        let list = self.list(id).sorted()?;
        Ok(self.add_list(list, self.item_type(id)))
    }
}

fn position(index: i64, len: usize) -> Op<usize> {
    natives::position(index, len).ok_or_else(|| natives::out_of_bounds(index, len))
}

/// The message for an index that is outside of a list.
pub fn out_of_bounds(index: i64, len: usize) -> String {
    natives::out_of_bounds(index, len)
}
