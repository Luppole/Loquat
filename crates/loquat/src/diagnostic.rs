//! Source files, spans, and the error reports shown to users.

use std::fmt::Write;
use std::rc::Rc;

/// How many mistakes a report shows at once.
const MAX_SHOWN: usize = 10;

/// A half-open byte range in a source file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Self {
        Span {
            start: start as u32,
            end: end as u32,
        }
    }

    /// The smallest span that covers both `self` and `other`.
    pub fn to(self, other: Span) -> Span {
        Span {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }
}

/// A named piece of source text.
#[derive(Debug)]
pub struct Source {
    pub name: String,
    pub text: String,
}

impl Source {
    pub fn new(name: impl Into<String>, text: impl Into<String>) -> Rc<Self> {
        Rc::new(Source {
            name: name.into(),
            text: text.into(),
        })
    }

    /// Returns the 1-based line and column of a byte offset.
    pub fn position(&self, offset: u32) -> (usize, usize) {
        let offset = self.floor_boundary(offset);
        let before = &self.text[..offset];
        let line = before.matches('\n').count() + 1;
        let start = before.rfind('\n').map_or(0, |i| i + 1);
        (line, before[start..].chars().count() + 1)
    }

    fn floor_boundary(&self, offset: u32) -> usize {
        let mut offset = (offset as usize).min(self.text.len());
        while !self.text.is_char_boundary(offset) {
            offset -= 1;
        }
        offset
    }
}

/// One line of a stack trace.
#[derive(Clone, Debug)]
pub struct TraceEntry {
    pub function: String,
    pub source: Rc<Source>,
    pub span: Span,
}

/// An error together with everything needed to explain it.
#[derive(Clone, Debug)]
pub struct Diagnostic {
    pub message: Box<str>,
    pub source: Rc<Source>,
    pub span: Span,
    pub hint: Option<Box<str>>,
    /// Text that probably corrects the program when it replaces the span.
    pub fix: Option<Box<str>>,
    /// Innermost call first. Empty for errors found before running.
    pub trace: Vec<TraceEntry>,
    /// More mistakes in the same program, in the order of the source.
    pub others: Vec<Diagnostic>,
    /// The parser ran out of input, so a REPL should ask for another line.
    pub incomplete: bool,
}

impl Diagnostic {
    pub fn new(source: &Rc<Source>, span: Span, message: impl Into<String>) -> Self {
        Diagnostic {
            message: message.into().into(),
            source: source.clone(),
            span,
            hint: None,
            fix: None,
            trace: Vec::new(),
            others: Vec::new(),
            incomplete: false,
        }
    }

    /// Joins the mistakes of one program. `None` if there are none.
    pub fn join(mut all: Vec<Diagnostic>) -> Option<Diagnostic> {
        all.sort_by_key(|error| error.span.start);
        all.dedup_by(|a, b| a.span == b.span && a.message == b.message);
        let others = all.split_off(all.len().min(1));
        let mut first = all.pop()?;
        first.others = others;
        Some(first)
    }

    /// This mistake, and then the others.
    pub fn all(&self) -> impl Iterator<Item = &Diagnostic> {
        std::iter::once(self).chain(&self.others)
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into().into());
        self
    }

    /// Suggests other text in place of the span.
    pub fn did_you_mean(mut self, better: &str) -> Self {
        self.fix = Some(better.into());
        self.with_hint(format!("did you mean `{better}`?"))
    }

    /// Renders the report, with ANSI colors when `color` is set.
    pub fn render(&self, color: bool) -> String {
        let paint = |code: &str, text: &str| {
            if color {
                format!("\x1b[{code}m{text}\x1b[0m")
            } else {
                text.to_string()
            }
        };
        let (line, column) = self.source.position(self.span.start);
        let gutter = line.to_string().len();
        let pad = " ".repeat(gutter);
        let bar = paint("34", "|");
        let mut out = String::new();

        let _ = writeln!(out, "{}: {}", paint("1;31", "error"), self.message);
        let _ = writeln!(
            out,
            "{pad}{} {}:{line}:{column}",
            paint("34", "-->"),
            self.source.name
        );
        if let Some(text) = self.source.text.lines().nth(line - 1) {
            let width = self.underline_width(text, column);
            // Tabs are kept so that the caret lines up with the code above it.
            let indent: String = text
                .chars()
                .take(column - 1)
                .map(|c| if c == '\t' { '\t' } else { ' ' })
                .collect();
            let _ = writeln!(out, "{pad} {bar}");
            let _ = writeln!(out, "{} {bar} {text}", paint("34", &line.to_string()));
            let _ = writeln!(
                out,
                "{pad} {bar} {indent}{}",
                paint("1;31", &"^".repeat(width))
            );
        }
        if let Some(hint) = &self.hint {
            let _ = writeln!(out, "{pad} {} {hint}", paint("36", "= hint:"));
        }
        self.render_trace(&mut out);
        for other in self.others.iter().take(MAX_SHOWN - 1) {
            let _ = write!(out, "\n{}", other.render(color));
        }
        if let Some(more @ 1..) = (self.others.len() + 1).checked_sub(MAX_SHOWN) {
            let _ = writeln!(out, "\nand {}", count(more, "more mistake"));
        }
        out
    }

    fn underline_width(&self, line: &str, column: usize) -> usize {
        let start = self.source.floor_boundary(self.span.start);
        let end = self.source.floor_boundary(self.span.end).max(start);
        let wanted = self.source.text[start..end].chars().count();
        let available = (line.chars().count() + 1).saturating_sub(column);
        wanted.min(available).max(1)
    }

    fn render_trace(&self, out: &mut String) {
        const SHOWN_AT_EACH_END: usize = 8;
        if self.trace.len() < 2 {
            return;
        }
        let _ = writeln!(out, "stack trace, innermost call first:");
        let hidden = self.trace.len().saturating_sub(2 * SHOWN_AT_EACH_END);
        for (i, entry) in self.trace.iter().enumerate() {
            if hidden > 0 && i == SHOWN_AT_EACH_END {
                let _ = writeln!(out, "  ... {hidden} more calls ...");
            }
            if hidden > 0 && (SHOWN_AT_EACH_END..SHOWN_AT_EACH_END + hidden).contains(&i) {
                continue;
            }
            let (line, column) = entry.source.position(entry.span.start);
            let _ = writeln!(
                out,
                "  in {} at {}:{line}:{column}",
                entry.function, entry.source.name
            );
        }
    }
}

/// Finds the candidate that `name` was most likely meant to be.
pub fn suggest<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let limit = match name.chars().count() {
        0..=2 => 1,
        3..=5 => 2,
        _ => 3,
    };
    candidates
        .into_iter()
        .filter(|c| !c.starts_with('_') && *c != name)
        .map(|c| (edit_distance(name, c), c))
        .filter(|(d, c)| *d <= limit && *d < c.chars().count())
        .min()
        .map(|(_, c)| c)
}

pub fn count(n: usize, noun: &str) -> String {
    match n {
        1 => format!("1 {noun}"),
        n => format!("{n} {noun}s"),
    }
}

/// Explains a call with the wrong number of arguments.
pub fn arity_message(name: &str, required: usize, params: usize, args: usize) -> String {
    let wanted = if required == params {
        count(params, "argument")
    } else {
        format!("{required} to {}", count(params, "argument"))
    };
    let given = match args {
        1 => "1 was given".to_string(),
        n => format!("{n} were given"),
    };
    format!("`{name}` takes {wanted}, but {given}")
}

/// Levenshtein distance, counting a swap of two neighbors as one edit.
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut rows = vec![vec![0; b.len() + 1]; a.len() + 1];
    for (i, row) in rows.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in rows[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (rows[i - 1][j] + 1)
                .min(rows[i][j - 1] + 1)
                .min(rows[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(rows[i - 2][j - 2] + 1);
            }
            rows[i][j] = best;
        }
    }
    rows[a.len()][b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_at_the_right_column() {
        let source = Source::new("t.loq", "let a = 1\nlet é = oops\n");
        let start = source.text.find("oops").unwrap();
        let report =
            Diagnostic::new(&source, Span::new(start, start + 4), "undefined").render(false);
        assert!(report.contains("t.loq:2:9"), "{report}");
        assert!(report.contains("2 | let é = oops"), "{report}");
        assert!(report.contains("  |         ^^^^\n"), "{report}");
    }

    #[test]
    fn suggests_close_names_only() {
        assert_eq!(suggest("pritn", ["print", "len"]), Some("print"));
        assert_eq!(suggest("lenght", ["print", "length"]), Some("length"));
        assert_eq!(suggest("banana", ["print", "len"]), None);
    }
}
