//! Built-in functions and methods that are written in Rust.
//!
//! Functions that call back into the program, such as `map`, are written in
//! Loquat instead. They are in `prelude.loq`.

use std::cmp::Ordering;

use crate::context::Context;
use crate::diagnostic::arity_message;
use crate::list::List;
use crate::map::Map;
use crate::types::TypeId;
use crate::value::{Kind, Obj, ObjId, Range, Value};

type Args<'a> = &'a [Value];
type NativeResult = Result<Value, String>;

#[derive(Debug)]
pub struct Native {
    pub name: &'static str,
    /// The kind of value that this is a method of. The receiver is the first
    /// argument.
    pub method_of: Option<Kind>,
    required: usize,
    max: usize,
    run: fn(&mut Context, Args) -> NativeResult,
}

impl Native {
    pub fn call(&self, cx: &mut Context, args: Args) -> NativeResult {
        if !(self.required..=self.max).contains(&args.len()) {
            let receiver = usize::from(self.method_of.is_some());
            return Err(arity_message(
                self.name,
                self.required - receiver,
                self.max.saturating_sub(receiver),
                args.len() - receiver,
            ));
        }
        (self.run)(cx, args)
    }
}

/// The longest string or list that `*` may create.
pub const MAX_REPEAT: usize = 1 << 28;

const ANY: usize = usize::MAX;

const fn function(
    name: &'static str,
    required: usize,
    max: usize,
    run: fn(&mut Context, Args) -> NativeResult,
) -> Native {
    Native {
        name,
        method_of: None,
        required,
        max,
        run,
    }
}

/// `required` and `max` leave out the receiver.
const fn method(
    kind: Kind,
    name: &'static str,
    required: usize,
    max: usize,
    run: fn(&mut Context, Args) -> NativeResult,
) -> Native {
    Native {
        name,
        method_of: Some(kind),
        required: required + 1,
        max: max.saturating_add(1),
        run,
    }
}

pub static NATIVES: &[Native] = &[
    // Input and output
    function("print", 0, ANY, print),
    function("write", 0, ANY, write),
    function("input", 0, 1, input),
    function("read_file", 1, 1, read_file),
    function("write_file", 2, 2, write_file),
    function("args", 0, 0, args_list),
    function("clock", 0, 0, |cx, _| Ok(Value::float(cx.host.now()))),
    // Conversion
    function("str", 1, 1, to_str),
    function("repr", 1, 1, repr),
    function("int", 1, 1, to_int),
    function("float", 1, 1, to_float),
    function("type", 1, 1, type_of),
    function("len", 1, 1, len),
    function("chr", 1, 1, chr),
    function("ord", 1, 1, ord),
    function("fixed", 2, 2, fixed),
    // Numbers
    function("abs", 1, 1, abs),
    function("floor", 1, 1, |cx, a| whole(cx, a, f64::floor)),
    function("ceil", 1, 1, |cx, a| whole(cx, a, f64::ceil)),
    function("round", 1, 2, round),
    function("sqrt", 1, 1, |cx, a| math(cx, a, f64::sqrt)),
    function("sin", 1, 1, |cx, a| math(cx, a, f64::sin)),
    function("cos", 1, 1, |cx, a| math(cx, a, f64::cos)),
    function("tan", 1, 1, |cx, a| math(cx, a, f64::tan)),
    function("exp", 1, 1, |cx, a| math(cx, a, f64::exp)),
    function("log", 1, 1, |cx, a| math(cx, a, f64::ln)),
    function("atan2", 2, 2, atan2),
    function("min", 1, ANY, |cx, a| extreme(cx, a, Ordering::Less)),
    function("max", 1, ANY, |cx, a| extreme(cx, a, Ordering::Greater)),
    function("random", 0, 0, random),
    function("random_int", 2, 2, random_int),
    function("seed", 1, 1, seed),
    function("bit_and", 2, 2, |cx, a| bits(cx, a, |x, y| x & y)),
    function("bit_or", 2, 2, |cx, a| bits(cx, a, |x, y| x | y)),
    function("bit_xor", 2, 2, |cx, a| bits(cx, a, |x, y| x ^ y)),
    function("shift_left", 2, 2, |cx, a| {
        bits(cx, a, |x, y| {
            x.checked_shl(y.try_into().unwrap_or(64)).unwrap_or(0)
        })
    }),
    function("shift_right", 2, 2, |cx, a| {
        bits(cx, a, |x, y| x >> y.clamp(0, 63))
    }),
    function("_sort", 2, 2, sort_by_keys),
    function("_zero", 1, 1, zero),
    // Lists
    method(Kind::List, "push", 1, ANY, push),
    method(Kind::List, "pop", 0, 0, |cx, a| {
        Ok(list_mut(cx, a[0]).pop().ok_or(NOTHING_TO_POP)?)
    }),
    method(Kind::List, "insert", 2, 2, insert),
    method(Kind::List, "remove", 1, 1, list_remove),
    method(Kind::List, "extend", 1, 1, extend),
    method(Kind::List, "clear", 0, 0, |cx, a| {
        list_mut(cx, a[0]).clear();
        Ok(Value::Nil)
    }),
    method(Kind::List, "copy", 0, 0, |cx, a| {
        let items = list(cx, a[0]).copy();
        Ok(cx.heap.alloc(Obj::List(items)))
    }),
    method(Kind::List, "contains", 1, 1, |cx, a| {
        contains(cx, a[0], a[1]).map(Value::bool)
    }),
    method(Kind::List, "index_of", 1, 1, |cx, a| {
        let at = list(cx, a[0]).iter().position(|v| cx.equals(v, a[1]));
        Ok(at.map_or(Value::Nil, |i| Value::Int(i as i64)))
    }),
    method(Kind::List, "join", 0, 1, join),
    method(Kind::List, "reverse", 0, 0, |cx, a| {
        let items = list(cx, a[0]).reversed();
        Ok(cx.heap.alloc(Obj::List(items)))
    }),
    method(Kind::List, "first", 0, 0, |cx, a| {
        Ok(list(cx, a[0]).get(0).unwrap_or(Value::Nil))
    }),
    method(Kind::List, "last", 0, 0, |cx, a| {
        Ok(list(cx, a[0]).iter().next_back().unwrap_or(Value::Nil))
    }),
    // Strings
    method(Kind::Str, "upper", 0, 0, |cx, a| {
        let text = text(cx, a[0])?.to_uppercase();
        Ok(cx.heap.alloc_str(text))
    }),
    method(Kind::Str, "lower", 0, 0, |cx, a| {
        let text = text(cx, a[0])?.to_lowercase();
        Ok(cx.heap.alloc_str(text))
    }),
    method(Kind::Str, "trim", 0, 0, |cx, a| {
        let text = text(cx, a[0])?.trim().to_string();
        Ok(cx.heap.alloc_str(text))
    }),
    method(Kind::Str, "split", 0, 1, split),
    method(Kind::Str, "lines", 0, 0, |cx, a| {
        let lines = text(cx, a[0])?.lines().map(String::from).collect();
        Ok(strings(cx, lines))
    }),
    method(Kind::Str, "chars", 0, 0, |cx, a| {
        let chars = text(cx, a[0])?.chars().map(String::from).collect();
        Ok(strings(cx, chars))
    }),
    method(Kind::Str, "replace", 2, 2, |cx, a| {
        let result = text(cx, a[0])?.replace(text(cx, a[1])?, text(cx, a[2])?);
        Ok(cx.heap.alloc_str(result))
    }),
    method(Kind::Str, "contains", 1, 1, |cx, a| {
        contains(cx, a[0], a[1]).map(Value::bool)
    }),
    method(Kind::Str, "starts_with", 1, 1, |cx, a| {
        Ok(Value::bool(text(cx, a[0])?.starts_with(text(cx, a[1])?)))
    }),
    method(Kind::Str, "ends_with", 1, 1, |cx, a| {
        Ok(Value::bool(text(cx, a[0])?.ends_with(text(cx, a[1])?)))
    }),
    method(Kind::Str, "index_of", 1, 1, |cx, a| {
        let whole = text(cx, a[0])?;
        let at = whole.find(text(cx, a[1])?);
        Ok(at.map_or(
            Value::Nil,
            |i| Value::Int(whole[..i].chars().count() as i64),
        ))
    }),
    method(Kind::Str, "pad_left", 1, 2, |cx, a| pad(cx, a, true)),
    method(Kind::Str, "pad_right", 1, 2, |cx, a| pad(cx, a, false)),
    // Maps
    method(Kind::Map, "get", 1, 2, |cx, a| {
        let key = cx.key(a[1])?;
        let default = a.get(2).copied().unwrap_or(Value::Nil);
        Ok(map(cx, a[0]).get(&key).unwrap_or(default))
    }),
    method(Kind::Map, "has", 1, 1, |cx, a| {
        contains(cx, a[0], a[1]).map(Value::bool)
    }),
    method(Kind::Map, "remove", 1, 1, |cx, a| {
        let key = cx.key(a[1])?;
        Ok(map_mut(cx, a[0]).remove(&key).unwrap_or(Value::Nil))
    }),
    method(Kind::Map, "keys", 0, 0, |cx, a| {
        let keys = map(cx, a[0]).iter().map(|(k, _)| k).collect();
        Ok(cx.heap.alloc_list(keys))
    }),
    method(Kind::Map, "values", 0, 0, |cx, a| {
        let values = map(cx, a[0]).iter().map(|(_, v)| v).collect();
        Ok(cx.heap.alloc_list(values))
    }),
    method(Kind::Map, "entries", 0, 0, |cx, a| {
        let entries: Vec<_> = map(cx, a[0]).iter().collect();
        let pairs = entries
            .into_iter()
            .map(|(k, v)| cx.heap.alloc_list(vec![k, v]))
            .collect();
        Ok(cx.heap.alloc_list(pairs))
    }),
    method(Kind::Map, "clear", 0, 0, |cx, a| {
        map_mut(cx, a[0]).clear();
        Ok(Value::Nil)
    }),
    method(Kind::Map, "copy", 0, 0, |cx, a| {
        let copy = Box::new(map(cx, a[0]).clone());
        Ok(cx.heap.alloc(Obj::Map(copy)))
    }),
    // Ranges
    method(Kind::Range, "contains", 1, 1, |cx, a| {
        contains(cx, a[0], a[1]).map(Value::bool)
    }),
];

// --- Reading arguments ---

fn id(value: Value) -> ObjId {
    match value {
        Value::Obj(id) => id,
        other => unreachable!("expected an object, found {other:?}"),
    }
}

/// The receiver of a list method. The method table guarantees its type.
fn list(cx: &Context, value: Value) -> &List {
    match cx.heap.get(id(value)) {
        Obj::List(items) => items,
        other => unreachable!("expected a list, found {other:?}"),
    }
}

fn list_mut(cx: &mut Context, value: Value) -> &mut List {
    match cx.heap.get_mut(id(value)) {
        Obj::List(items) => items,
        other => unreachable!("expected a list, found {other:?}"),
    }
}

fn map(cx: &Context, value: Value) -> &Map {
    match cx.heap.get(id(value)) {
        Obj::Map(map) => map,
        other => unreachable!("expected a map, found {other:?}"),
    }
}

fn map_mut(cx: &mut Context, value: Value) -> &mut Map {
    match cx.heap.get_mut(id(value)) {
        Obj::Map(map) => map,
        other => unreachable!("expected a map, found {other:?}"),
    }
}

fn text(cx: &Context, value: Value) -> Result<&str, String> {
    match cx.heap.as_str(value) {
        Some(text) => Ok(text),
        None => Err(format!("expected a string, found {}", cx.a(value))),
    }
}

fn integer(cx: &Context, value: Value) -> Result<i64, String> {
    match value {
        Value::Int(n) => Ok(n),
        _ => Err(format!("expected an int, found {}", cx.a(value))),
    }
}

fn number(cx: &Context, value: Value) -> Result<f64, String> {
    match value {
        Value::Int(n) => Ok(n as f64),
        Value::Float(n) => Ok(n.get()),
        _ => Err(format!("expected a number, found {}", cx.a(value))),
    }
}

fn strings(cx: &mut Context, items: Vec<String>) -> Value {
    let items = items.into_iter().map(|s| cx.heap.alloc_str(s)).collect();
    cx.heap.alloc_list(items)
}

/// The positions that a slice covers. Indexes outside of the list are fine.
pub fn slice_bounds(start: i64, end: i64, len: usize) -> std::ops::Range<usize> {
    let clamp = |i: i64| {
        let i = if i < 0 { i + len as i64 } else { i };
        i.clamp(0, len as i64) as usize
    };
    let start = clamp(start);
    start..clamp(end).max(start)
}

pub fn repeat_list(items: &List, times: i64) -> Result<List, String> {
    let times = times.max(0) as usize;
    match items.len().checked_mul(times) {
        Some(len) if len <= MAX_REPEAT => Ok(items.repeat(times)),
        _ => Err("this list is too long".into()),
    }
}

/// Turns an index, which may count from the end, into a position.
pub fn position(index: i64, len: usize) -> Option<usize> {
    let index = if index < 0 { index + len as i64 } else { index };
    usize::try_from(index).ok().filter(|&i| i < len)
}

// --- Input and output ---

fn joined(cx: &Context, args: Args) -> String {
    let mut out = String::new();
    for (i, &arg) in args.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        cx.write_display(&mut out, arg);
    }
    out
}

fn print(cx: &mut Context, args: Args) -> NativeResult {
    let mut out = joined(cx, args);
    out.push('\n');
    cx.host.write(&out);
    Ok(Value::Nil)
}

fn write(cx: &mut Context, args: Args) -> NativeResult {
    let out = joined(cx, args);
    cx.host.write(&out);
    Ok(Value::Nil)
}

fn input(cx: &mut Context, args: Args) -> NativeResult {
    write(cx, args)?;
    Ok(match cx.host.read_line() {
        Some(line) => cx.heap.alloc_str(line),
        None => Value::Nil,
    })
}

fn read_file(cx: &mut Context, args: Args) -> NativeResult {
    let path = text(cx, args[0])?.to_string();
    let content = cx.host.read_file(&path)?;
    Ok(cx.heap.alloc_str(content))
}

fn write_file(cx: &mut Context, args: Args) -> NativeResult {
    let path = text(cx, args[0])?.to_string();
    let content = cx.display(args[1]);
    cx.host.write_file(&path, &content)?;
    Ok(Value::Nil)
}

fn args_list(cx: &mut Context, _: Args) -> NativeResult {
    let args = cx.host.args();
    Ok(strings(cx, args))
}

// --- Conversion ---

fn to_str(cx: &mut Context, args: Args) -> NativeResult {
    let text = cx.display(args[0]);
    Ok(cx.heap.alloc_str(text))
}

fn repr(cx: &mut Context, args: Args) -> NativeResult {
    let text = cx.repr(args[0]);
    Ok(cx.heap.alloc_str(text))
}

fn float_to_int(n: f64) -> NativeResult {
    if n.is_finite() && n.abs() < 9.2e18 {
        Ok(Value::Int(n as i64))
    } else {
        Err(format!("{n} does not fit in an int"))
    }
}

fn to_int(cx: &mut Context, args: Args) -> NativeResult {
    match args[0] {
        Value::Int(_) => Ok(args[0]),
        Value::Float(n) => float_to_int(n.get()),
        Value::True => Ok(Value::Int(1)),
        Value::False => Ok(Value::Int(0)),
        value => {
            let text = text(cx, value)?;
            match text.trim().parse() {
                Ok(n) => Ok(Value::Int(n)),
                Err(_) => Err(format!("{} is not an integer", cx.repr(value))),
            }
        }
    }
}

fn to_float(cx: &mut Context, args: Args) -> NativeResult {
    match args[0] {
        Value::Int(n) => Ok(Value::float(n as f64)),
        Value::Float(_) => Ok(args[0]),
        value => {
            let text = text(cx, value)?;
            match text.trim().parse() {
                Ok(n) => Ok(Value::float(n)),
                Err(_) => Err(format!("{} is not a number", cx.repr(value))),
            }
        }
    }
}

fn type_of(cx: &mut Context, args: Args) -> NativeResult {
    let name = cx.heap.type_name(args[0]);
    Ok(cx.heap.alloc_str(name))
}

fn len(cx: &mut Context, args: Args) -> NativeResult {
    if let Value::Obj(id) = args[0] {
        let len = match cx.heap.get(id) {
            Obj::Str(text) if text.is_ascii() => text.len() as i64,
            Obj::Str(text) => text.chars().count() as i64,
            Obj::List(items) => items.len() as i64,
            Obj::Map(map) => map.len() as i64,
            Obj::Range(range) => range.len(),
            _ => return Err(format!("{} has no length", cx.a(args[0]))),
        };
        return Ok(Value::Int(len));
    }
    Err(format!("{} has no length", cx.a(args[0])))
}

fn chr(cx: &mut Context, args: Args) -> NativeResult {
    let code = integer(cx, args[0])?;
    match u32::try_from(code).ok().and_then(char::from_u32) {
        Some(c) => Ok(cx.heap.alloc_str(c.to_string())),
        None => Err(format!("{code} is not a character code")),
    }
}

fn ord(cx: &mut Context, args: Args) -> NativeResult {
    let mut chars = text(cx, args[0])?.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => Ok(Value::Int(i64::from(u32::from(c)))),
        _ => Err("`ord` needs a string with one character".into()),
    }
}

fn fixed(cx: &mut Context, args: Args) -> NativeResult {
    let n = number(cx, args[0])?;
    let digits = integer(cx, args[1])?.clamp(0, 100) as usize;
    Ok(cx.heap.alloc_str(format!("{n:.digits$}")))
}

// --- Numbers ---

fn math(cx: &mut Context, args: Args, f: fn(f64) -> f64) -> NativeResult {
    number(cx, args[0]).map(|n| Value::float(f(n)))
}

fn whole(cx: &mut Context, args: Args, f: fn(f64) -> f64) -> NativeResult {
    match args[0] {
        Value::Int(_) => Ok(args[0]),
        value => float_to_int(f(number(cx, value)?)),
    }
}

fn round(cx: &mut Context, args: Args) -> NativeResult {
    let Some(&digits) = args.get(1) else {
        return whole(cx, args, f64::round);
    };
    let scale = 10f64.powi(integer(cx, digits)?.clamp(-300, 300) as i32);
    let n = number(cx, args[0])?;
    Ok(Value::float((n * scale).round() / scale))
}

/// `first` and `last` give nil for an empty list, but a program that pops has to
/// know that there is something, and typed code could not hold the nil.
pub const NOTHING_TO_POP: &str = "this list is empty, so there is nothing to pop";

/// The sum of no items, which is a float for a `[float]`.
fn zero(cx: &mut Context, args: Args) -> NativeResult {
    let list = cx.heap.as_list(args[0]);
    let is_floats = list.is_some_and(|list| list.item_type() == Some(TypeId::FLOAT));
    Ok(if is_floats {
        Value::float(0.0)
    } else {
        Value::Int(0)
    })
}

fn atan2(cx: &mut Context, args: Args) -> NativeResult {
    let (y, x) = (number(cx, args[0])?, number(cx, args[1])?);
    Ok(Value::float(y.atan2(x)))
}

fn abs(cx: &mut Context, args: Args) -> NativeResult {
    match args[0] {
        Value::Int(n) => n
            .checked_abs()
            .map(Value::Int)
            .ok_or_else(|| crate::vm::OVERFLOW.into()),
        value => number(cx, value).map(|n| Value::float(n.abs())),
    }
}

/// The smallest or largest of the arguments, or of the items of one list.
fn extreme(cx: &mut Context, args: Args, wanted: Ordering) -> NativeResult {
    if let [only] = args {
        return match cx.heap.as_list(*only) {
            Some(items) => extreme_of(cx, items.iter(), wanted),
            None => Err(format!("expected a list, found {}", cx.a(*only))),
        };
    }
    extreme_of(cx, args.iter().copied(), wanted)
}

pub fn extreme_of(
    cx: &Context,
    mut items: impl Iterator<Item = Value>,
    wanted: Ordering,
) -> NativeResult {
    let Some(mut best) = items.next() else {
        return Err("this list is empty, so it has no smallest or largest item".into());
    };
    for item in items {
        if cx.compare(item, best)? == wanted {
            best = item;
        }
    }
    Ok(best)
}

fn random(cx: &mut Context, _: Args) -> NativeResult {
    let bits = cx.random_bits() >> 11;
    Ok(Value::float(bits as f64 / (1u64 << 53) as f64))
}

fn random_int(cx: &mut Context, args: Args) -> NativeResult {
    let (low, high) = (integer(cx, args[0])?, integer(cx, args[1])?);
    random_between(cx, low, high).map(Value::Int)
}

pub fn random_between(cx: &mut Context, low: i64, high: i64) -> Result<i64, String> {
    if low > high {
        return Err(format!("there is no integer from {low} to {high}"));
    }
    let count = high.wrapping_sub(low) as u64;
    let bits = cx.random_bits();
    let offset = match count.checked_add(1) {
        Some(count) => ((u128::from(bits) * u128::from(count)) >> 64) as u64,
        None => bits,
    };
    Ok(low.wrapping_add(offset as i64))
}

fn seed(cx: &mut Context, args: Args) -> NativeResult {
    let seed = integer(cx, args[0])? as u64;
    // Nearby seeds should give unrelated numbers, and the state cannot be 0.
    cx.rng = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0x2545_f491_4f6c_dd1d;
    cx.rng = cx.rng.max(1);
    Ok(Value::Nil)
}

fn bits(cx: &mut Context, args: Args, f: fn(i64, i64) -> i64) -> NativeResult {
    Ok(Value::Int(f(integer(cx, args[0])?, integer(cx, args[1])?)))
}

// --- Lists ---

fn push(cx: &mut Context, args: Args) -> NativeResult {
    for &item in &args[1..] {
        let item = match list(cx, args[0]).accepts(item) {
            true => item,
            false => cx.conform_item(args[0], item)?,
        };
        let items = list_mut(cx, args[0]);
        let before = items.bytes();
        items.push(item);
        let grown = items.bytes().saturating_sub(before);
        cx.heap.grew(grown);
    }
    Ok(Value::Nil)
}

fn insert(cx: &mut Context, args: Args) -> NativeResult {
    let index = integer(cx, args[1])?;
    let item = cx.conform_item(args[0], args[2])?;
    let items = list_mut(cx, args[0]);
    // The position after the last item is allowed too.
    let at = if index == items.len() as i64 {
        items.len()
    } else {
        position(index, items.len()).ok_or_else(|| out_of_bounds(index, items.len()))?
    };
    items.insert(at, item);
    Ok(Value::Nil)
}

pub fn out_of_bounds(index: i64, len: usize) -> String {
    match len {
        0 => format!("index {index} is out of bounds, because it is empty"),
        1 => format!("index {index} is out of bounds for 1 item"),
        _ => format!("index {index} is out of bounds for {len} items"),
    }
}

fn list_remove(cx: &mut Context, args: Args) -> NativeResult {
    let index = integer(cx, args[1])?;
    let items = list_mut(cx, args[0]);
    let at = position(index, items.len()).ok_or_else(|| out_of_bounds(index, items.len()))?;
    Ok(items.remove(at))
}

fn extend(cx: &mut Context, args: Args) -> NativeResult {
    let Some(items) = cx.heap.as_list(args[1]) else {
        return Err(format!("expected a list, found {}", cx.a(args[1])));
    };
    let mut items = items.copy();
    if let Some(ty) = list(cx, args[0]).item_type() {
        if !items.holds(ty) {
            let converted = items.iter().map(|item| cx.conform_item(args[0], item));
            items = List::new(converted.collect::<Result<_, _>>()?);
        }
    }
    cx.heap.grew(items.bytes());
    list_mut(cx, args[0]).extend(&items);
    Ok(Value::Nil)
}

fn join(cx: &mut Context, args: Args) -> NativeResult {
    let separator = match args.get(1) {
        Some(&separator) => text(cx, separator)?,
        None => "",
    };
    let mut out = String::new();
    for (i, item) in list(cx, args[0]).iter().enumerate() {
        if i > 0 {
            out.push_str(separator);
        }
        cx.write_display(&mut out, item);
    }
    Ok(cx.heap.alloc_str(out))
}

/// Sorts a list by the keys in another list. Equal items keep their order.
fn sort_by_keys(cx: &mut Context, args: Args) -> NativeResult {
    let (Some(items), Some(keys)) = (cx.heap.as_list(args[0]), cx.heap.as_list(args[1])) else {
        return Err("expected two lists".into());
    };
    if args[0].same_object(args[1]) && items.holds_numbers() {
        let sorted = items.sorted()?;
        return Ok(cx.heap.alloc(Obj::List(sorted)));
    }
    let pairs = keys.iter().zip(items.iter()).collect();
    let sorted = merge_sort(cx, pairs)?;
    let items = sorted.into_iter().map(|(_, item)| item).collect();
    Ok(cx.heap.alloc_list(items))
}

/// The standard library may panic when a comparison is inconsistent, which
/// happens here when values have no order. This version reports the error.
fn merge_sort(cx: &Context, mut pairs: Vec<(Value, Value)>) -> Result<Vec<(Value, Value)>, String> {
    let mut merged = Vec::with_capacity(pairs.len());
    let mut width = 1;
    while width < pairs.len() {
        for run in pairs.chunks(2 * width) {
            let (mut left, mut right) = run.split_at(width.min(run.len()));
            while let (Some(a), Some(b)) = (left.first(), right.first()) {
                if cx.compare(b.0, a.0)? == Ordering::Less {
                    merged.push(*b);
                    right = &right[1..];
                } else {
                    merged.push(*a);
                    left = &left[1..];
                }
            }
            merged.extend_from_slice(left);
            merged.extend_from_slice(right);
        }
        std::mem::swap(&mut pairs, &mut merged);
        merged.clear();
        width *= 2;
    }
    Ok(pairs)
}

/// Implements `in` for every kind of collection.
pub fn contains(cx: &Context, collection: Value, item: Value) -> Result<bool, String> {
    let fail = || Err(format!("cannot look for items in {}", cx.a(collection)));
    let Value::Obj(id) = collection else {
        return fail();
    };
    match cx.heap.get(id) {
        Obj::List(items) => Ok(items.iter().any(|v| cx.equals(v, item))),
        Obj::Map(map) => Ok(map.contains(&cx.key(item)?)),
        Obj::Str(whole) => Ok(whole.contains(text(cx, item)?)),
        Obj::Range(Range { start, end }) => Ok(match item {
            Value::Int(n) => (*start..*end).contains(&n),
            _ => false,
        }),
        _ => fail(),
    }
}

// --- Strings ---

fn split(cx: &mut Context, args: Args) -> NativeResult {
    let whole = text(cx, args[0])?;
    let parts = match args.get(1) {
        None => whole.split_whitespace().map(String::from).collect(),
        Some(&separator) => {
            let separator = text(cx, separator)?;
            if separator.is_empty() {
                return Err("the separator is empty, use `chars` to get characters".into());
            }
            whole.split(separator).map(String::from).collect()
        }
    };
    Ok(strings(cx, parts))
}

fn pad(cx: &mut Context, args: Args, left: bool) -> NativeResult {
    let whole = text(cx, args[0])?;
    let width = integer(cx, args[1])?;
    let fill = match args.get(2) {
        Some(&fill) => text(cx, fill)?,
        None => " ",
    };
    if width > 1 << 24 {
        return Err("this width is too large".into());
    }
    let missing = (width - whole.chars().count() as i64).max(0) as usize;
    let padding: String = fill.chars().cycle().take(missing).collect();
    let result = if left {
        padding + whole
    } else {
        whole.to_string() + &padding
    };
    Ok(cx.heap.alloc_str(result))
}
