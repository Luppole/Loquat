//! Runs every program in `tests/programs` and checks what it does.
//!
//! - `# prints: text` is a line of output, in order.
//! - `# error: text` marks the line that the error points at. The text is a
//!   part of the message or of the hint.
//!
//! Every program runs twice. The second time, the garbage collector runs as
//! often as it can, which turns a missing root into a wrong result.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use loquat::{Engine, Host, Source};

struct TestHost(Rc<RefCell<String>>);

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

fn check(path: &Path, stress: bool) -> Result<(), String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let expected: Vec<&str> = text
        .lines()
        .filter_map(|line| after(line, "# prints:"))
        .collect();
    let error = text
        .lines()
        .enumerate()
        .find_map(|(i, line)| Some((i + 1, after(line, "# error:")?)));

    let output = Rc::new(RefCell::new(String::new()));
    let mut engine = Engine::new(Box::new(TestHost(output.clone())));
    if stress {
        engine.stress_garbage_collector();
    }
    let result = engine.run(&Source::new("test.loq", text.as_str()));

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
    match (result, error) {
        (Ok(_), None) => Ok(()),
        (Ok(_), Some((_, message))) => Err(format!("expected the error {message:?}")),
        (Err(found), None) => Err(found.render(false)),
        (Err(found), Some((line, message))) => {
            let report = found.render(false);
            let (found_line, _) = found.source.position(found.span.start);
            if found_line != line || !report.contains(message) {
                return Err(format!(
                    "expected {message:?} on line {line}, got:\n{report}"
                ));
            }
            Ok(())
        }
    }
}

fn check_folder(name: &str) {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/programs")
        .join(name);
    let mut paths: Vec<PathBuf> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    assert!(!paths.is_empty());
    let mut failures = Vec::new();
    for path in &paths {
        for stress in [false, true] {
            if let Err(message) = check(path, stress) {
                let mode = if stress { " (stressed)" } else { "" };
                let name = path.file_name().unwrap().to_string_lossy();
                failures.push(format!("--- {name}{mode}\n{message}"));
                break;
            }
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

#[test]
fn language() {
    check_folder("language");
}

#[test]
fn library() {
    check_folder("library");
}

#[test]
fn errors() {
    check_folder("errors");
}
