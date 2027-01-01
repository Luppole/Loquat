//! Lists, which store numbers directly when all of their items are alike.
//!
//! A list of a million floats takes eight megabytes, and not sixteen. Its items
//! are also next to each other in memory, as machine code wants them.

// Some code below is the same for numbers and for values, which need no conversion.
#![allow(clippy::box_collection, clippy::useless_conversion)]

use std::cmp::Ordering;

use crate::types::TypeId;
use crate::value::Value;

/// The items are boxed so that their address stays the same when the heap
/// moves the list. Compiled functions depend on that.
#[derive(Clone, Debug)]
pub enum Items {
    Any(Box<Vec<Value>>),
    Ints(Box<Vec<i64>>),
    Floats(Box<Vec<f64>>),
    Bools(Box<Vec<bool>>),
}

#[derive(Debug)]
pub struct List {
    items: Items,
    /// Set once the list was used where only items of one type are allowed.
    item_type: Option<TypeId>,
}

/// Runs the same code for the vector of every kind of list.
macro_rules! each {
    ($list:expr, $items:ident => $code:expr) => {
        match $list {
            Items::Any($items) => $code,
            Items::Ints($items) => $code,
            Items::Floats($items) => $code,
            Items::Bools($items) => $code,
        }
    };
}

/// The same for code that makes a new vector of the same kind.
macro_rules! rebuild {
    ($list:expr, $items:ident => $code:expr) => {
        match $list {
            Items::Any($items) => Items::Any(Box::new($code)),
            Items::Ints($items) => Items::Ints(Box::new($code)),
            Items::Floats($items) => Items::Floats(Box::new($code)),
            Items::Bools($items) => Items::Bools(Box::new($code)),
        }
    };
}

/// Runs code if the value fits the kind of the list. Otherwise turns the list
/// into one for any value, and runs the code for that.
macro_rules! with_item {
    ($list:expr, $value:expr, |$items:ident, $item:ident| $code:expr) => {
        match (&mut *$list, $value) {
            (Items::Ints($items), Value::Int($item)) => $code,
            (Items::Floats($items), Value::Float(item)) => {
                let $item = item.get();
                $code
            }
            (Items::Bools($items), Value::True) => {
                let $item = true;
                $code
            }
            (Items::Bools($items), Value::False) => {
                let $item = false;
                $code
            }
            (items, $item) => {
                let $items = items.generalize();
                $code
            }
        }
    };
}

impl From<i64> for Value {
    #[inline]
    fn from(n: i64) -> Value {
        Value::Int(n)
    }
}

impl From<f64> for Value {
    #[inline]
    fn from(n: f64) -> Value {
        Value::float(n)
    }
}

impl From<bool> for Value {
    #[inline]
    fn from(b: bool) -> Value {
        Value::bool(b)
    }
}

impl Items {
    fn new(items: Vec<Value>) -> Items {
        fn all<T>(items: &[Value], f: fn(Value) -> Option<T>) -> Option<Box<Vec<T>>> {
            let items: Option<Vec<T>> = items.iter().map(|&item| f(item)).collect();
            items.map(Box::new)
        }
        let compact = match items.first() {
            Some(Value::Int(_)) => all(&items, Value::as_int).map(Items::Ints),
            Some(Value::Float(_)) => all(&items, Value::as_float).map(Items::Floats),
            Some(Value::True | Value::False) => all(&items, Value::as_bool).map(Items::Bools),
            _ => None,
        };
        compact.unwrap_or_else(|| Items::Any(Box::new(items)))
    }

    /// Whether a value can go in without changing how the items are stored.
    #[inline]
    fn fits(&self, value: Value) -> bool {
        matches!(
            (self, value),
            (Items::Ints(_), Value::Int(_))
                | (Items::Floats(_), Value::Float(_))
                | (Items::Bools(_), Value::True | Value::False)
        )
    }

    /// Makes room for values of any type.
    #[cold]
    fn generalize(&mut self) -> &mut Vec<Value> {
        if !matches!(self, Items::Any(_)) {
            let all = (0..each!(self, items => items.len())).filter_map(|i| self.get(i));
            *self = Items::Any(Box::new(all.collect()));
        }
        match self {
            Items::Any(items) => items,
            _ => unreachable!("the list was just converted"),
        }
    }

    #[inline]
    fn get(&self, index: usize) -> Option<Value> {
        each!(self, items => items.get(index).map(|&item| Value::from(item)))
    }
}

impl From<Items> for List {
    fn from(items: Items) -> List {
        List {
            items,
            item_type: None,
        }
    }
}

/// The items of a list that has a type must be checked before they go in. See
/// [`Context::conform_item`](crate::context::Context::conform_item).
impl List {
    /// Chooses the most compact way to store these items.
    pub fn new(items: Vec<Value>) -> List {
        Items::new(items).into()
    }

    pub fn item_type(&self) -> Option<TypeId> {
        self.item_type
    }

    /// Whether the way the items are stored proves that they have a type.
    pub fn holds(&self, ty: TypeId) -> bool {
        matches!(
            (&self.items, ty),
            (Items::Ints(_), TypeId::INT)
                | (Items::Floats(_), TypeId::FLOAT)
                | (Items::Bools(_), TypeId::BOOL)
        )
    }

    /// Lets only items of this type into the list from now on. The items it has
    /// must be of that type, or are replaced with converted ones.
    pub fn fix_type(&mut self, ty: TypeId, converted: Option<List>) {
        if let Some(converted) = converted {
            self.items = match (ty, converted.is_empty()) {
                (TypeId::INT, true) => Items::Ints(Box::default()),
                (TypeId::FLOAT, true) => Items::Floats(Box::default()),
                (TypeId::BOOL, true) => Items::Bools(Box::default()),
                _ => converted.items,
            };
            if !matches!(ty, TypeId::INT | TypeId::FLOAT | TypeId::BOOL) {
                self.items.generalize();
            }
        }
        self.item_type = Some(ty);
    }

    /// The address of the vector with the items. It stays the same for as long
    /// as the list has its type.
    pub fn address(&mut self) -> usize {
        each!(&mut self.items, items => std::ptr::from_mut(&mut **items).expose_provenance())
    }

    /// Makes room for at least one more item.
    pub fn reserve(&mut self) {
        each!(&mut self.items, items => items.reserve(1));
    }

    pub fn floats(&self) -> Option<&[f64]> {
        match &self.items {
            Items::Floats(items) => Some(items),
            _ => None,
        }
    }

    /// Sorts numbers, which is much faster than sorting arbitrary values.
    pub fn sorted(&self) -> Result<List, String> {
        let mut list = self.copy();
        match &mut list.items {
            Items::Ints(items) => items.sort_unstable(),
            Items::Floats(items) if items.len() > 1 && items.iter().any(|n| n.is_nan()) => {
                return Err("`nan` has no order".into());
            }
            Items::Floats(items) => {
                items.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
            }
            _ => {}
        }
        Ok(list)
    }

    pub fn holds_numbers(&self) -> bool {
        matches!(self.items, Items::Ints(_) | Items::Floats(_))
    }

    /// Whether an item can go in without any check or conversion.
    #[inline]
    pub fn accepts(&self, value: Value) -> bool {
        self.item_type.is_none() || self.items.fits(value)
    }

    /// A list with the same items, which can become a list of another type.
    pub fn copy(&self) -> List {
        self.items.clone().into()
    }
    #[inline]
    pub fn len(&self) -> usize {
        each!(&self.items, items => items.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub fn get(&self, index: usize) -> Option<Value> {
        each!(&self.items, items => items.get(index).map(|&item| Value::from(item)))
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = Value> + '_ {
        (0..self.len()).filter_map(|i| self.get(i))
    }

    pub fn to_vec(&self) -> Vec<Value> {
        self.iter().collect()
    }

    /// Replaces an item. Returns false if the index is out of bounds.
    #[inline]
    pub fn set(&mut self, index: usize, value: Value) -> bool {
        if index >= self.len() {
            return false;
        }
        with_item!(&mut self.items, value, |items, item| items[index] = item);
        true
    }

    #[inline]
    pub fn push(&mut self, value: Value) {
        if self.is_empty() {
            self.choose_kind(value);
        }
        with_item!(&mut self.items, value, |items, item| items.push(item));
    }

    pub fn insert(&mut self, index: usize, value: Value) {
        with_item!(&mut self.items, value, |items, item| items
            .insert(index, item));
    }

    pub fn pop(&mut self) -> Option<Value> {
        each!(&mut self.items, items => items.pop().map(Value::from))
    }

    pub fn remove(&mut self, index: usize) -> Value {
        each!(&mut self.items, items => Value::from(items.remove(index)))
    }

    pub fn clear(&mut self) {
        each!(&mut self.items, items => items.clear());
    }

    pub fn extend(&mut self, other: &List) {
        match (&mut self.items, &other.items) {
            (Items::Any(a), Items::Any(b)) => a.extend_from_slice(b),
            (Items::Ints(a), Items::Ints(b)) => a.extend_from_slice(b),
            (Items::Floats(a), Items::Floats(b)) => a.extend_from_slice(b),
            (Items::Bools(a), Items::Bools(b)) => a.extend_from_slice(b),
            _ => other.iter().for_each(|item| self.push(item)),
        }
    }

    pub fn reversed(&self) -> List {
        rebuild!(&self.items, items => items.iter().rev().copied().collect()).into()
    }

    pub fn slice(&self, range: std::ops::Range<usize>) -> List {
        rebuild!(&self.items, items => items[range].to_vec()).into()
    }

    pub fn repeat(&self, times: usize) -> List {
        rebuild!(&self.items, items => match items.as_slice() {
            // Much faster than copying the item again and again.
            [item] => vec![*item; times],
            items => items.repeat(times),
        })
        .into()
    }

    /// The memory that the items take, in bytes.
    pub fn bytes(&self) -> usize {
        each!(&self.items, items => items.capacity() * item_size(items))
    }

    /// The items if they can refer to other objects.
    pub fn values(&self) -> &[Value] {
        match &self.items {
            Items::Any(items) => items,
            _ => &[],
        }
    }

    /// An empty list takes the kind of the first item that goes into it.
    fn choose_kind(&mut self, value: Value) {
        if self.item_type.is_some() || self.items.fits(value) {
            return;
        }
        self.items = match value {
            Value::Int(_) => Items::Ints(Box::default()),
            Value::Float(_) => Items::Floats(Box::default()),
            Value::True | Value::False => Items::Bools(Box::default()),
            _ => return,
        };
    }
}

fn item_size<T>(_: &[T]) -> usize {
    size_of::<T>()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ints(items: &[i64]) -> List {
        List::new(items.iter().copied().map(Value::Int).collect())
    }

    #[test]
    fn stores_equal_types_directly() {
        assert!(matches!(ints(&[1, 2]).items, Items::Ints(_)));
        let floats = List::new(vec![Value::float(1.5)]);
        assert!(matches!(floats.items, Items::Floats(_)));
        let bools = List::new(vec![Value::True, Value::False]);
        assert!(matches!(bools.items, Items::Bools(_)));
        let mixed = List::new(vec![Value::Int(1), Value::float(1.5)]);
        assert!(matches!(mixed.items, Items::Any(_)));
    }

    #[test]
    fn generalizes_when_another_type_arrives() {
        for change in [
            |list: &mut List| list.push(Value::Nil),
            |list: &mut List| list.insert(1, Value::float(0.5)),
            |list: &mut List| assert!(list.set(0, Value::True)),
            |list: &mut List| list.extend(&List::new(vec![Value::Nil])),
        ] {
            let mut list = ints(&[1, 2, 3]);
            change(&mut list);
            assert!(matches!(list.items, Items::Any(_)), "{list:?}");
        }
    }

    #[test]
    fn an_empty_list_takes_the_kind_of_its_first_item() {
        let mut list = List::new(vec![]);
        list.push(Value::float(1.0));
        assert!(matches!(list.items, Items::Floats(_)));
        list.clear();
        list.push(Value::Int(1));
        assert!(matches!(list.items, Items::Ints(_)));
    }

    #[test]
    fn counts_the_memory_of_its_items() {
        assert_eq!(ints(&[1]).repeat(10).bytes(), 80);
        assert_eq!(List::new(vec![Value::True]).repeat(10).bytes(), 10);
    }
}
