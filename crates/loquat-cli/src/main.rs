//! The `loquat` command.

mod host;
mod json;
mod native;
mod repl;

use std::cell::RefCell;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;

use loquat::{Engine, Source};

use crate::host::Terminal;

const USAGE: &str = "\
Usage: loquat [command]

  <file> [args]        run a program
  run <file> [args]    run a program. With --json first, errors are JSON
  repl                 start an interactive prompt, the default
  check <file>...      look for mistakes without running. With --json first,
                       also tells which functions run as machine code
  test <path>...       run the test blocks of files, or of all files in a folder
  fmt <path>...        lay out files in the standard style. With --check first,
                       only report the files that would change
  disasm <file>        show the bytecode
  eval <code>          run code from the command line
  guide                print the language on one page, made for language models
  help                 show this text
  version              show the version

Use - as the file to read from standard input.";

fn main() -> ExitCode {
    native::with_big_stack(start)
}

fn start() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        [] | ["repl"] => {
            repl::run();
            Ok(())
        }
        ["help" | "-h" | "--help"] => {
            println!("{USAGE}");
            Ok(())
        }
        ["guide"] => {
            print!("{}", include_str!("../../../docs/llms.md"));
            Ok(())
        }
        ["version" | "-V" | "--version"] => {
            println!("loquat {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        ["eval" | "-e", code] => eval(code),
        ["check", "--json", files @ ..] if !files.is_empty() => check_json(files),
        ["check", files @ ..] if !files.is_empty() => check(files),
        ["test", paths @ ..] if !paths.is_empty() => test(paths),
        ["fmt", "--check", paths @ ..] if !paths.is_empty() => format(paths, true),
        ["fmt", paths @ ..] if !paths.is_empty() => format(paths, false),
        ["disasm", file] => disassemble(file),
        ["run", "--json", file, rest @ ..] => run_json(file, rest),
        ["run", file, rest @ ..] => run(file, rest),
        ["run" | "eval" | "-e" | "check" | "test" | "fmt" | "disasm", ..] => {
            Err(format!("wrong arguments for `{}`\n\n{USAGE}", args[0]))
        }
        [option, ..] if option.starts_with('-') && *option != "-" => {
            Err(format!("unknown option `{option}`\n\n{USAGE}"))
        }
        [file, rest @ ..] => run(file, rest),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        // Everything that went wrong is in the output already.
        Err(message) if message.is_empty() => ExitCode::FAILURE,
        Err(message) => {
            eprintln!("{}", message.trim_end());
            ExitCode::FAILURE
        }
    }
}

fn load(path: &str) -> Result<Rc<Source>, String> {
    let text = if path == "-" {
        io::read_to_string(io::stdin())
    } else {
        std::fs::read_to_string(path)
    };
    match text {
        Ok(text) => Ok(Source::new(path, text)),
        Err(error) => Err(format!("cannot read {path}: {error}")),
    }
}

fn render(error: &loquat::Diagnostic) -> String {
    error.render(io::stderr().is_terminal())
}

fn engine(args: &[&str]) -> Engine {
    let args = args.iter().map(|arg| arg.to_string()).collect();
    native::engine(Terminal::new(args))
}

fn run(file: &str, args: &[&str]) -> Result<(), String> {
    let source = load(file)?;
    let result = engine(args).run(&source);
    result.map(|_| ()).map_err(|error| render(&error))
}

fn eval(code: &str) -> Result<(), String> {
    let mut engine = engine(&[]);
    let value = engine
        .run(&Source::new("<eval>", code))
        .map_err(|error| render(&error))?;
    let text = engine.repr(value);
    // Flush what the program printed before showing its value.
    drop(engine);
    if text != "nil" {
        println!("{text}");
    }
    Ok(())
}

fn check(files: &[&str]) -> Result<(), String> {
    let mut reports = Vec::new();
    for file in files {
        if let Err(error) = engine(&[]).compile(&load(file)?) {
            reports.push(render(&error));
        }
    }
    if reports.is_empty() {
        println!("no mistakes found");
        return Ok(());
    }
    Err(reports.join("\n"))
}

/// Like `check`, for programs that read the report.
fn check_json(files: &[&str]) -> Result<(), String> {
    let (mut errors, mut functions) = (Vec::new(), Vec::new());
    for file in files {
        let source = load(file)?;
        match engine(&[]).check(&source) {
            Ok(found) => functions.extend(found.iter().map(|f| json::function(f, &source))),
            Err(error) => errors.extend(json::mistakes(&error)),
        }
    }
    let is_ok = errors.is_empty();
    println!("{}", json::report(errors, functions));
    if is_ok {
        Ok(())
    } else {
        Err(String::new())
    }
}

fn run_json(file: &str, args: &[&str]) -> Result<(), String> {
    let source = load(file)?;
    let result = engine(args).run(&source);
    result.map(|_| ()).map_err(|error| {
        let mistakes = json::mistakes(&error);
        json::report(mistakes, Vec::new())
    })
}

fn disassemble(file: &str) -> Result<(), String> {
    let mut engine = engine(&[]);
    let function = engine
        .compile(&load(file)?)
        .map_err(|error| render(&error))?;
    print!("{}", engine.disassemble(&function));
    Ok(())
}

/// Lays out programs in the standard style, or only reports which ones differ.
fn format(paths: &[&str], check: bool) -> Result<(), String> {
    let mut reports = Vec::new();
    for file in all_programs(paths)? {
        let name = file.display().to_string();
        let source = load(&name)?;
        match loquat::format(&source) {
            Err(error) => reports.push(render(&error)),
            Ok(text) if name == "-" => print!("{text}"),
            Ok(text) if text == source.text => {}
            Ok(_) if check => reports.push(format!("{name} is not formatted")),
            Ok(text) => {
                std::fs::write(&file, text).map_err(|e| format!("cannot write {name}: {e}"))?;
                println!("formatted {name}");
            }
        }
    }
    if reports.is_empty() {
        return Ok(());
    }
    Err(reports.join("\n"))
}

/// Replaces folders by the programs inside them.
fn all_programs(paths: &[&str]) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    for path in paths {
        let path = Path::new(path);
        if path.is_dir() {
            find_programs(path, &mut files)
                .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        } else {
            files.push(path.to_path_buf());
        }
    }
    Ok(files)
}

fn test(paths: &[&str]) -> Result<(), String> {
    let (mut passed, mut failed) = (0, 0);
    for file in all_programs(paths)? {
        let name = file.display().to_string();
        let source = load(&name)?;
        let output = Rc::new(RefCell::new(String::new()));
        let mut engine = native::engine(Terminal::captured(output.clone()));
        let results = match engine.run_tests(&source) {
            Ok(results) => results,
            Err(error) => {
                failed += 1;
                println!("FAIL {name}\n{}{}", output.borrow(), render(&error));
                continue;
            }
        };
        // What a program prints only matters when something is wrong.
        if results.iter().any(|result| result.error.is_some()) {
            print!("{}", output.borrow());
        }
        for result in results {
            match result.error {
                None => {
                    passed += 1;
                    println!("ok   {name}: {}", result.name);
                }
                Some(error) => {
                    failed += 1;
                    println!("FAIL {name}: {}\n{}", result.name, render(&error));
                }
            }
        }
    }
    println!("{passed} passed, {failed} failed");
    if failed > 0 {
        return Err("some tests failed".into());
    }
    Ok(())
}

fn find_programs(folder: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(folder)?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<Result<_, _>>()?;
    entries.sort();
    for path in entries {
        if path.is_dir() {
            find_programs(&path, files)?;
        } else if path.extension().is_some_and(|e| e == "loq") {
            files.push(path);
        }
    }
    Ok(())
}
