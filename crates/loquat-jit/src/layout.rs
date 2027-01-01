//! Finds out how Rust lays out vectors and values in memory.

use loquat::value::{ObjId, Value};

/// Positions in bytes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Offsets {
    pub data: i32,
    pub len: i32,
    pub capacity: i32,
    /// Where the number or the object of a [`Value`] is.
    pub payload: i32,
}

impl Offsets {
    /// Rust does not promise a layout, so look at examples. All vectors of the
    /// compiled program look the same. Returns `None` if they do not.
    pub fn find() -> Option<Offsets> {
        let ints = vector::<i64>(1)?;
        let same = [vector::<f64>(1.0)?, vector(true)?, vector(Value::Nil)?];
        let payload = payload()?;
        same.iter().all(|other| *other == ints).then_some(Offsets {
            data: ints[0],
            len: ints[1],
            capacity: ints[2],
            payload,
        })
    }
}

fn vector<T: Clone>(item: T) -> Option<[i32; 3]> {
    if size_of::<Vec<T>>() != size_of::<[usize; 3]>() {
        return None;
    }
    let mut items = Vec::with_capacity(64);
    items.extend([item.clone(), item.clone(), item]);
    let wanted = [items.as_ptr() as usize, items.len(), items.capacity()];
    // SAFETY: a vector of this size consists of three words, all in use.
    let words = unsafe { std::ptr::from_ref(&items).cast::<[usize; 3]>().read() };
    let mut offsets = [0; 3];
    for (offset, wanted) in offsets.iter_mut().zip(wanted) {
        *offset = words.iter().position(|&word| word == wanted)? as i32 * 8;
    }
    Some(offsets)
}

fn payload() -> Option<i32> {
    let samples = [Value::Int(1), Value::float(1.0), Value::Obj(ObjId(1))];
    let offset = |value: &Value| {
        let start = std::ptr::from_ref(value) as usize;
        let payload = match value {
            Value::Int(n) => std::ptr::from_ref(n) as usize,
            Value::Float(n) => std::ptr::from_ref(n) as usize,
            Value::Obj(ObjId(n)) => std::ptr::from_ref(n) as usize,
            _ => start,
        };
        (payload - start) as i32
    };
    let first = offset(&samples[0]);
    let same = samples.iter().all(|value| offset(value) == first);
    (size_of::<Value>() == 16 && same).then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_parts_of_vectors() {
        let offsets = Offsets::find().expect("a usual layout");
        let mut all = [offsets.data, offsets.len, offsets.capacity];
        all.sort_unstable();
        assert_eq!(all, [0, 8, 16]);
        assert_eq!(offsets.payload, 8);
    }
}
