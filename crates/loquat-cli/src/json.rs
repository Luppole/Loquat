//! Writes reports as JSON, for editors and language models.

use loquat::compiler::TypedFunction;
use loquat::{Diagnostic, Source};

/// Text as a JSON string.
fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn object(fields: &[(&str, String)]) -> String {
    let fields: Vec<String> = fields
        .iter()
        .map(|(name, value)| format!("{}: {value}", quote(name)))
        .collect();
    format!("{{{}}}", fields.join(", "))
}

fn array(items: impl IntoIterator<Item = String>) -> String {
    let items: Vec<String> = items.into_iter().collect();
    format!("[{}]", items.join(", "))
}

fn text_or_null(text: Option<&String>) -> String {
    text.map_or("null".into(), |text| quote(text))
}

/// All mistakes that were found together.
pub fn mistakes(error: &Diagnostic) -> Vec<String> {
    error.all().map(mistake).collect()
}

fn mistake(error: &Diagnostic) -> String {
    let (line, column) = error.source.position(error.span.start);
    let (end_line, end_column) = error.source.position(error.span.end);
    let code = error.source.text.lines().nth(line - 1).unwrap_or_default();
    // A trace of one entry only repeats the position.
    let trace = error.trace.iter().filter(|_| error.trace.len() > 1);
    let trace = trace.take(20).map(|entry| {
        let (line, _) = entry.source.position(entry.span.start);
        object(&[
            ("function", quote(&entry.function)),
            ("file", quote(&entry.source.name)),
            ("line", line.to_string()),
        ])
    });
    object(&[
        ("file", quote(&error.source.name)),
        ("line", line.to_string()),
        ("column", column.to_string()),
        ("end_line", end_line.to_string()),
        ("end_column", end_column.to_string()),
        ("code", quote(code.trim())),
        ("message", quote(&error.message)),
        ("hint", text_or_null(error.hint.as_ref())),
        ("replacement", text_or_null(error.fix.as_ref())),
        ("trace", array(trace)),
    ])
}

/// Whether a function runs as machine code, and why not.
pub fn function(function: &TypedFunction, source: &Source) -> String {
    let (line, _) = source.position(function.span.start);
    object(&[
        ("name", quote(&function.name)),
        ("file", quote(&source.name)),
        ("line", line.to_string()),
        ("machine_code", function.problems.is_empty().to_string()),
        ("reasons", array(function.problems.iter().map(mistake))),
    ])
}

pub fn report(errors: Vec<String>, functions: Vec<String>) -> String {
    object(&[
        ("ok", errors.is_empty().to_string()),
        ("errors", array(errors)),
        ("functions", array(functions)),
    ])
}
