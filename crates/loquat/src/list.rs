//! Lists, which store numbers directly when all of their items are alike.
//!
//! A list of a million floats takes eight megabytes, and not sixteen. Its items
//! are also next to each other in memory, as machine code wants them.

// Some code below is the same for numbers and for values, which need no conversion.
#![allow(clippy::box_collection, clippy::useless_conversion)]

use crate::value::Value;

/// The items are boxed so that their address stays the same when the heap
/// moves the list. Compiled functions depend on that.
#[derive(Clone, Debug)]
pub enum List {
    Any(Box<Vec<Value>>),
    Ints(Box<Vec<i64>>),
    Floats(Box<Vec<f64>>),
    Bools(Box<Vec<bool>>),
}

/// Runs the same code for the vector of every kind of list.
macro_rules! each {
    ($list:expr, $items:ident => $code:expr) => {
        match $list {
            List::Any($items) => $code,
            List::Ints($items) => $code,
            List::Floats($items) => $code,
            List::Bools($items) => $code,
        }
    };
}

/// The same for code that makes a new vector of the same kind.
macro_rules! rebuild {
    ($list:expr, $items:ident => $code:expr) => {
        match $list {
            List::Any($items) => List::Any(Box::new($code)),
            List::Ints($items) => List::Ints(Box::new($code)),
            List::Floats($items) => List::Floats(Box::new($code)),
            List::Bools($items) => List::Bools(Box::new($code)),
        }
    };
}

/// Runs code if the value fits the kind of the list. Otherwise turns the list
/// into one for any value, and runs the code for that.
macro_rules! with_item {
    ($list:expr, $value:expr, |$items:ident, $item:ident| $code:expr) => {
        match (&mut *$list, $value) {
            (List::Ints($items), Value::Int($item)) => $code,
            (List::Floats($items), Value::Float(item)) => {
                let $item = item.get();
                $code
            }
            (List::Bools($items), Value::True) => {
                let $item = true;
                $code
            }
            (List::Bools($items), Value::False) => {
                let $item = false;
                $code
            }
            (list, $item) => {
                let $items = list.generalize();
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

impl List {
    /// Chooses the most compact way to store these items.
    pub fn new(items: Vec<Value>) -> List {
        fn all<T>(items: &[Value], f: fn(Value) -> Option<T>) -> Option<Box<Vec<T>>> {
            let items: Option<Vec<T>> = items.iter().map(|&item| f(item)).collect();
            items.map(Box::new)
        }
        let compact = match items.first() {
            Some(Value::Int(_)) => all(&items, Value::as_int).map(List::Ints),
            Some(Value::Float(_)) => all(&items, Value::as_float).map(List::Floats),
            Some(Value::True | Value::False) => all(&items, Value::as_bool).map(List::Bools),
            _ => None,
        };
        compact.unwrap_or_else(|| List::Any(Box::new(items)))
    }

    #[inline]
    pub fn len(&self) -> usize {
        each!(self, items => items.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub fn get(&self, index: usize) -> Option<Value> {
        each!(self, items => items.get(index).map(|&item| Value::from(item)))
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
        with_item!(self, value, |items, item| items[index] = item);
        true
    }

    #[inline]
    pub fn push(&mut self, value: Value) {
        if self.is_empty() {
            self.choose_kind(value);
        }
        with_item!(self, value, |items, item| items.push(item));
    }

    pub fn insert(&mut self, index: usize, value: Value) {
        with_item!(self, value, |items, item| items.insert(index, item));
    }

    pub fn pop(&mut self) -> Option<Value> {
        each!(self, items => items.pop().map(Value::from))
    }

    pub fn remove(&mut self, index: usize) -> Value {
        each!(self, items => Value::from(items.remove(index)))
    }

    pub fn clear(&mut self) {
        each!(self, items => items.clear());
    }

    pub fn extend(&mut self, other: &List) {
        match (&mut *self, other) {
            (List::Any(a), List::Any(b)) => a.extend_from_slice(b),
            (List::Ints(a), List::Ints(b)) => a.extend_from_slice(b),
            (List::Floats(a), List::Floats(b)) => a.extend_from_slice(b),
            (List::Bools(a), List::Bools(b)) => a.extend_from_slice(b),
            (list, _) => other.iter().for_each(|item| list.push(item)),
        }
    }

    pub fn reversed(&self) -> List {
        rebuild!(self, items => items.iter().rev().copied().collect())
    }

    pub fn slice(&self, range: std::ops::Range<usize>) -> List {
        rebuild!(self, items => items[range].to_vec())
    }

    pub fn repeat(&self, times: usize) -> List {
        rebuild!(self, items => match items.as_slice() {
            // Much faster than copying the item again and again.
            [item] => vec![*item; times],
            items => items.repeat(times),
        })
    }

    /// The memory that the items take, in bytes.
    pub fn bytes(&self) -> usize {
        each!(self, items => items.capacity() * item_size(items))
    }

    /// The items if they can refer to other objects.
    pub fn values(&self) -> &[Value] {
        match self {
            List::Any(items) => items,
            _ => &[],
        }
    }

    /// An empty list takes the kind of the first item that goes into it.
    fn choose_kind(&mut self, value: Value) {
        *self = match (&*self, value) {
            (List::Ints(_), Value::Int(_))
            | (List::Floats(_), Value::Float(_))
            | (List::Bools(_), Value::True | Value::False) => return,
            (_, Value::Int(_)) => List::Ints(Box::default()),
            (_, Value::Float(_)) => List::Floats(Box::default()),
            (_, Value::True | Value::False) => List::Bools(Box::default()),
            _ => return,
        };
    }

    /// Makes room for values of any type.
    #[cold]
    fn generalize(&mut self) -> &mut Vec<Value> {
        if !matches!(self, List::Any(_)) {
            *self = List::Any(Box::new(self.to_vec()));
        }
        match self {
            List::Any(items) => items,
            _ => unreachable!("the list was just converted"),
        }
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
        assert!(matches!(ints(&[1, 2]), List::Ints(_)));
        let floats = List::new(vec![Value::float(1.5)]);
        assert!(matches!(floats, List::Floats(_)));
        let bools = List::new(vec![Value::True, Value::False]);
        assert!(matches!(bools, List::Bools(_)));
        let mixed = List::new(vec![Value::Int(1), Value::float(1.5)]);
        assert!(matches!(mixed, List::Any(_)));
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
            assert!(matches!(list, List::Any(_)), "{list:?}");
        }
    }

    #[test]
    fn an_empty_list_takes_the_kind_of_its_first_item() {
        let mut list = List::new(vec![]);
        list.push(Value::float(1.0));
        assert!(matches!(list, List::Floats(_)));
        list.clear();
        list.push(Value::Int(1));
        assert!(matches!(list, List::Ints(_)));
    }

    #[test]
    fn counts_the_memory_of_its_items() {
        assert_eq!(ints(&[1]).repeat(10).bytes(), 80);
        assert_eq!(List::new(vec![Value::True]).repeat(10).bytes(), 10);
    }
}
