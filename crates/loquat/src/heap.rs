//! The object heap and its mark-and-sweep garbage collector.
//!
//! Objects live in one vector and refer to each other by index, which needs no
//! `unsafe`. The virtual machine only collects between instructions, when every
//! live value can be found from the stack, the call frames or the globals, so
//! native functions never have to protect the values they work on.

use std::collections::HashMap;
use std::rc::Rc;

use crate::list::List;
use crate::types::Types;
use crate::value::{Obj, ObjId, Type, Value};

/// Collecting less memory than this is not worth the time.
const MIN_THRESHOLD: usize = 4 << 20;
/// A rough cost of an object, added to the size of its contents.
const OBJECT_SIZE: usize = 40;

#[derive(Debug)]
struct Slot {
    obj: Obj,
    marked: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeapStats {
    pub live_objects: usize,
    pub collections: usize,
    pub freed_objects: usize,
}

#[derive(Debug)]
pub struct Heap {
    slots: Vec<Slot>,
    free: Option<u32>,
    /// Bytes allocated since the last collection, roughly.
    debt: usize,
    threshold: usize,
    /// Strings in the program text. They are never freed.
    pub types: Types,
    /// Where machine code finds the contents of typed objects, by slot.
    addresses: Vec<usize>,
    constants: HashMap<Rc<str>, ObjId>,
    worklist: Vec<ObjId>,
    stats: HeapStats,
    /// Collect at every opportunity, to find missing roots in tests.
    pub stress: bool,
}

impl Default for Heap {
    fn default() -> Self {
        Heap {
            slots: Vec::new(),
            free: None,
            debt: 0,
            threshold: MIN_THRESHOLD,
            types: Types::default(),
            addresses: Vec::new(),
            constants: HashMap::new(),
            worklist: Vec::new(),
            stats: HeapStats::default(),
            stress: false,
        }
    }
}

impl Heap {
    pub fn alloc(&mut self, obj: Obj) -> Value {
        self.debt += OBJECT_SIZE + size_of_contents(&obj);
        self.stats.live_objects += 1;
        let slot = Slot { obj, marked: false };
        let id = match self.free {
            Some(id) => {
                let old = std::mem::replace(&mut self.slots[id as usize], slot);
                self.free = match old.obj {
                    Obj::Free(next) => next,
                    _ => unreachable!("the free list only holds free slots"),
                };
                id
            }
            None => {
                self.slots.push(slot);
                (self.slots.len() - 1) as u32
            }
        };
        Value::Obj(ObjId(u64::from(id)))
    }

    pub fn alloc_str(&mut self, text: impl Into<Rc<str>>) -> Value {
        self.alloc(Obj::Str(text.into()))
    }

    pub fn alloc_list(&mut self, items: Vec<Value>) -> Value {
        self.alloc(Obj::List(List::new(items)))
    }

    /// Returns the one permanent object for a string constant.
    pub fn constant_str(&mut self, text: &Rc<str>) -> Value {
        if let Some(&id) = self.constants.get(text) {
            return Value::Obj(id);
        }
        let value = self.alloc_str(text.clone());
        if let Value::Obj(id) = value {
            self.constants.insert(text.clone(), id);
        }
        value
    }

    #[inline]
    pub fn get(&self, id: ObjId) -> &Obj {
        &self.slots[id.0 as usize].obj
    }

    #[inline]
    pub fn get_mut(&mut self, id: ObjId) -> &mut Obj {
        &mut self.slots[id.0 as usize].obj
    }

    pub fn ty(&self, id: ObjId) -> &Type {
        match self.get(id) {
            Obj::Type(ty) => ty,
            other => unreachable!("expected a type, found {other:?}"),
        }
    }

    pub fn as_str(&self, value: Value) -> Option<&Rc<str>> {
        match value {
            Value::Obj(id) => match self.get(id) {
                Obj::Str(s) => Some(s),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn as_list(&self, value: Value) -> Option<&List> {
        match value {
            Value::Obj(id) => match self.get(id) {
                Obj::List(items) => Some(items),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn addresses(&self) -> &[usize] {
        &self.addresses
    }

    /// Makes the address of a typed object known to machine code: that of the
    /// vector of a list, or that of the first field of a struct.
    pub fn set_address(&mut self, id: ObjId) {
        let address = match self.get_mut(id) {
            Obj::List(list) => list.address(),
            Obj::Instance { fields, .. } => fields.as_mut_ptr().expose_provenance(),
            _ => return,
        };
        let index = id.0 as usize;
        if self.addresses.len() <= index {
            self.addresses.resize(self.slots.len().max(index + 1), 0);
        }
        self.addresses[index] = address;
    }

    /// Accounts for an object that grew after it was allocated.
    #[inline]
    pub fn grew(&mut self, bytes: usize) {
        self.debt += bytes;
    }

    #[inline]
    pub fn should_collect(&self) -> bool {
        self.debt > self.threshold
    }

    pub fn stats(&self) -> HeapStats {
        self.stats
    }

    /// Sets how much may be allocated before the next collection.
    pub fn set_stress(&mut self) {
        self.stress = true;
        self.threshold = 0;
    }

    // --- Collection ---

    pub fn mark(&mut self, value: Value) {
        if let Value::Obj(id) = value {
            self.mark_obj(id);
        }
    }

    pub fn mark_obj(&mut self, id: ObjId) {
        let slot = &mut self.slots[id.0 as usize];
        if !slot.marked {
            slot.marked = true;
            self.worklist.push(id);
        }
    }

    /// Frees everything that the marked objects do not lead to.
    pub fn collect(&mut self) {
        let constants: Vec<ObjId> = self.constants.values().copied().collect();
        for id in constants {
            self.mark_obj(id);
        }
        let mut live_bytes = 0;
        let mut children = Vec::new();
        while let Some(id) = self.worklist.pop() {
            let obj = &self.slots[id.0 as usize].obj;
            live_bytes += OBJECT_SIZE + size_of_contents(obj);
            each_child(obj, &mut |child| children.push(child));
            for child in children.drain(..) {
                self.mark(child);
            }
        }

        self.free = None;
        let mut live = 0;
        // Backwards, so that low slots are reused first.
        for (i, slot) in self.slots.iter_mut().enumerate().rev() {
            if slot.marked {
                slot.marked = false;
                live += 1;
            } else {
                slot.obj = Obj::Free(self.free);
                self.free = Some(i as u32);
            }
        }
        self.stats.collections += 1;
        self.stats.freed_objects += self.stats.live_objects - live;
        self.stats.live_objects = live;
        self.debt = 0;
        if !self.stress {
            self.threshold = live_bytes.max(MIN_THRESHOLD);
        }
    }
}

fn size_of_contents(obj: &Obj) -> usize {
    const VALUE: usize = std::mem::size_of::<Value>();
    match obj {
        Obj::Str(s) => s.len(),
        Obj::List(items) => items.bytes(),
        Obj::Map(map) => map.len() * 6 * VALUE,
        Obj::Closure { captures, .. } => captures.len() * VALUE,
        Obj::Instance { fields, .. } => fields.len() * VALUE,
        Obj::Generator(generator) => generator.stack.capacity() * VALUE,
        _ => 0,
    }
}

fn each_child(obj: &Obj, f: &mut impl FnMut(Value)) {
    match obj {
        Obj::Free(_) | Obj::Str(_) | Obj::Range(_) | Obj::Native(_) => {}
        Obj::List(items) => items.values().iter().copied().for_each(f),
        Obj::Map(map) => map.iter().for_each(|(key, value)| {
            f(key);
            f(value);
        }),
        Obj::Closure { captures, .. } => captures.iter().copied().for_each(f),
        Obj::Cell(value) => f(*value),
        Obj::Type(ty) => {
            ty.parent.map(Value::Obj).into_iter().for_each(&mut *f);
            ty.methods.values().for_each(|m| f(m.closure));
            ty.variants.values().copied().for_each(f);
        }
        Obj::Instance { ty, fields } => {
            f(Value::Obj(*ty));
            fields.iter().copied().for_each(f);
        }
        Obj::Bound { receiver, method } => {
            f(*receiver);
            f(*method);
        }
        Obj::Generator(generator) => {
            f(Value::Obj(generator.closure));
            generator.stack.iter().copied().for_each(f);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frees_cycles_and_reuses_slots() {
        let mut heap = Heap::default();
        let kept = heap.alloc_str("kept");
        let a = heap.alloc_list(vec![]);
        let b = heap.alloc_list(vec![a]);
        let Value::Obj(id) = a else { panic!() };
        let Obj::List(items) = heap.get_mut(id) else {
            panic!()
        };
        items.push(b);

        heap.mark(kept);
        heap.collect();
        assert_eq!(heap.stats().live_objects, 1);
        assert_eq!(heap.stats().freed_objects, 2);

        heap.alloc_str("new");
        assert_eq!(heap.slots.len(), 3);
        assert_eq!(heap.as_str(kept).map(|s| &**s), Some("kept"));
    }
}
