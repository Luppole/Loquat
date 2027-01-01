//! Ties the parser, the compiler and the virtual machine together.

use std::collections::HashMap;
use std::rc::Rc;

use crate::ast::{Name, Program, StmtKind};
use crate::bytecode::{Function, Names};
use crate::compiler::{self, Compiled, Input, TypedFunction};
use crate::context::Context;
use crate::diagnostic::{Diagnostic, Source};
use crate::globals::{GlobalKind, Globals, BUILTINS};
use crate::heap::HeapStats;
use crate::host::Host;
use crate::machine::Machine;
use crate::natives::NATIVES;
use crate::parser::parse;
use crate::value::{Obj, Value};
use crate::vm::Vm;

/// An interpreter. Programs that run in the same engine share nothing but the
/// standard library, except for lines given to [`Engine::run_line`].
pub struct Engine {
    vm: Vm,
    globals: Globals,
    /// The modules that were imported, by full name.
    modules: HashMap<String, ModuleState>,
    /// Imported modules that were compiled but did not run yet.
    pending: Vec<(String, Rc<Function>)>,
    /// The module that holds the variables of a REPL.
    repl_module: Option<usize>,
}

#[derive(Clone, Copy)]
enum ModuleState {
    /// The module imports itself, perhaps through other modules.
    Loading,
    Ready(usize),
}

#[derive(Debug)]
pub struct TestResult {
    pub name: String,
    pub error: Option<Diagnostic>,
}

impl Engine {
    pub fn new(host: Box<dyn Host>) -> Self {
        let mut engine = Engine {
            vm: Vm::new(Context::new(host)),
            globals: Globals::new(),
            modules: HashMap::new(),
            pending: Vec::new(),
            repl_module: None,
        };
        for native in NATIVES {
            if native.method_of.is_some() {
                engine.globals.method_names.insert(native.name.into());
                continue;
            }
            let name: Name = native.name.into();
            let kind = GlobalKind::Value;
            engine.globals.define(BUILTINS, &name, false, kind);
            let value = engine.vm.cx.heap.alloc(Obj::Native(native));
            engine.vm.globals.push(value);
        }
        let prelude = Source::new("<prelude>", include_str!("prelude.loq"));
        if let Err(error) = engine.run_in(&prelude, BUILTINS, false) {
            unreachable!("the prelude is broken: {}", error.render(false));
        }
        for (name, global) in &engine.globals.modules[BUILTINS] {
            let symbol = engine.vm.cx.symbols.intern(name).0 as usize;
            let fallbacks = &mut engine.vm.fallbacks;
            if fallbacks.len() <= symbol {
                fallbacks.resize(symbol + 1, None);
            }
            fallbacks[symbol] = Some(global.slot);
        }
        if let Some(Value::Obj(id)) = engine
            .globals
            .lookup(BUILTINS, "Error")
            .map(|error| engine.vm.globals[error.slot as usize])
        {
            engine.vm.error_type = Some(id);
        }
        engine
    }

    /// Lets functions with types run as machine code from now on.
    pub fn set_machine(&mut self, machine: Box<dyn Machine>) {
        self.vm.set_machine(machine);
    }

    /// Runs a program, and returns the value of its last expression.
    pub fn run(&mut self, source: &Rc<Source>) -> Result<Value, Diagnostic> {
        let module = self.globals.add_module();
        self.run_in(source, module, false)
    }

    /// Runs a piece of a program that can use the names of earlier pieces.
    pub fn run_line(&mut self, source: &Rc<Source>) -> Result<Value, Diagnostic> {
        let module = self.repl_module();
        // A line that does not compile must not leave any names behind.
        let names = self.globals.modules[module].clone();
        match self.compile_in(source, module, true) {
            Ok(compiled) => self.execute(&compiled.script),
            Err(error) => {
                self.globals.modules[module] = names;
                Err(error)
            }
        }
    }

    /// Compiles code that can use the names of earlier lines, without running
    /// it and without defining new names.
    pub fn compile_line(&mut self, source: &Rc<Source>) -> Result<Rc<Function>, Diagnostic> {
        let module = self.repl_module();
        let names = self.globals.modules[module].clone();
        let compiled = self.compile_in(source, module, true);
        self.globals.modules[module] = names;
        compiled.map(|compiled| compiled.script)
    }

    fn repl_module(&mut self) -> usize {
        match self.repl_module {
            Some(module) => module,
            None => *self.repl_module.insert(self.globals.add_module()),
        }
    }

    /// Checks a program without running it. Returns its code.
    pub fn compile(&mut self, source: &Rc<Source>) -> Result<Rc<Function>, Diagnostic> {
        let module = self.globals.add_module();
        Ok(self.compile_in(source, module, false)?.script)
    }

    /// Checks a program without running it. Gives the functions with types, and
    /// whether they can run as machine code.
    pub fn check(&mut self, source: &Rc<Source>) -> Result<Vec<TypedFunction>, Diagnostic> {
        let module = self.globals.add_module();
        let compiled = self.compile_in(source, module, false)?;
        let functions = compiled.lowered.into_iter().map(|function| TypedFunction {
            name: function.name.to_string(),
            span: function.span,
            problems: function
                .problems
                .into_iter()
                .map(|p| p.diagnostic)
                .collect(),
        });
        Ok(functions.collect())
    }

    /// Runs the top level of a program, and then each of its `test` blocks.
    pub fn run_tests(&mut self, source: &Rc<Source>) -> Result<Vec<TestResult>, Diagnostic> {
        let module = self.globals.add_module();
        let compiled = self.compile_in(source, module, false)?;
        self.execute(&compiled.script)?;
        let results = compiled.tests.iter().map(|(name, function)| TestResult {
            name: name.to_string(),
            error: self.execute(function).err(),
        });
        Ok(results.collect())
    }

    pub fn disassemble(&self, function: &Function) -> String {
        let modules = self.globals.modules.iter().flatten();
        let names = Names {
            symbols: &self.vm.cx.symbols,
            globals: modules.map(|(name, g)| (g.slot, &**name)).collect(),
        };
        function.disassemble(&names, &|value| self.vm.cx.repr(value))
    }

    /// The text of a value as it would appear in a program.
    pub fn repr(&self, value: Value) -> String {
        self.vm.cx.repr(value)
    }

    pub fn heap_stats(&self) -> HeapStats {
        self.vm.cx.heap.stats()
    }

    /// Collects garbage as often as possible, to find mistakes in the collector.
    pub fn stress_garbage_collector(&mut self) {
        self.vm.cx.heap.set_stress();
    }

    /// The names that a program can use without declaring them.
    pub fn builtin_names(&self) -> Vec<String> {
        let names = self.globals.modules[BUILTINS].keys();
        let mut names: Vec<String> = names
            .chain(&self.globals.method_names)
            .filter(|name| !name.starts_with('_'))
            .map(|name| name.to_string())
            .collect();
        names.sort();
        names.dedup();
        names
    }

    fn run_in(
        &mut self,
        source: &Rc<Source>,
        module: usize,
        allow_redeclaration: bool,
    ) -> Result<Value, Diagnostic> {
        let compiled = self.compile_in(source, module, allow_redeclaration)?;
        self.execute(&compiled.script)
    }

    fn execute(&mut self, function: &Rc<Function>) -> Result<Value, Diagnostic> {
        let count = self.globals.count as usize;
        self.vm.globals.resize(count, Value::Undef);
        for (name, script) in std::mem::take(&mut self.pending) {
            if let Err(error) = self.vm.run(&script) {
                self.modules.remove(&name);
                return Err(error);
            }
        }
        self.vm.run(function)
    }

    fn compile_in(
        &mut self,
        source: &Rc<Source>,
        module: usize,
        allow_redeclaration: bool,
    ) -> Result<Compiled, Diagnostic> {
        let program = parse(source)?;
        let imports = self.import_modules(source, &program)?;
        let input = Input {
            source,
            program: &program,
            module,
            imports: &imports,
            allow_redeclaration,
        };
        let cx = &mut self.vm.cx;
        let code = &mut self.vm.code;
        compiler::compile(
            &input,
            &mut self.globals,
            &mut cx.heap,
            &mut cx.symbols,
            code,
        )
    }

    /// Compiles the modules that a program imports, unless that happened before.
    fn import_modules(
        &mut self,
        source: &Rc<Source>,
        program: &Program,
    ) -> Result<HashMap<Name, usize>, Diagnostic> {
        let mut imports = HashMap::new();
        for stmt in &program.body.stmts {
            let StmtKind::Import {
                path, path_span, ..
            } = &stmt.kind
            else {
                continue;
            };
            let error = |message: String| Diagnostic::new(source, *path_span, message);
            let loaded = match path.strip_prefix("std/") {
                Some(name) => standard_module(name),
                None => self.vm.cx.host.load_module(&source.name, path),
            };
            let (name, text) = loaded.map_err(error)?;
            let module = match self.modules.get(&name) {
                Some(ModuleState::Ready(module)) => *module,
                Some(ModuleState::Loading) => {
                    return Err(error(format!("`{path}` ends up importing itself")));
                }
                None => {
                    self.modules.insert(name.clone(), ModuleState::Loading);
                    let module = self.globals.add_module();
                    let source = Source::new(name.clone(), text);
                    let compiled = match self.compile_in(&source, module, false) {
                        Ok(compiled) => compiled,
                        Err(error) => {
                            self.modules.remove(&name);
                            return Err(error);
                        }
                    };
                    // Its own imports are in the list already, so they run first.
                    self.pending.push((name.clone(), compiled.script));
                    self.modules.insert(name, ModuleState::Ready(module));
                    module
                }
            };
            imports.insert(path.clone(), module);
        }
        Ok(imports)
    }
}

/// Modules that are part of the language. They are written in Loquat.
pub const STANDARD_MODULES: [(&str, &str); 5] = [
    ("linalg", include_str!("std/linalg.loq")),
    ("matrix", include_str!("std/matrix.loq")),
    ("numbers", include_str!("std/numbers.loq")),
    ("signal", include_str!("std/signal.loq")),
    ("stats", include_str!("std/stats.loq")),
];

fn standard_module(wanted: &str) -> Result<(String, String), String> {
    let wanted = wanted.strip_suffix(".loq").unwrap_or(wanted);
    let found = STANDARD_MODULES.iter().find(|(name, _)| *name == wanted);
    found
        .map(|(name, text)| (format!("std/{name}.loq"), text.to_string()))
        .ok_or_else(|| {
            let names = STANDARD_MODULES.map(|(name, _)| format!("`std/{name}`"));
            format!("there is no `std/{wanted}`, only {}", names.join(", "))
        })
}
