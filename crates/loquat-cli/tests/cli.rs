//! Runs the real `loquat` command.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

struct Output {
    ok: bool,
    out: String,
    err: String,
}

fn loquat(args: &[&str], input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_loquat"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    Output {
        ok: output.status.success(),
        out: String::from_utf8(output.stdout).unwrap(),
        err: String::from_utf8(output.stderr).unwrap(),
    }
}

/// Creates a folder with the given files, and returns its path.
fn folder(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(&path).unwrap();
    for (file, text) in files {
        std::fs::write(path.join(file), text).unwrap();
    }
    path
}

#[test]
fn eval_shows_the_value() {
    let run = loquat(&["eval", "print(\"hi\")\n[1, 2] |> sum"], "");
    assert!(run.ok);
    assert_eq!(run.out, "hi\n3\n");
}

#[test]
fn programs_read_input_and_arguments() {
    let program = "print(args())\nlet name = input(\"name? \")\nprint(\"hello {name}\", input())";
    let folder = folder("input", &[("main.loq", program)]);
    let file = folder.join("main.loq");
    let run = loquat(&[file.to_str().unwrap(), "a", "--b"], "Noa\n");
    assert_eq!(run.out, "[\"a\", \"--b\"]\nname? hello Noa nil\n");
}

#[test]
fn errors_set_the_exit_code() {
    let run = loquat(&["-"], "print(1)\nnil.x");
    assert!(!run.ok);
    assert_eq!(run.out, "1\n");
    assert!(run.err.contains("nil has no field or method `x`"));
    assert!(!loquat(&["--nope"], "").ok);
    assert!(!loquat(&["run", "missing.loq"], "").ok);
}

#[test]
fn modules_run_once_and_check_runs_nothing() {
    let folder = folder(
        "modules",
        &[
            (
                "main.loq",
                "import \"a\"\nimport \"b.loq\"\nprint(a.x + b.y)",
            ),
            ("a.loq", "import \"b\"\nprint(\"a runs\")\nlet x = b.y"),
            ("b.loq", "print(\"b runs\")\nlet y = 21"),
            ("loop.loq", "import \"loop\""),
        ],
    );
    let main = folder.join("main.loq");
    let run = loquat(&["run", main.to_str().unwrap()], "");
    assert_eq!(run.out, "b runs\na runs\n42\n", "{}", run.err);
    let check = loquat(&["check", main.to_str().unwrap()], "");
    assert_eq!(check.out, "no mistakes found\n");
    let cycle = loquat(&["check", folder.join("loop.loq").to_str().unwrap()], "");
    assert!(cycle.err.contains("importing itself"), "{}", cycle.err);
}

#[test]
fn test_blocks() {
    let quiet = folder(
        "quiet",
        &[("main.loq", "print(1)\ntest \"fine\" { assert true }")],
    );
    let run = loquat(&["test", quiet.to_str().unwrap()], "");
    assert!(run.ok);
    assert!(!run.out.contains("1\n"));

    let program = "fn double(x) => x * 2\n\
        test \"works\" { assert double(2) == 4 }\n\
        test \"fails\" { assert double(2) == 5 }";
    let folder = folder("tests", &[("main.loq", program)]);
    let run = loquat(&["test", folder.to_str().unwrap()], "");
    assert!(!run.ok);
    assert!(run.out.contains("main.loq: works"));
    assert!(run.out.contains("with 4 on the left and 5 on the right"));
    assert!(run.out.ends_with("1 passed, 1 failed\n"));
}

#[test]
fn repl_keeps_names_and_recovers_from_errors() {
    let input = "let x = 1\nfn f(a) {\n  a + x\n}\nf(2)\nlet y = oops\ny\nlet x = 10\nx\nf(2)\n";
    let run = loquat(&["repl"], input);
    let values: Vec<&str> = run
        .out
        .lines()
        .skip(1)
        .map(|line| line.trim_start_matches(['>', '.', ' ']))
        .filter(|line| !line.is_empty())
        .collect();
    assert_eq!(values, ["3", "10", "3"], "{}", run.err);
    assert!(run.err.contains("`oops` is not defined"));
    assert!(run.err.contains("`y` is not defined"));
}

#[test]
fn files_can_be_written_and_read() {
    let folder = folder("files", &[]);
    let path = folder.join("note.txt");
    // A backslash starts an escape in a string.
    let path = path.to_str().unwrap().replace('\\', "/");
    let code = format!("write_file(\"{path}\", \"a\\nb\")\nread_file(\"{path}\").lines()");
    assert_eq!(loquat(&["eval", &code], "").out, "[\"a\", \"b\"]\n");
}

#[test]
fn disasm_shows_names_and_lines() {
    let folder = folder("disasm", &[("main.loq", "let price = 3\nprint(price)")]);
    let run = loquat(&["disasm", folder.join("main.loq").to_str().unwrap()], "");
    assert!(run.out.contains("   1  Int 3"), "{}", run.out);
    assert!(run.out.contains("GetGlobal price"), "{}", run.out);
}

#[test]
fn fmt_rewrites_files() {
    let folder = folder("fmt", &[("a.loq", "let x=1\n"), ("b.loq", "let y = 2\n")]);
    let path = folder.to_str().unwrap();
    let check = loquat(&["fmt", "--check", path], "");
    assert!(!check.ok);
    assert!(
        check.err.contains("a.loq is not formatted"),
        "{}",
        check.err
    );
    assert!(!check.err.contains("b.loq"), "{}", check.err);
    assert!(loquat(&["fmt", path], "").ok);
    assert!(loquat(&["fmt", "--check", path], "").ok);
    let text = std::fs::read_to_string(folder.join("a.loq")).unwrap();
    assert_eq!(text, "let x = 1\n");
    assert_eq!(loquat(&["fmt", "-"], "f( 1 )").out, "f(1)\n");
}

#[test]
fn check_writes_json() {
    let wrong = "let total = 1\nprint(totl)\nfast fn f(n: int) -> int => m\n";
    let run = loquat(&["check", "--json", "-"], wrong);
    assert!(!run.ok && run.err.is_empty());
    for part in [
        "\"ok\": false",
        "\"line\": 2, \"column\": 7, \"end_line\": 2, \"end_column\": 11",
        "\"replacement\": \"total\"",
        "`m` is not defined",
    ] {
        assert!(run.out.contains(part), "{part} is missing in {}", run.out);
    }

    let right = "fn half(n: int) -> float => n / 2\nfn show(n: int) { print(n) }\n";
    let run = loquat(&["check", "--json", "-"], right);
    assert!(run.ok);
    assert!(run.out.contains("\"name\": \"half\""));
    assert!(run.out.contains("\"machine_code\": true, \"reasons\": []"));
    assert!(run.out.contains("\"machine_code\": false"));
}

#[test]
fn run_writes_errors_as_json() {
    let program = "fn f(n) => 1 // n\nprint(f(1))\nf(0)\n";
    let run = loquat(&["run", "--json", "-"], program);
    assert!(!run.ok);
    assert_eq!(run.out, "1\n");
    assert!(run.err.contains("\"message\": \"division by zero\""));
    assert!(run.err.contains("\"function\": \"f\""));
}
