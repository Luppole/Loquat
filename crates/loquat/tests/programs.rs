//! Runs the programs in `tests/programs` and the examples in the documentation
//! with the interpreter.

mod common;

use std::path::Path;
use std::rc::Rc;

use common::{check_document, check_folder, TestHost};
use loquat::Engine;

fn interpret(_: &mut Engine) {}

#[test]
fn language() {
    check_folder("language", interpret);
}

#[test]
fn library() {
    check_folder("library", interpret);
}

#[test]
fn errors() {
    check_folder("errors", interpret);
}

#[test]
fn language_guide() {
    check_document("docs/language.md", interpret);
}

#[test]
fn library_reference() {
    check_document("docs/library.md", interpret);
}

#[test]
fn library_reference_is_complete() {
    let engine = Engine::new(Box::new(TestHost(Rc::default())));
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/library.md");
    let text = std::fs::read_to_string(path).unwrap();
    let names = engine.builtin_names().into_iter();
    let missing: Vec<_> = names
        .filter(|name| {
            let forms = [
                format!("`{name}("),
                format!(".{name}("),
                format!("`{name}`"),
            ];
            !forms.iter().any(|form| text.contains(form))
        })
        .collect();
    assert!(missing.is_empty(), "not documented: {missing:?}");
}

#[test]
fn standard_modules() {
    common::check_standard_modules(interpret);
}

#[test]
fn guide_for_language_models() {
    check_document("docs/llms.md", interpret);
}
