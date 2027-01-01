//! A hash map that remembers the order in which keys were added.

use std::rc::Rc;

use crate::symbol::FastMap;
use crate::value::Value;

/// An immutable snapshot of a value, used to compare and hash map keys.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Nil,
    Bool(bool),
    Int(i64),
    /// The bits of a float that is not a whole number.
    Float(u64),
    Str(Rc<str>),
    List(Box<[Key]>),
    /// The type of an instance, and its fields.
    Instance(u32, Box<[Key]>),
}

#[derive(Clone, Debug)]
struct Entry {
    key: Key,
    original: Value,
    value: Value,
}

#[derive(Clone, Debug, Default)]
pub struct Map {
    index: FastMap<Key, u32>,
    /// Removed entries leave a gap, so that loops over the map stay in place.
    entries: Vec<Option<Entry>>,
}

impl Map {
    pub fn len(&self) -> usize {
        self.index.len()
    }

    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    pub fn get(&self, key: &Key) -> Option<Value> {
        let &at = self.index.get(key)?;
        self.entries[at as usize].as_ref().map(|e| e.value)
    }

    pub fn contains(&self, key: &Key) -> bool {
        self.index.contains_key(key)
    }

    /// Adds or replaces a value. `original` is the key as the program wrote it.
    pub fn insert(&mut self, key: Key, original: Value, value: Value) {
        if let Some(&at) = self.index.get(&key) {
            if let Some(entry) = &mut self.entries[at as usize] {
                entry.value = value;
            }
            return;
        }
        if self.entries.len() > 32 && self.entries.len() > 2 * self.len() {
            self.close_gaps();
        }
        self.index.insert(key.clone(), self.entries.len() as u32);
        self.entries.push(Some(Entry {
            key,
            original,
            value,
        }));
    }

    pub fn remove(&mut self, key: &Key) -> Option<Value> {
        let at = self.index.remove(key)?;
        self.entries[at as usize].take().map(|e| e.value)
    }

    pub fn clear(&mut self) {
        self.index.clear();
        self.entries.clear();
    }

    fn close_gaps(&mut self) {
        self.entries.retain(Option::is_some);
        for (i, entry) in self.entries.iter().flatten().enumerate() {
            if let Some(at) = self.index.get_mut(&entry.key) {
                *at = i as u32;
            }
        }
    }

    /// The keys and values, in the order in which they were added.
    pub fn iter(&self) -> impl Iterator<Item = (Value, Value)> + '_ {
        self.entries.iter().flatten().map(|e| (e.original, e.value))
    }

    pub fn iter_keys(&self) -> impl Iterator<Item = (&Key, Value)> + '_ {
        self.entries.iter().flatten().map(|e| (&e.key, e.value))
    }

    /// The first entry at or after `position`, and the position after it.
    pub fn next_from(&self, position: usize) -> Option<(usize, Value, Value)> {
        let rest = self.entries.get(position..)?;
        let gap = rest.iter().position(Option::is_some)?;
        let entry = rest[gap].as_ref()?;
        Some((position + gap + 1, entry.original, entry.value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_order_across_removals() {
        let mut map = Map::default();
        for i in 0..100 {
            map.insert(Key::Int(i), Value::Int(i), Value::Int(i * i));
        }
        for i in 0..90 {
            assert!(map.remove(&Key::Int(i)).is_some());
        }
        map.insert(Key::Int(5), Value::Int(5), Value::Int(25));
        assert_eq!(map.len(), 11);
        let keys: Vec<i64> = map
            .iter()
            .map(|(k, _)| match k {
                Value::Int(n) => n,
                _ => panic!(),
            })
            .collect();
        assert_eq!(keys, [90, 91, 92, 93, 94, 95, 96, 97, 98, 99, 5]);
        assert!(matches!(map.get(&Key::Int(99)), Some(Value::Int(9801))));
        assert!(map.get(&Key::Int(0)).is_none());
    }
}
