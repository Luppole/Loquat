//! What machine code calls for everything that is not a few instructions.

use std::cmp::Ordering;
use std::ffi::c_void;
use std::rc::Rc;

use loquat::diagnostic::Span;
use loquat::ir::FuncId;
use loquat::machine::{out_of_bounds, Runtime};
use loquat::natives::NOTHING_TO_POP;
use loquat::types::TypeId;
use loquat::vm::{float_pow, float_rem, int_pow, NEGATIVE_POWER, OVERFLOW};

/// The longest list of calls that an error keeps.
const MAX_TRACE: usize = 50_000;

/// The state of a call into machine code, which knows the first five fields.
#[repr(C)]
pub struct Context {
    pub table: *const usize,
    /// The first free place for a root.
    pub roots_top: *mut u64,
    pub roots_end: *mut u64,
    pub stack_limit: usize,
    pub failed: u64,

    pub roots: *const u64,
    pub runtime: *mut c_void,
    pub sites: *const Vec<(FuncId, Span)>,
    pub messages: *const Vec<Rc<str>>,
    pub message: String,
    pub trace: Vec<(FuncId, Span)>,
}

pub const TABLE: i32 = 0;
pub const ROOTS_TOP: i32 = 8;
pub const ROOTS_END: i32 = 16;
pub const STACK_LIMIT: i32 = 24;
pub const FAILED: i32 = 32;

impl Context {
    fn runtime(&mut self) -> &mut Runtime<'static> {
        // SAFETY: `Jit::call` stores a pointer that is valid and unique while
        // the machine code runs. Helpers do not keep the reference.
        unsafe { &mut *self.runtime.cast() }
    }

    fn refresh(&mut self) {
        self.table = self.runtime().addresses().as_ptr();
    }

    fn fail(&mut self, message: String, site: u64) -> u64 {
        self.failed = 1;
        self.message = message;
        unwind(self, site);
        0
    }

    fn collect(&mut self) {
        // SAFETY: both pointers are in the vector of roots, in this order.
        let roots = unsafe {
            let count = self.roots_top.offset_from(self.roots) as usize;
            std::slice::from_raw_parts(self.roots, count)
        };
        self.runtime().collect_garbage(roots);
    }
}

/// Every helper with this signature gets up to three raw values, and the place
/// in the program that an error should blame.
pub type Helper = extern "C" fn(&mut Context, u64, u64, u64, u64) -> u64;

/// Why machine code failed.
#[derive(Clone, Copy)]
#[repr(u64)]
pub enum Error {
    Overflow,
    DivisionByZero,
    OutOfBounds,
    NotAnInt,
    NanOrder,
    NothingToPop,
    TooDeep,
    Message,
}

pub extern "C" fn raise(cx: &mut Context, error: u64, a: u64, b: u64, site: u64) -> u64 {
    const CODES: [Error; 8] = [
        Error::Overflow,
        Error::DivisionByZero,
        Error::OutOfBounds,
        Error::NotAnInt,
        Error::NanOrder,
        Error::NothingToPop,
        Error::TooDeep,
        Error::Message,
    ];
    let message = match CODES[error as usize] {
        Error::Overflow => OVERFLOW.to_string(),
        Error::DivisionByZero => "division by zero".into(),
        Error::OutOfBounds => out_of_bounds(a as i64, b as usize),
        Error::NotAnInt => format!("{} does not fit in an int", f64::from_bits(a)),
        Error::NanOrder => "`nan` has no order".into(),
        Error::NothingToPop => NOTHING_TO_POP.into(),
        Error::TooDeep => "too many nested calls, is this recursion endless?".into(),
        // SAFETY: the vector belongs to the compiler, which outlives the call.
        Error::Message => unsafe { (&*cx.messages)[a as usize].to_string() },
    };
    cx.fail(message, site)
}

/// Notes that an error passed through a call.
pub extern "C" fn unwound(cx: &mut Context, _: u64, _: u64, _: u64, site: u64) -> u64 {
    unwind(cx, site);
    0
}

fn unwind(cx: &mut Context, site: u64) {
    if cx.trace.len() < MAX_TRACE {
        // SAFETY: as above.
        let site = unsafe { (&*cx.sites)[site as usize] };
        cx.trace.push(site);
    }
}

/// Turns a result into its value, or fails.
fn check(cx: &mut Context, result: Result<u64, String>, site: u64) -> u64 {
    match result {
        Ok(value) => value,
        Err(message) => cx.fail(message, site),
    }
}

/// Runs code that makes an object.
fn allocate(cx: &mut Context, make: impl FnOnce(&mut Runtime) -> u64) -> u64 {
    cx.collect();
    let id = make(cx.runtime());
    cx.refresh();
    id
}

// --- Numbers ---

pub extern "C" fn power(cx: &mut Context, base: u64, exponent: u64, _: u64, site: u64) -> u64 {
    let (base, exponent) = (base as i64, exponent as i64);
    if exponent < 0 {
        return cx.fail(NEGATIVE_POWER.into(), site);
    }
    match int_pow(base, exponent) {
        Some(result) => result as u64,
        None => cx.fail(OVERFLOW.into(), site),
    }
}

pub extern "C" fn random(cx: &mut Context, _: u64, _: u64, _: u64, _: u64) -> u64 {
    let bits = cx.runtime().random_bits() >> 11;
    (bits as f64 / (1u64 << 53) as f64).to_bits()
}

pub extern "C" fn random_int(cx: &mut Context, low: u64, high: u64, _: u64, site: u64) -> u64 {
    let result = cx.runtime().random_int(low as i64, high as i64);
    check(cx, result.map(|n| n as u64), site)
}

macro_rules! math {
    ($($name:ident => $f:expr),* $(,)?) => {
        $(pub extern "C" fn $name(x: f64) -> f64 { $f(x) })*
    };
}

math! {
    sin => f64::sin,
    cos => f64::cos,
    tan => f64::tan,
    exp => f64::exp,
    log => f64::ln,
}

pub extern "C" fn atan2(y: f64, x: f64) -> f64 {
    y.atan2(x)
}

pub extern "C" fn rem(a: f64, b: f64) -> f64 {
    float_rem(a, b)
}

pub extern "C" fn pow(a: f64, b: f64) -> f64 {
    float_pow(a, b)
}

pub extern "C" fn round(x: f64) -> f64 {
    x.round()
}

// --- Objects ---

fn ty(raw: u64) -> TypeId {
    TypeId(raw as u16)
}

pub extern "C" fn new_list(cx: &mut Context, item: u64, len: u64, _: u64, _: u64) -> u64 {
    allocate(cx, |rt| rt.new_list(ty(item), len as usize))
}

pub extern "C" fn new_struct(cx: &mut Context, of: u64, _: u64, _: u64, _: u64) -> u64 {
    allocate(cx, |rt| rt.new_struct(ty(of)))
}

pub extern "C" fn bool_field(cx: &mut Context, id: u64, field: u64, _: u64, _: u64) -> u64 {
    u64::from(cx.runtime().bool_field(id, field as usize))
}

pub extern "C" fn set_bool_field(cx: &mut Context, id: u64, field: u64, to: u64, _: u64) -> u64 {
    cx.runtime().set_bool_field(id, field as usize, to != 0);
    0
}

pub extern "C" fn copy(cx: &mut Context, id: u64, _: u64, _: u64, _: u64) -> u64 {
    allocate(cx, |rt| rt.copy(id))
}

pub extern "C" fn reverse(cx: &mut Context, id: u64, _: u64, _: u64, _: u64) -> u64 {
    allocate(cx, |rt| rt.reversed(id))
}

pub extern "C" fn concat(cx: &mut Context, a: u64, b: u64, _: u64, _: u64) -> u64 {
    allocate(cx, |rt| rt.concatenate(a, b))
}

pub extern "C" fn slice(cx: &mut Context, id: u64, start: u64, end: u64, _: u64) -> u64 {
    allocate(cx, |rt| rt.slice(id, start as i64, end as i64))
}

pub extern "C" fn repeat(cx: &mut Context, id: u64, times: u64, _: u64, site: u64) -> u64 {
    cx.collect();
    let result = cx.runtime().repeat(id, times as i64);
    cx.refresh();
    check(cx, result, site)
}

pub extern "C" fn sort(cx: &mut Context, id: u64, _: u64, _: u64, site: u64) -> u64 {
    cx.collect();
    let result = cx.runtime().sorted(id);
    cx.refresh();
    check(cx, result, site)
}

pub extern "C" fn push(cx: &mut Context, id: u64, item: u64, _: u64, _: u64) -> u64 {
    cx.runtime().push(id, item);
    0
}

pub extern "C" fn reserve(cx: &mut Context, id: u64, _: u64, _: u64, _: u64) -> u64 {
    cx.runtime().reserve(id);
    0
}

pub extern "C" fn insert(cx: &mut Context, id: u64, at: u64, item: u64, site: u64) -> u64 {
    let result = cx.runtime().insert(id, at as i64, item);
    check(cx, result.map(|()| 0), site)
}

pub extern "C" fn remove(cx: &mut Context, id: u64, at: u64, _: u64, site: u64) -> u64 {
    let result = cx.runtime().remove(id, at as i64);
    check(cx, result, site)
}

pub extern "C" fn extend(cx: &mut Context, id: u64, other: u64, _: u64, _: u64) -> u64 {
    cx.runtime().extend(id, other);
    0
}

pub extern "C" fn contains(cx: &mut Context, id: u64, item: u64, _: u64, _: u64) -> u64 {
    u64::from(cx.runtime().contains(id, item))
}

pub extern "C" fn sum(cx: &mut Context, id: u64, _: u64, _: u64, site: u64) -> u64 {
    let result = cx.runtime().sum(id);
    check(cx, result, site)
}

pub extern "C" fn smallest(cx: &mut Context, id: u64, _: u64, _: u64, site: u64) -> u64 {
    let result = cx.runtime().extreme(id, Ordering::Less);
    check(cx, result, site)
}

pub extern "C" fn largest(cx: &mut Context, id: u64, _: u64, _: u64, site: u64) -> u64 {
    let result = cx.runtime().extreme(id, Ordering::Greater);
    check(cx, result, site)
}
