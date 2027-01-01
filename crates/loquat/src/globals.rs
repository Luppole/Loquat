//! What the compiler knows about the top-level names of each module.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::ast::Name;
use crate::ir::FuncId;
use crate::types::TypeId;

/// The module that holds the standard library. Every module can see it.
pub const BUILTINS: usize = 0;

#[derive(Debug, Default)]
pub struct Globals {
    pub modules: Vec<HashMap<Name, Global>>,
    /// How many slots the virtual machine needs.
    pub count: u32,
    /// Where a field with this name was last declared. The virtual machine
    /// looks there first.
    pub field_hints: HashMap<Name, u8>,
    /// The names of all methods on built-in types.
    pub method_names: HashSet<Name>,
    /// The fields of every type that has types for all of them.
    pub structs: HashMap<u32, Rc<Vec<(Name, TypeId)>>>,
    /// The functions whose parameters all have types that machine code knows.
    pub callables: HashMap<FuncId, Callable>,
    /// Where those functions are, by global.
    pub native_functions: HashMap<u32, FuncId>,
    /// The same for methods, by type and name.
    pub native_methods: HashMap<(u32, Name), FuncId>,
    /// What the annotations inside functions mean, by module and position.
    pub annotations: HashMap<(usize, u32), TypeId>,
}

#[derive(Clone, Debug)]
pub struct Global {
    pub slot: u32,
    pub mutable: bool,
    pub ty: TypeId,
    /// The value of a `let` whose value is known before the program runs.
    pub constant: Option<Constant>,
    pub kind: GlobalKind,
}

#[derive(Clone, Copy, Debug)]
pub enum Constant {
    Int(i64),
    Float(f64),
    Bool(bool),
}

/// What a call of a function with types needs to know.
#[derive(Clone, Debug)]
pub struct Callable {
    pub name: Name,
    pub params: Vec<(Name, TypeId)>,
    /// The defaults of the last parameters. `None` stands for a default that is
    /// not a constant.
    pub defaults: Vec<Option<Constant>>,
    /// Not known while a function without a result type is being compiled.
    pub returns: Option<TypeId>,
}

#[derive(Clone, Debug)]
pub enum GlobalKind {
    Value,
    Function { required: usize, params: usize },
    Type(Rc<TypeInfo>),
    Module(usize),
}

#[derive(Debug)]
pub struct TypeInfo {
    pub name: Name,
    pub fields: Vec<Name>,
    /// The global that holds the type object.
    pub type_global: u32,
    /// The names of all variants of the enum that this is a variant of.
    pub siblings: Option<Rc<Vec<Name>>>,
    pub is_enum: bool,
}

impl Globals {
    pub fn new() -> Self {
        Globals {
            modules: vec![HashMap::new()],
            ..Globals::default()
        }
    }

    pub fn add_module(&mut self) -> usize {
        self.modules.push(HashMap::new());
        self.modules.len() - 1
    }

    pub fn new_slot(&mut self) -> u32 {
        self.count += 1;
        self.count - 1
    }

    pub fn define(&mut self, module: usize, name: &Name, mutable: bool, kind: GlobalKind) -> u32 {
        let slot = self.new_slot();
        let global = Global {
            slot,
            mutable,
            ty: TypeId::ANY,
            constant: None,
            kind,
        };
        self.modules[module].insert(name.clone(), global);
        slot
    }

    pub fn lookup(&self, module: usize, name: &str) -> Option<&Global> {
        self.modules[module]
            .get(name)
            .or_else(|| self.modules[BUILTINS].get(name))
    }
}
