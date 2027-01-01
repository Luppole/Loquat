//! The Loquat programming language.

#![forbid(unsafe_code)]

pub mod ast;
pub mod bytecode;
pub mod compiler;
pub mod context;
pub mod diagnostic;
pub mod globals;
pub mod heap;
mod host;
pub mod lexer;
pub mod map;
pub mod natives;
pub mod parser;
pub mod symbol;
pub mod value;
pub mod vm;

pub use host::Host;
