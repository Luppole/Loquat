//! Runs every program in `tests/programs` and checks what it does.
//!
//! - `# prints: text` is a line of output, in order.
//! - `# error: text` marks a line that an error points at. The text is a
//!   part of the message or of the hint.
//!
//! The code blocks in `docs` are checked in the same way.
//!
//! Every program runs twice. The second time, the garbage collector runs as
//! often as it can, which turns a missing root into a wrong result.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use loquat::engine::STANDARD_MODULES;
use loquat::{Engine, Host, Source};

pub struct TestHost(pub Rc<RefCell<String>>);

impl Host for TestHost {
    fn write(&mut self, text: &str) {
        self.0.borrow_mut().push_str(text);
    }

    fn load_module(&mut self, _from: &str, path: &str) -> Result<(String, String), String> {
        let modules = HashMap::from([
            (
                "shapes",
                "enum Shape { Circle(r), Dot }\nvar made = 0\n\
                 fn circle(r) { made += 1\n Circle(r) }\nfn total() => made",
            ),
            ("loop_a", "import \"loop_b\""),
            ("loop_b", "import \"loop_a\""),
            ("broken", "let x = 1 +"),
        ]);
        match modules.get(path) {
            Some(text) => Ok((path.to_string(), text.to_string())),
            None => Err(format!("cannot find `{path}`")),
        }
    }
}

fn after<'a>(line: &'a str, marker: &str) -> Option<&'a str> {
    line.split_once(marker).map(|(_, rest)| rest.trim())
}

/// Changes an engine before it runs a program.
pub type SetUp = fn(&mut Engine);

fn check(text: &str, stress: bool, set_up: SetUp) -> Result<(), String> {
    let expected: Vec<&str> = text
        .lines()
        .filter_map(|line| after(line, "# prints:"))
        .collect();
    let errors = text
        .lines()
        .enumerate()
        .filter_map(|(i, line)| Some((i + 1, after(line, "# error:")?)));
    let errors: Vec<(usize, &str)> = errors.collect();

    let output = Rc::new(RefCell::new(String::new()));
    let mut engine = Engine::new(Box::new(TestHost(output.clone())));
    set_up(&mut engine);
    if stress {
        engine.stress_garbage_collector();
    }
    let result = engine.run(&Source::new("test.loq", text));

    let output = output.borrow();
    let printed: Vec<&str> = output.lines().map(str::trim_end).collect();
    if printed != expected {
        let shown = expected.iter().zip(&printed).find(|(a, b)| a != b);
        let report = result.err().map(|e| e.render(false)).unwrap_or_default();
        return Err(format!(
            "first difference (expected, printed): {shown:?}\nexpected {} lines, got {}\n{report}",
            expected.len(),
            printed.len()
        ));
    }
    let found = match &result {
        Ok(_) => Vec::new(),
        Err(error) => error.all().collect(),
    };
    let report = result.as_ref().err().map(|e| e.render(false));
    let report = report.unwrap_or_default();
    if found.len() != errors.len() {
        return Err(format!("expected {} errors, got:\n{report}", errors.len()));
    }
    for (error, (line, message)) in found.iter().zip(errors) {
        let (found_line, _) = error.source.position(error.span.start);
        if found_line != line || !error.render(false).contains(message) {
            return Err(format!(
                "expected {message:?} on line {line}, got:\n{report}"
            ));
        }
    }
    Ok(())
}

pub fn check_folder(name: &str, set_up: SetUp) {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../loquat/tests/programs")
        .join(name);
    let mut paths: Vec<PathBuf> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    assert!(!paths.is_empty());
    check_all(
        paths.iter().map(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            (name.into_owned(), std::fs::read_to_string(path).unwrap())
        }),
        set_up,
    );
}

fn check_all(programs: impl Iterator<Item = (String, String)>, set_up: SetUp) {
    let mut failures = Vec::new();
    for (name, text) in programs {
        for stress in [false, true] {
            if let Err(message) = check(&text, stress, set_up) {
                let mode = if stress { " (stressed)" } else { "" };
                failures.push(format!("--- {name}{mode}\n{message}"));
                break;
            }
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// Finds the code blocks of a document, with the line that each starts on.
fn code_blocks(markdown: &str) -> Vec<(usize, String)> {
    let mut blocks = Vec::new();
    let mut lines = markdown.lines().enumerate();
    while let Some((i, line)) = lines.next() {
        if line == "```loq" {
            let code = lines.by_ref().map(|(_, line)| line);
            let code: Vec<&str> = code.take_while(|&line| line != "```").collect();
            blocks.push((i + 1, code.join("\n")));
        }
    }
    blocks
}

pub fn check_document(path: &str, set_up: SetUp) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let blocks = code_blocks(&std::fs::read_to_string(root.join(path)).unwrap());
    assert!(!blocks.is_empty());
    check_all(
        blocks
            .into_iter()
            .map(|(line, code)| (format!("{path}:{line}"), code)),
        set_up,
    );
}

/// Runs the tests inside the modules that come with the language.
pub fn check_standard_modules(set_up: SetUp) {
    for (name, text) in STANDARD_MODULES {
        let mut engine = Engine::new(Box::new(TestHost(Rc::default())));
        set_up(&mut engine);
        let results = engine.run_tests(&Source::new(name, text));
        let results = results.unwrap_or_else(|error| panic!("{}", error.render(false)));
        assert!(!results.is_empty());
        if let Some(error) = results.iter().find_map(|result| result.error.as_ref()) {
            panic!("{}", error.render(false));
        }
    }
}
