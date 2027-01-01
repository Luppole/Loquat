//! Connects programs to the terminal and the file system.

use std::cell::RefCell;
use std::io::{self, BufRead, BufWriter, IsTerminal, Stdout, Write};
use std::path::Path;
use std::process::exit;
use std::rc::Rc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use loquat::Host;

pub struct Terminal {
    out: BufWriter<Stdout>,
    /// Show output at once, instead of collecting it for speed.
    interactive: bool,
    start: Instant,
    args: Vec<String>,
    /// Where output goes instead of the terminal, if set.
    capture: Option<Rc<RefCell<String>>>,
}

impl Terminal {
    pub fn new(args: Vec<String>) -> Self {
        Terminal {
            out: BufWriter::new(io::stdout()),
            interactive: io::stdout().is_terminal(),
            start: Instant::now(),
            args,
            capture: None,
        }
    }

    /// Creates a host that keeps the output of a program in `output`.
    pub fn captured(output: Rc<RefCell<String>>) -> Self {
        let mut terminal = Terminal::new(Vec::new());
        terminal.capture = Some(output);
        terminal
    }

    fn check(&mut self, result: io::Result<()>) {
        if let Err(error) = result {
            // The reader of a pipe is gone, as in `loquat run x.loq | head`.
            if error.kind() == io::ErrorKind::BrokenPipe {
                exit(0);
            }
            eprintln!("cannot write output: {error}");
            exit(1);
        }
    }

    fn flush(&mut self) {
        let result = self.out.flush();
        self.check(result);
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.flush();
    }
}

impl Host for Terminal {
    fn write(&mut self, text: &str) {
        if let Some(capture) = &self.capture {
            capture.borrow_mut().push_str(text);
            return;
        }
        let result = self.out.write_all(text.as_bytes());
        self.check(result);
        if self.interactive {
            self.flush();
        }
    }

    fn read_line(&mut self) -> Option<String> {
        self.flush();
        let mut line = String::new();
        match io::stdin().lock().read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line.trim_end_matches(['\n', '\r']).to_string()),
        }
    }

    fn now(&mut self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }

    fn random_seed(&mut self) -> u64 {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        now.map_or(1, |time| time.as_nanos() as u64)
    }

    fn args(&mut self) -> Vec<String> {
        self.args.clone()
    }

    fn read_file(&mut self, path: &str) -> Result<String, String> {
        std::fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"))
    }

    fn write_file(&mut self, path: &str, text: &str) -> Result<(), String> {
        std::fs::write(path, text).map_err(|e| format!("cannot write {path}: {e}"))
    }

    fn load_module(&mut self, from: &str, path: &str) -> Result<(String, String), String> {
        let folder = Path::new(from).parent().unwrap_or(Path::new(""));
        let mut file = folder.join(path);
        if file.extension().is_none() {
            file.set_extension("loq");
        }
        let fail = |e| format!("cannot import {}: {e}", file.display());
        // The full path, so that two ways to write it mean the same module.
        let file = file.canonicalize().map_err(fail)?;
        let text = std::fs::read_to_string(&file).map_err(fail)?;
        Ok((file.display().to_string(), text))
    }
}
