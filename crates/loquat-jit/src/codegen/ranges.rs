//! Checks a whole loop at once.
//!
//! In `for i in a..b { total += xs[2 * i + k] }`, every index has to be inside
//! of the list and no arithmetic may overflow. The index grows evenly with `i`,
//! so if it is fine in the first round and in the last one, it is fine in every
//! round. This module works that out before the loop. The loop is then there
//! twice: once without checks, for when everything is fine, and once with them,
//! which also finds the right error.
//!
//! Small functions inside the loop take part, such as the ones behind
//! `matrix[i, j]`.

use std::collections::{HashMap, HashSet};

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, Value};
use loquat::ast::BinOp;
use loquat::ir::{Builtin, Expr, ExprKind, VarId, NEVER};
use loquat::machine::Layout;
use loquat::types::TypeId;

use super::{Generator, Path, Val};

/// Above this size, checks are a small part of the work of a loop.
const MAX_SIZE: usize = 300;

/// An expression in the code of a function. A function that is copied into the
/// loop twice has two different numbers.
type Place = (usize, *const Expr);

/// What needs no check in the current loop.
#[derive(Default)]
pub(super) struct Proven {
    places: HashSet<Place>,
    /// Arithmetic with the same result in every round.
    results: HashMap<Place, Value>,
    /// Where items are. In `i * width + j`, only `j` changes, so the rest goes
    /// into an address before the loop.
    addresses: HashMap<Place, Address>,
}

#[derive(Clone, Copy)]
struct Address {
    base: Value,
    /// The part of the index that is not in `base`.
    index: *const Expr,
}

/// Gives every function that is copied into another one a number.
#[derive(Default)]
pub(super) struct Copies {
    numbers: HashMap<Place, usize>,
    /// The function whose code is being written.
    pub(super) current: usize,
}

impl Copies {
    pub(super) fn number(&mut self, outer: usize, call: &Expr) -> usize {
        let next = self.numbers.len() + 1;
        *self.numbers.entry((outer, call)).or_insert(next)
    }
}

/// The value of an int in the first and the last round.
#[derive(Clone, Copy)]
struct Ends {
    first: Value,
    last: Value,
    same: bool,
}

/// What is known about the variables of a function.
struct Scope {
    copy: usize,
    depth: usize,
    paths: HashMap<VarId, Path>,
    ends: HashMap<VarId, Ends>,
}

#[derive(Default)]
struct Proof {
    proven: Proven,
    /// Conditions that have to hold.
    all: Option<Value>,
    indexes: usize,
}

impl<'a> Generator<'a, '_> {
    /// Gives a condition and what it proves about a loop over `var`.
    pub(super) fn prove(
        &mut self,
        body: &'a Expr,
        var: VarId,
        start: Value,
        end: Value,
    ) -> Option<(Value, Proven)> {
        let mut parts = 0;
        let mut has_loop = false;
        crate::each_expr(body, &mut |expr| {
            parts += 1;
            has_loop |= matches!(
                expr.kind,
                ExprKind::ForRange { .. } | ExprKind::ForList { .. } | ExprKind::While(..)
            );
        });
        if has_loop || parts > MAX_SIZE || self.is_cold {
            return None;
        }
        let changing = self.changes(&[body]).0;
        if changing.contains(&var) {
            return None;
        }
        let mut scope = Scope {
            copy: self.copies.current,
            depth: self.callers.len(),
            paths: HashMap::new(),
            ends: HashMap::new(),
        };
        let mut used = HashSet::new();
        crate::each_expr(body, &mut |expr| {
            if let ExprKind::Var(name) = expr.kind {
                used.insert(name);
            }
        });
        for name in used {
            if changing.contains(&name) {
                continue;
            }
            scope.paths.extend(self.find(name).map(|path| (name, path)));
            if name != var && self.frame.function.vars[name as usize] == TypeId::INT {
                let Val::Scalar(value) = self.get_var(name) else {
                    continue;
                };
                scope.ends.insert(name, Ends::same(value));
            }
        }
        let last = self.b.ins().iadd_imm_s(end, -1);
        let counter = Ends {
            first: start,
            last,
            same: false,
        };
        scope.ends.insert(var, counter);
        let mut proof = Proof::default();
        self.visit(body, &scope, &mut proof);
        let all = proof.all.filter(|_| proof.indexes > 0)?;
        Some((all, proof.proven))
    }

    /// Whether an expression needs no check.
    pub(super) fn is_proven(&self, expr: *const Expr) -> bool {
        self.proven.places.contains(&(self.copies.current, expr))
    }

    /// The result of arithmetic that stays the same during the loop.
    pub(super) fn proven_result(&self, expr: *const Expr) -> Option<Value> {
        let place = (self.copies.current, expr);
        self.proven.results.get(&place).copied()
    }

    /// The place of an item whose index needs no check.
    pub(super) fn proven_place(&mut self, expr: &'a Expr, index: &'a Expr, ty: TypeId) -> Value {
        let place = (self.copies.current, std::ptr::from_ref(expr));
        let address = self.proven.addresses[&place];
        let mut index = index;
        while !std::ptr::eq(index, address.index) {
            let ExprKind::Binary(_, left, right) = &index.kind else {
                unreachable!("the rest of the index is a part of it");
            };
            let mut is_left = false;
            crate::each_expr(left, &mut |part| {
                is_left |= std::ptr::eq(part, address.index)
            });
            index = if is_left { left } else { right };
        }
        let index = self.scalar(index);
        self.item_place(address.base, index, ty)
    }

    fn require(&mut self, condition: Value, proof: &mut Proof) {
        proof.all = Some(match proof.all {
            Some(all) => self.b.ins().band(all, condition),
            None => condition,
        });
    }

    fn visit(&mut self, expr: &'a Expr, scope: &Scope, proof: &mut Proof) {
        match &expr.kind {
            ExprKind::Index(list, index) => {
                if self.visit_index(expr, list, index, scope, proof) {
                    return self.visit(index, scope, proof);
                }
            }
            ExprKind::SetIndex {
                list, index, value, ..
            } => {
                if self.visit_index(expr, list, index, scope, proof) {
                    self.visit(index, scope, proof);
                    return self.visit(value, scope, proof);
                }
            }
            ExprKind::If(condition, then, None)
                if then.ty == NEVER && is_guard(then, scope.copy != 0) =>
            {
                if self.is_never(condition, scope, proof) {
                    proof.proven.places.insert((scope.copy, expr));
                    return;
                }
            }
            ExprKind::Call(id, args) => {
                if let Some(function) = self.small(*id, scope.depth) {
                    let changing = self.changes(&[&function.body]).0;
                    let mut inner = Scope {
                        copy: self.copies.number(scope.copy, expr),
                        depth: scope.depth + 1,
                        paths: HashMap::new(),
                        ends: HashMap::new(),
                    };
                    for (var, arg) in args.iter().enumerate() {
                        if changing.contains(&(var as VarId)) {
                            continue;
                        }
                        let path = Path::of(arg, &|var| scope.paths.get(&var).cloned());
                        inner.paths.extend(path.map(|path| (var as VarId, path)));
                        if arg.ty == TypeId::INT {
                            let ends = self.ends(arg, scope, proof);
                            inner.ends.extend(ends.map(|ends| (var as VarId, ends)));
                        }
                    }
                    self.visit(&function.body, &inner, proof);
                }
            }
            _ => {}
        }
        let mut parts = Vec::new();
        expr.each_part(&mut |part| parts.push(part));
        for part in parts {
            self.visit(part, scope, proof);
        }
    }

    fn visit_index(
        &mut self,
        expr: &'a Expr,
        list: &'a Expr,
        index: &'a Expr,
        scope: &Scope,
        proof: &mut Proof,
    ) -> bool {
        let path = Path::of(list, &|var| scope.paths.get(&var).cloned());
        let Some(&(data, len)) = path.and_then(|path| self.known.items.get(&path)) else {
            return false;
        };
        let Some(ends) = self.ends(index, scope, proof) else {
            return false;
        };
        let Layout::List(item) = self.layout(list.ty) else {
            return false;
        };
        let mut address = Address { base: data, index };
        let mut rest = index;
        while let ExprKind::Binary(BinOp::Add, left, right) = &rest.kind {
            let result = |expr: &Expr| match expr.kind {
                // Adding these here costs nothing during the loop.
                ExprKind::Var(var) => {
                    let ends = scope.ends.get(&var).filter(|ends| ends.same);
                    ends.map(|ends| ends.first)
                }
                _ => proof.proven.results.get(&(scope.copy, expr)).copied(),
            };
            let (stays, grows) = match (result(left), result(right)) {
                (Some(stays), None) => (stays, right),
                (None, Some(stays)) => (stays, left),
                _ => break,
            };
            let offset = self.item_offset(stays, item);
            address.base = self.b.ins().iadd(address.base, offset);
            address.index = &**grows;
            rest = grows;
        }
        proof.proven.addresses.insert((scope.copy, expr), address);
        for value in ends.values() {
            let inside = self.b.ins().icmp(IntCC::UnsignedLessThan, value, len);
            self.require(inside, proof);
        }
        proof.proven.places.insert((scope.copy, expr));
        proof.indexes += 1;
        true
    }

    /// The ends of an int that grows evenly, or not at all.
    fn ends(&mut self, expr: &'a Expr, scope: &Scope, proof: &mut Proof) -> Option<Ends> {
        match &expr.kind {
            ExprKind::Int(n) => Some(Ends::same(self.int(*n))),
            ExprKind::Var(var) => scope.ends.get(var).copied(),
            ExprKind::Field(..) if expr.ty == TypeId::INT => {
                let path = Path::of(expr, &|var| scope.paths.get(&var).cloned())?;
                self.known.fields.get(&path).copied().map(Ends::same)
            }
            ExprKind::Builtin(Builtin::Len, args) => {
                let path = Path::of(&args[0], &|var| scope.paths.get(&var).cloned())?;
                let items = self.known.items.get(&path)?;
                // The length is also 0 if there is no such list.
                (!path.has_index()).then_some(Ends::same(items.1))
            }
            ExprKind::Binary(op @ (BinOp::Add | BinOp::Sub | BinOp::Mul), left, right)
                if expr.ty == TypeId::INT =>
            {
                let left = self.ends(left, scope, proof)?;
                let right = self.ends(right, scope, proof)?;
                let same = left.same && right.same;
                if *op == BinOp::Mul && !left.same && !right.same {
                    return None;
                }
                let first = self.checked(*op, left.first, right.first, proof);
                let last = match same {
                    true => first,
                    false => self.checked(*op, left.last, right.last, proof),
                };
                proof.proven.places.insert((scope.copy, expr));
                if same {
                    proof.proven.results.insert((scope.copy, expr), first);
                }
                Some(Ends { first, last, same })
            }
            _ => None,
        }
    }

    fn checked(&mut self, op: BinOp, a: Value, b: Value, proof: &mut Proof) -> Value {
        let (result, overflow) = match op {
            BinOp::Add => self.b.ins().sadd_overflow(a, b),
            BinOp::Sub => self.b.ins().ssub_overflow(a, b),
            _ => self.b.ins().smul_overflow(a, b),
        };
        let fits = self.b.ins().icmp_imm_s(IntCC::Equal, overflow, 0);
        self.require(fits, proof);
        result
    }

    /// Requires that a condition is false in every round, if that can be told
    /// from the first and the last one.
    fn is_never(&mut self, condition: &'a Expr, scope: &Scope, proof: &mut Proof) -> bool {
        match &condition.kind {
            ExprKind::Or(left, right) => {
                self.is_never(left, scope, proof) && self.is_never(right, scope, proof)
            }
            ExprKind::Binary(op, left, right) if left.ty == TypeId::INT => {
                let opposite = match op {
                    BinOp::Lt => IntCC::SignedGreaterThanOrEqual,
                    BinOp::Le => IntCC::SignedGreaterThan,
                    BinOp::Gt => IntCC::SignedLessThanOrEqual,
                    BinOp::Ge => IntCC::SignedLessThan,
                    _ => return false,
                };
                let Some(left) = self.ends(left, scope, proof) else {
                    return false;
                };
                let Some(right) = self.ends(right, scope, proof) else {
                    return false;
                };
                let rounds = if left.same && right.same { 1 } else { 2 };
                let pairs = [(left.first, right.first), (left.last, right.last)];
                for (left, right) in pairs.into_iter().take(rounds) {
                    let holds = self.b.ins().icmp(opposite, left, right);
                    self.require(holds, proof);
                }
                true
            }
            _ => false,
        }
    }
}

impl Ends {
    fn same(value: Value) -> Ends {
        Ends {
            first: value,
            last: value,
            same: true,
        }
    }

    fn values(self) -> impl Iterator<Item = Value> {
        let last = (!self.same).then_some(self.last);
        [self.first].into_iter().chain(last)
    }
}

/// Whether code that leaves the usual way looks like it is for rare cases: it
/// fails, or returns early from a small function.
pub(super) fn is_guard(then: &Expr, in_copy: bool) -> bool {
    let mut fails = false;
    let mut goes_on = false;
    crate::each_expr(then, &mut |expr| match expr.kind {
        ExprKind::Fail(_) => fails = true,
        ExprKind::Break | ExprKind::Continue => goes_on = true,
        _ => {}
    });
    (fails || in_copy) && !goes_on
}
