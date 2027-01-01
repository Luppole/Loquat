//! The interactive prompt.

use std::io::{self, BufRead, IsTerminal, Write};

use loquat::value::Value;
use loquat::Source;

use crate::host::Terminal;
use crate::native;

const HELP: &str = "\
Type an expression to see its value, or any statement to run it.
An unfinished line continues on the next one, and an empty line ends it.

  :code <expression>   show the bytecode
  :help                show this text
  :quit                leave, like Ctrl-D";

pub fn run() {
    let color = io::stdout().is_terminal();
    let mut engine = native::engine(Terminal::new(Vec::new()));
    println!(
        "Loquat {} (:help for help, :quit to leave)",
        env!("CARGO_PKG_VERSION")
    );

    let mut pending = String::new();
    let mut count = 0;
    loop {
        prompt(if pending.is_empty() { "> " } else { ". " });
        let mut line = String::new();
        if !matches!(io::stdin().lock().read_line(&mut line), Ok(n) if n > 0) {
            println!();
            return;
        }
        let command = line.trim();
        if pending.is_empty() {
            match command {
                "" => continue,
                ":quit" | ":q" => return,
                ":help" | ":h" => {
                    println!("{HELP}");
                    continue;
                }
                _ => {}
            }
            if let Some(code) = command.strip_prefix(":code ") {
                match engine.compile_line(&Source::new("<code>", code)) {
                    Ok(function) => print!("{}", engine.disassemble(&function)),
                    Err(error) => eprint!("{}", error.render(color)),
                }
                continue;
            }
        }

        let finish = command.is_empty();
        pending.push_str(&line);
        count += 1;
        let source = Source::new(format!("<line {count}>"), pending.trim_end());
        match engine.run_line(&source) {
            Ok(Value::Nil) => {}
            Ok(value) => println!("{}", engine.repr(value)),
            Err(error) if error.incomplete && !finish => continue,
            Err(error) => eprint!("{}", error.render(color)),
        }
        pending.clear();
    }
}

fn prompt(text: &str) {
    print!("{text}");
    // Nothing useful can be done if the terminal is gone.
    let _ = io::stdout().flush();
}
