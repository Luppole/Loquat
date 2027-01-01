//! Decides which objects machine code has to show to the garbage collector.

use std::collections::{HashMap, HashSet};

use loquat::ir::{Builtin, Expr, ExprKind, Function, VarId};

use crate::each_expr;

/// Gives a test for whether the object that an expression gives needs a place
/// of its own. Variables have their own places, which most expressions that
/// only pass an object on can rely on.
pub fn find(function: &Function) -> impl Fn(&Expr) -> bool {
    let mut assigned: HashMap<VarId, u32> = (0..function.params as VarId).map(|v| (v, 1)).collect();
    let mut brief = HashSet::new();
    each_expr(&function.body, &mut |expr| match &expr.kind {
        ExprKind::Set(var, _) => *assigned.entry(*var).or_default() += 1,
        // Nothing can be collected between finding these objects and the one
        // moment that they are used.
        ExprKind::Field(object, _) => {
            brief.insert(std::ptr::from_ref::<Expr>(object));
        }
        ExprKind::Index(list, index) if !allocates(index) => {
            brief.insert(std::ptr::from_ref::<Expr>(list));
        }
        ExprKind::SetIndex {
            list, index, value, ..
        } if !allocates(index) && !allocates(value) => {
            brief.insert(std::ptr::from_ref::<Expr>(list));
        }
        ExprKind::Builtin(Builtin::Len | Builtin::Pop, args) => {
            brief.insert(std::ptr::from_ref(&args[0]));
        }
        _ => {}
    });
    move |expr| {
        if brief.contains(&std::ptr::from_ref(expr)) {
            return false;
        }
        match expr.kind {
            // A variable that changes can let go of an object that is in use.
            ExprKind::Var(var) => assigned.get(&var).is_some_and(|&times| times > 1),
            ExprKind::Block(_) | ExprKind::If(..) => false,
            _ => true,
        }
    }
}

/// Whether the garbage collector could run during an expression.
pub fn allocates(expr: &Expr) -> bool {
    let mut found = false;
    each_expr(expr, &mut |part| {
        found |= match part.kind {
            ExprKind::Call(..) | ExprKind::New(_) | ExprKind::List(_) => true,
            ExprKind::EmptyFor(_) | ExprKind::Block(_) => true,
            ExprKind::Builtin(builtin, _) => makes_object(builtin),
            _ => false,
        };
    });
    found
}

/// Whether a builtin function gives a new object.
pub fn makes_object(builtin: Builtin) -> bool {
    matches!(
        builtin,
        Builtin::Copy
            | Builtin::Reverse
            | Builtin::Concat
            | Builtin::Repeat
            | Builtin::Slice
            | Builtin::Sort
    )
}
