//! Gives programs machine code and enough stack to run it.

use loquat::Engine;
use loquat_jit::Jit;

use crate::host::Terminal;

/// Only the part that a program uses takes up memory.
const STACK: usize = 256 << 20;
/// What the command line tool itself needs.
const MARGIN: usize = 2 << 20;

/// Runs the tool in a thread with more stack than the main one has.
pub fn with_big_stack<T: Send + 'static>(run: fn() -> T) -> T {
    let thread = std::thread::Builder::new().stack_size(STACK);
    match thread.spawn(run).map(|handle| handle.join()) {
        Ok(Ok(result)) => result,
        Ok(Err(panic)) => std::panic::resume_unwind(panic),
        Err(error) => panic!("cannot start a thread: {error}"),
    }
}

/// An engine that compiles typed functions. `LOQUAT_NATIVE=0` turns that off,
/// and so does a processor that the compiler does not know.
pub fn engine(host: Terminal) -> Engine {
    let mut engine = Engine::new(Box::new(host));
    if std::env::var_os("LOQUAT_NATIVE").is_none_or(|value| value != "0") {
        if let Ok(jit) = Jit::new(STACK - MARGIN) {
            engine.set_machine(Box::new(jit));
        }
    }
    engine
}
