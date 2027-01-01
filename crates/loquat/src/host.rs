//! The connection between a program and the world around it.

/// What the interpreter needs from the program that embeds it. Everything but
/// output is optional, so that a sandbox can leave it out.
pub trait Host {
    fn write(&mut self, text: &str);

    /// Reads a line of input, without the line break.
    fn read_line(&mut self) -> Option<String> {
        None
    }

    /// Seconds since some fixed moment.
    fn now(&mut self) -> f64 {
        0.0
    }

    fn random_seed(&mut self) -> u64 {
        0x9e37_79b9_7f4a_7c15
    }

    /// The command line arguments of the program.
    fn args(&mut self) -> Vec<String> {
        Vec::new()
    }

    fn read_file(&mut self, _path: &str) -> Result<String, String> {
        Err("files are not available here".into())
    }

    fn write_file(&mut self, _path: &str, _text: &str) -> Result<(), String> {
        Err("files are not available here".into())
    }

    /// Finds the file that `from` imports as `path`. Returns its full name,
    /// which identifies the module, and its text.
    fn load_module(&mut self, _from: &str, _path: &str) -> Result<(String, String), String> {
        Err("imports are not available here".into())
    }
}
