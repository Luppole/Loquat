//! Runs the same programs as the tests of the interpreter, with machine code.

#[path = "../../loquat/tests/common/mod.rs"]
mod common;

use common::{check_document, check_folder};
use loquat::Engine;
use loquat_jit::Jit;

const STACK: usize = 64 << 20;

fn compile(engine: &mut Engine) {
    engine.set_machine(Box::new(Jit::new(STACK).unwrap()));
}

/// Runs a test with enough stack for programs with deep recursion.
fn with_stack(test: fn()) {
    let thread = std::thread::Builder::new().stack_size(STACK + (4 << 20));
    let result = thread.spawn(test).unwrap().join();
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

#[test]
fn language() {
    with_stack(|| check_folder("language", compile));
}

#[test]
fn library() {
    with_stack(|| check_folder("library", compile));
}

#[test]
fn errors() {
    with_stack(|| check_folder("errors", compile));
}

#[test]
fn language_guide() {
    with_stack(|| check_document("docs/language.md", compile));
}

#[test]
fn library_reference() {
    with_stack(|| check_document("docs/library.md", compile));
}

#[test]
fn standard_modules() {
    with_stack(|| common::check_standard_modules(compile));
}

#[test]
fn guide_for_language_models() {
    with_stack(|| check_document("docs/llms.md", compile));
}
