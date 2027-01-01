//! The Loquat programming language.
//!
//! Source text goes through [`lexer`], [`parser`] and [`compiler`], and the
//! resulting [`bytecode`] runs in the [`vm`]. [`Engine`] does all of that:
//!
//! ```
//! use loquat::{Engine, Host, Source};
//!
//! struct Stdout;
//! impl Host for Stdout {
//!     fn write(&mut self, text: &str) {
//!         print!("{text}");
//!     }
//! }
//!
//! let mut engine = Engine::new(Box::new(Stdout));
//! let value = engine.run(&Source::new("demo", "1..=10 |> sum")).unwrap();
//! assert_eq!(engine.repr(value), "55");
//! ```

#![forbid(unsafe_code)]

pub mod ast;
pub mod bytecode;
pub mod compiler;
pub mod context;
pub mod diagnostic;
pub mod engine;
mod format;
pub mod globals;
pub mod habits;
pub mod heap;
mod host;
pub mod ir;
pub mod lexer;
mod list;
mod lower;
pub mod machine;
pub mod map;
pub mod natives;
pub mod parser;
pub mod symbol;
pub mod types;
pub mod value;
pub mod vm;

pub use diagnostic::{Diagnostic, Source};
pub use engine::{Engine, TestResult};
pub use format::format;
pub use host::Host;
