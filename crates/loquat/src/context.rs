//! Everything that native functions can reach: the heap, the host, and the
//! rules for comparing and printing values.

use std::cmp::Ordering;
use std::fmt::Write;
use std::rc::Rc;

use crate::heap::Heap;
use crate::host::Host;
use crate::map::Key;
use crate::symbol::Symbols;
use crate::value::{Kind, Obj, Range, Value};

/// How deeply values may nest when they are compared or printed. Lists can
/// contain themselves, so there has to be a limit.
const MAX_DEPTH: usize = 100;

pub struct Context {
    pub heap: Heap,
    pub symbols: Symbols,
    pub host: Box<dyn Host>,
    pub rng: u64,
}

impl Context {
    pub fn new(mut host: Box<dyn Host>) -> Self {
        let rng = host.random_seed() | 1;
        Context {
            heap: Heap::default(),
            symbols: Symbols::default(),
            host,
            rng,
        }
    }

    /// The xorshift64* generator.
    pub fn random_bits(&mut self) -> u64 {
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        self.rng.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    // --- Equality and order ---

    pub fn equals(&self, a: Value, b: Value) -> bool {
        self.equals_at(a, b, 0)
    }

    fn equals_at(&self, a: Value, b: Value, depth: usize) -> bool {
        match (a, b) {
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::Float(a), Value::Float(b)) => a.get() == b.get(),
            (Value::Int(a), Value::Float(b)) | (Value::Float(b), Value::Int(a)) => {
                a as f64 == b.get()
            }
            (Value::Nil, Value::Nil)
            | (Value::True, Value::True)
            | (Value::False, Value::False) => true,
            (Value::Obj(a), Value::Obj(b)) => {
                a == b
                    || depth < MAX_DEPTH
                        && self.objects_equal(self.heap.get(a), self.heap.get(b), depth + 1)
            }
            _ => false,
        }
    }

    fn objects_equal(&self, a: &Obj, b: &Obj, depth: usize) -> bool {
        let all = |a: &[Value], b: &[Value]| {
            a.len() == b.len() && a.iter().zip(b).all(|(&a, &b)| self.equals_at(a, b, depth))
        };
        match (a, b) {
            (Obj::Str(a), Obj::Str(b)) => a == b,
            (Obj::List(a), Obj::List(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .zip(b.iter())
                        .all(|(a, b)| self.equals_at(a, b, depth))
            }
            (Obj::Range(a), Obj::Range(b)) => a == b,
            (Obj::Instance { ty: t, fields: a }, Obj::Instance { ty: u, fields: b }) => {
                t == u && all(a, b)
            }
            (Obj::Map(a), Obj::Map(b)) => {
                a.len() == b.len()
                    && a.iter_keys().all(|(key, value)| {
                        b.get(key)
                            .is_some_and(|other| self.equals_at(value, other, depth))
                    })
            }
            _ => false,
        }
    }

    /// Orders numbers, strings and lists. Other values have no order.
    pub fn compare(&self, a: Value, b: Value) -> Result<Ordering, String> {
        self.compare_at(a, b, 0)
    }

    fn compare_at(&self, a: Value, b: Value, depth: usize) -> Result<Ordering, String> {
        let floats = match (a, b) {
            (Value::Int(a), Value::Int(b)) => return Ok(a.cmp(&b)),
            (Value::Float(a), Value::Float(b)) => Some((a.get(), b.get())),
            (Value::Int(a), Value::Float(b)) => Some((a as f64, b.get())),
            (Value::Float(a), Value::Int(b)) => Some((a.get(), b as f64)),
            _ => None,
        };
        if let Some((a, b)) = floats {
            return a
                .partial_cmp(&b)
                .ok_or_else(|| "`nan` has no order".to_string());
        }
        if let (Some(a), Some(b)) = (self.heap.as_str(a), self.heap.as_str(b)) {
            return Ok(a.cmp(b));
        }
        if let (Some(a), Some(b)) = (self.heap.as_list(a), self.heap.as_list(b)) {
            if depth > MAX_DEPTH {
                return Err("these lists are nested too deeply to compare".into());
            }
            for (a, b) in a.iter().zip(b.iter()) {
                let order = self.compare_at(a, b, depth + 1)?;
                if order != Ordering::Equal {
                    return Ok(order);
                }
            }
            return Ok(a.len().cmp(&b.len()));
        }
        Err(format!("cannot compare {} with {}", self.a(a), self.a(b)))
    }

    /// The type of a value with an article, for error messages.
    pub fn a(&self, value: Value) -> String {
        let name = self.heap.type_name(value);
        if self.heap.kind(value) == Kind::Nil {
            return "nil".into();
        }
        with_article(&name)
    }

    // --- Map keys ---

    pub fn key(&self, value: Value) -> Result<Key, String> {
        self.key_at(value, 0)
    }

    fn key_at(&self, value: Value, depth: usize) -> Result<Key, String> {
        if depth > MAX_DEPTH {
            return Err("this value is nested too deeply to be a map key".into());
        }
        let keys = |values: &[Value]| -> Result<Box<[Key]>, String> {
            values.iter().map(|&v| self.key_at(v, depth + 1)).collect()
        };
        Ok(match value {
            Value::Undef | Value::Nil => Key::Nil,
            Value::True => Key::Bool(true),
            Value::False => Key::Bool(false),
            Value::Int(n) => Key::Int(n),
            // Equal numbers have to be equal keys, so 1.0 becomes 1.
            Value::Float(n) => match n.get() {
                n if n.fract() == 0.0 && n.abs() < 9e15 => Key::Int(n as i64),
                n => Key::Float(n.to_bits()),
            },
            Value::Obj(id) => match self.heap.get(id) {
                Obj::Str(s) => Key::Str(s.clone()),
                Obj::List(items) => Key::List(keys(&items.to_vec())?),
                Obj::Instance { ty, fields } => Key::Instance(ty.0, keys(fields)?),
                _ => return Err(format!("{} cannot be a map key", self.a(value))),
            },
        })
    }

    /// Returns what a map stores as the key that the program sees. Lists are
    /// copied, because later changes must not affect the map.
    pub fn stored_key(&mut self, value: Value) -> Value {
        match self.heap.as_list(value) {
            Some(items) => {
                let items = items.copy();
                self.heap.alloc(Obj::List(items))
            }
            None => value,
        }
    }

    // --- Text ---

    /// The text of a value as `print` shows it.
    pub fn display(&self, value: Value) -> Rc<str> {
        match self.heap.as_str(value) {
            Some(text) => text.clone(),
            None => self.repr(value).into(),
        }
    }

    /// Appends the text of a value, without quotes around a string.
    pub fn write_display(&self, out: &mut String, value: Value) {
        match self.heap.as_str(value) {
            Some(text) => out.push_str(text),
            None => self.write_repr(out, value, 0),
        }
    }

    /// The text of a value as it would appear in a program.
    pub fn repr(&self, value: Value) -> String {
        let mut out = String::new();
        self.write_repr(&mut out, value, 0);
        out
    }

    fn write_repr(&self, out: &mut String, value: Value, depth: usize) {
        match value {
            Value::Undef | Value::Nil => out.push_str("nil"),
            Value::True => out.push_str("true"),
            Value::False => out.push_str("false"),
            Value::Int(n) => {
                let _ = write!(out, "{n}");
            }
            Value::Float(n) => write_float(out, n.get()),
            Value::Obj(_) if depth > MAX_DEPTH => out.push_str("..."),
            Value::Obj(id) => self.write_object(out, self.heap.get(id), depth + 1),
        }
    }

    fn write_object(&self, out: &mut String, obj: &Obj, depth: usize) {
        match obj {
            Obj::Str(text) => write_quoted(out, text),
            Obj::List(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    self.write_repr(out, item, depth);
                }
                out.push(']');
            }
            Obj::Map(map) => {
                out.push('{');
                for (i, (key, value)) in map.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    match self.heap.as_str(key) {
                        Some(name) if is_plain_key(name) => out.push_str(name),
                        _ => self.write_repr(out, key, depth),
                    }
                    out.push_str(": ");
                    self.write_repr(out, value, depth);
                }
                out.push('}');
            }
            Obj::Range(Range { start, end }) => {
                let _ = write!(out, "{start}..{end}");
            }
            Obj::Closure { function, .. } => {
                let _ = write!(out, "<fn {}>", function.name);
            }
            Obj::Native(native) => {
                let _ = write!(out, "<fn {}>", native.name);
            }
            Obj::Bound { method, .. } => self.write_repr(out, *method, depth),
            Obj::Type(ty) => {
                let _ = write!(out, "<type {}>", ty.name);
            }
            Obj::Instance { ty, fields } => {
                let ty = self.heap.ty(*ty);
                out.push_str(&ty.name);
                if fields.is_empty() {
                    return;
                }
                out.push('(');
                for (i, (&field, &name)) in fields.iter().zip(&ty.fields).enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    let _ = write!(out, "{}: ", self.symbols.name(name));
                    self.write_repr(out, field, depth);
                }
                out.push(')');
            }
            Obj::Generator(_) => out.push_str("<generator>"),
            Obj::Cell(value) => self.write_repr(out, *value, depth),
            Obj::Free(_) => out.push_str("<freed>"),
        }
    }
}

pub fn with_article(name: &str) -> String {
    let article = if name.starts_with(['a', 'e', 'i', 'o', 'u', 'A', 'E', 'I', 'O', 'U']) {
        "an"
    } else {
        "a"
    };
    match name {
        "nil" | "any" => name.into(),
        _ => format!("{article} {name}"),
    }
}

fn is_plain_key(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name.chars().all(|c| c.is_alphanumeric() || c == '_')
}

fn write_float(out: &mut String, n: f64) {
    let _ = if n.is_nan() {
        write!(out, "nan")
    } else if n.is_infinite() {
        write!(out, "{}", if n > 0.0 { "inf" } else { "-inf" })
    } else if n != 0.0 && !(1e-5..1e16).contains(&n.abs()) {
        write!(out, "{n:e}")
    } else if n.fract() == 0.0 {
        write!(out, "{n:.1}")
    } else {
        write!(out, "{n}")
    };
}

fn write_quoted(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '{' => out.push_str("\\{"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            '\x1b' => out.push_str("\\e"),
            c => out.push(c),
        }
    }
    out.push('"');
}
