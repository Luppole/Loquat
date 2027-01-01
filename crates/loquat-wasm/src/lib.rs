//! Loquat for the browser, without any bindings generator.
//!
//! JavaScript writes the program to memory from [`alloc`], and calls [`run`],
//! [`disassemble`] or [`format`]. Results come back through the imported functions below.
//! `web/worker.js` is the other side of this interface.

// Talking to JavaScript takes raw pointers. The interpreter has no unsafe code.
#![cfg(target_arch = "wasm32")]

use std::rc::Rc;

use loquat::{Diagnostic, Engine, Host, Source};

mod js {
    #[link(wasm_import_module = "host")]
    unsafe extern "C" {
        /// Shows output of the program.
        pub fn write(text: *const u8, len: usize);
        /// Shows an error. `start` and `end` are byte offsets in the program.
        pub fn error(text: *const u8, len: usize, start: u32, end: u32);
        /// Milliseconds since some fixed moment.
        pub fn now() -> f64;
        /// A random number from 0 to 1.
        pub fn random() -> f64;
    }
}

struct Browser;

impl Host for Browser {
    fn write(&mut self, text: &str) {
        // SAFETY: the pointer and the length describe `text`, which JavaScript
        // copies before it returns.
        unsafe { js::write(text.as_ptr(), text.len()) }
    }

    fn now(&mut self) -> f64 {
        // SAFETY: no pointers are involved.
        unsafe { js::now() / 1000.0 }
    }

    fn random_seed(&mut self) -> u64 {
        // SAFETY: no pointers are involved.
        unsafe { js::random().to_bits() }
    }
}

fn report(error: &Diagnostic) {
    let text = error.render(false);
    // SAFETY: as in `Browser::write`.
    unsafe {
        js::error(text.as_ptr(), text.len(), error.span.start, error.span.end);
    }
}

/// Reserves memory for a program of `len` bytes.
#[unsafe(no_mangle)]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
    Box::into_raw(vec![0u8; len].into_boxed_slice()).cast()
}

/// Takes back the memory that [`alloc`] returned.
fn take_source(text: *mut u8, len: usize) -> Rc<Source> {
    // SAFETY: JavaScript passes the pointer and the length of one `alloc` call,
    // and uses neither again.
    let bytes = unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(text, len)) };
    Source::new("playground.loq", String::from_utf8_lossy(&bytes))
}

/// Runs a program and its tests. Returns whether there was no error.
#[unsafe(no_mangle)]
pub extern "C" fn run(text: *mut u8, len: usize) -> bool {
    let source = take_source(text, len);
    let mut engine = Engine::new(Box::new(Browser));
    let tests = match engine.run_tests(&source) {
        Ok(tests) => tests,
        Err(error) => {
            report(&error);
            return false;
        }
    };
    let mut passed = true;
    for test in tests {
        let result = if test.error.is_some() { "failed" } else { "ok" };
        Browser.write(&format!("test {}: {result}\n", test.name));
        if let Some(error) = test.error {
            passed = false;
            report(&error);
        }
    }
    passed
}

/// Writes the bytecode of a program. Returns whether it compiles.
#[unsafe(no_mangle)]
pub extern "C" fn disassemble(text: *mut u8, len: usize) -> bool {
    let source = take_source(text, len);
    let mut engine = Engine::new(Box::new(Browser));
    match engine.compile(&source) {
        Ok(function) => {
            Browser.write(&engine.disassemble(&function));
            true
        }
        Err(error) => {
            report(&error);
            false
        }
    }
}

/// Writes the program in the standard layout. Returns whether it has no mistakes
/// in its syntax.
#[unsafe(no_mangle)]
pub extern "C" fn format(text: *mut u8, len: usize) -> bool {
    match loquat::format(&take_source(text, len)) {
        Ok(text) => {
            Browser.write(&text);
            true
        }
        Err(error) => {
            report(&error);
            false
        }
    }
}
