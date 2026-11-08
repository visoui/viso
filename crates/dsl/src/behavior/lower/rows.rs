//! A `for` over the rows of a handle that writes only the row's own records
//! back: `for (id, (p, v)) in query { let .. ; world.set(id, P { .. }) }`.
//! Its body lowers as a closure from the row to the records it sets, run as
//! the handle's column update with the closure's kernel, so the loop builds
//! no row and its writes land in the columns. A body the kernel cannot run
//! lowers as the loop it is.

use viso_behavior::native::{NativeEntry, SchemaTy, TypeKeys};

use super::super::ir::{Const, Function, FunctionKind, Inst, Reg};
use super::super::kernel::KernelRequest;
use super::{Frame, Lower, Lowerer};
use crate::ast::{AstNode, CallExpr, Expr, FieldExpr};
use crate::hir::Ty;
use crate::hir::infer::body::{child_of, emit_args};
use crate::hir::infer::first_child_expr;
use crate::hir::infer::pattern::name_token;
use crate::resolve::{LocalSlot, Resolution, SymbolId};
use crate::syntax::{SyntaxKind, SyntaxNode};

/// One statement of a row loop's body.
enum Step {
    /// A `let`, lowered as it is.
    Let(SyntaxNode),
    /// A `set` of the row's id: the record value it writes.
    Set(Expr),
}

/// A row loop the body of which fits a column update.
struct RowLoop<'n> {
    /// The handle's update method.
    update: &'n NativeEntry,
    /// The row's type: a record or a tuple of records.
    row: Ty,
    /// The pattern binding the row.
    parts: SyntaxNode,
    body: Vec<Step>,
    /// The row's records and whether it is a tuple of them.
    rows: Vec<SymbolId>,
    row_tuple: bool,
    /// The records set, in the order set, as indices into `rows`.
    outputs: Vec<usize>,
    /// Their keys for the update's set type argument.
    keys: u64,
}

impl<'a> Lowerer<'_, 'a> {
    /// Lowers the `for` statement `stmt` over the handle `iterable` of type
    /// `ty` as the handle's column update when its body fits one, returning
    /// whether it did. When it does not, nothing is emitted.
    pub(super) fn row_loop(
        &mut self,
        stmt: &SyntaxNode,
        iterable: &Expr,
        pattern: &SyntaxNode,
        ty: &Ty,
    ) -> Lower<bool> {
        let Some(plan) = self.row_loop_plan(stmt, pattern, ty) else {
            return Ok(false);
        };
        let start = self.b.program.functions.len();
        let pending = self.b.kernels.len();
        self.frames.push(Frame::default());
        let lowered = self.row_closure_body(&plan);
        let frame = self.frames.pop().expect("the row frame");
        lowered?;
        let func = self.b.push(Function {
            name: format!("{}/rows", self.name),
            kind: FunctionKind::Closure,
            symbol: None,
            module: self.module,
            params: 1,
            captures: frame.captures.iter().map(|(_, reg)| *reg).collect(),
            body: Ok(frame.body),
        });
        let request = KernelRequest {
            func,
            at: stmt.text_range(),
            inputs: self.kernel_inputs(&plan.rows),
            row_tuple: plan.row_tuple,
            outputs: plan.outputs.clone(),
            result_tuple: plan.outputs.len() > 1,
        };
        let kernel = match super::super::kernel::compile(&self.b.program, &request) {
            Ok(kernel) => kernel,
            Err(_) => {
                // The closure is nobody's: drop it unless its body left
                // something else behind.
                if self.b.program.functions.len() == start + 1 && self.b.kernels.len() == pending {
                    self.b.program.functions.truncate(start);
                }
                return Ok(false);
            }
        };
        if !self
            .b
            .program
            .kernels
            .iter()
            .any(|k| k.chunk == kernel.chunk)
        {
            self.b.program.kernels.push(kernel);
        }
        let handle = self.expr(iterable)?;
        let mut sources = Vec::with_capacity(frame.captures.len());
        for (slot, _) in &frame.captures {
            sources.push(self.local(*slot)?);
        }
        let closure = self.reg();
        self.emit(Inst::Closure {
            dst: closure,
            func,
            captures: sources,
        });
        let keys = self.constant(Const::Int(i128::from(plan.keys)));
        let mut written = [handle, closure].into_iter();
        let args: Vec<Reg> = plan
            .update
            .function
            .params
            .iter()
            .filter_map(|p| match p.ty {
                SchemaTy::TypeKey(_) => Some(keys),
                _ => written.next(),
            })
            .collect();
        let import = self.b.native(plan.update);
        let dst = self.reg();
        self.emit(Inst::Native { dst, import, args });
        Ok(true)
    }

    /// The closure's body: the row binds the parts pattern, the `let`s lower
    /// in order, and it returns what each `set` writes, a tuple of them when
    /// more than one.
    fn row_closure_body(&mut self, plan: &RowLoop<'_>) -> Lower<()> {
        let row = self.reg();
        self.destructure(&plan.parts, row, &plan.row)?;
        let mut outs = Vec::with_capacity(plan.outputs.len());
        for step in &plan.body {
            match step {
                Step::Let(stmt) => self.at(stmt.text_range(), |l| l.stmt(stmt))?,
                Step::Set(value) => {
                    let out = self.at(value.syntax().text_range(), |l| l.expr(value))?;
                    outs.push(out);
                }
            }
        }
        let src = match outs[..] {
            [one] => one,
            _ => {
                let dst = self.reg();
                self.emit(Inst::Make {
                    dst,
                    tag: 0,
                    fields: outs,
                });
                dst
            }
        };
        self.emit(Inst::Return { src });
        Ok(())
    }

    /// The row loop `stmt` is when its handle declares one and its body is
    /// `let`s and `set`s of the row's id writing distinct records of the row,
    /// the id read nowhere else.
    fn row_loop_plan(
        &self,
        stmt: &SyntaxNode,
        pattern: &SyntaxNode,
        ty: &Ty,
    ) -> Option<RowLoop<'a>> {
        let Ty::Native(id, targs) = ty else {
            return None;
        };
        let natives = self.env.natives()?;
        let handle = natives.ty_by_id(*id)?;
        let looped = handle.ty.row_loop?;
        let update = natives.function(&format!("{}::{}", handle.path, looped.update))?;
        let bound = update.function.generics.first()?.bound;
        let row = targs.first()?.clone();
        let (rows, row_tuple) = self.records(&row)?;
        // `(id, parts)`.
        let pair = unwrap(pattern);
        if pair.kind() != SyntaxKind::TuplePattern {
            return None;
        }
        let [id_pattern, parts] = &pair.children()[..] else {
            return None;
        };
        let id_pattern = unwrap(id_pattern);
        if id_pattern.kind() != SyntaxKind::IdentPattern {
            return None;
        }
        let Some(Resolution::Local(id_slot)) =
            self.cx.resolution_at(name_token(&id_pattern)?.text_range())
        else {
            return None;
        };
        let block = child_of(stmt, SyntaxKind::Block)?;
        // A closure in the body would lower into one the kernel refuses.
        if block
            .descendants()
            .iter()
            .any(|n| n.kind() == SyntaxKind::ClosureExpr)
        {
            return None;
        }
        let mut body = Vec::new();
        let mut outputs = Vec::new();
        let mut keys = Vec::new();
        for s in block.children() {
            match s.kind() {
                SyntaxKind::LetStmt => body.push(Step::Let(s)),
                SyntaxKind::ExprStmt => {
                    let call = CallExpr::cast(first_child_expr(&s)?.syntax().clone())?;
                    let native = self.cx.native_call(call.syntax().text_range())?;
                    let entry = natives.function_by_id(native.id)?;
                    if !native.receiver || *entry.path != *looped.set {
                        return None;
                    }
                    let receiver = call
                        .callee()
                        .and_then(|c| FieldExpr::cast(c.syntax().clone()))
                        .and_then(|f| f.receiver())?;
                    if !is_place(receiver.syntax()) {
                        return None;
                    }
                    let args = emit_args(call.syntax());
                    let [(None, target), (None, value)] = &args[..] else {
                        return None;
                    };
                    if self.local_of(target) != Some(id_slot) {
                        return None;
                    }
                    let Some(Ty::Named(record, a)) = self.cx.type_of(value) else {
                        return None;
                    };
                    let at = rows.iter().position(|r| r == record)?;
                    if !a.is_empty() || outputs.contains(&at) {
                        return None;
                    }
                    outputs.push(at);
                    keys.push(self.env.derive_key(bound, *record)?);
                    body.push(Step::Set(value.clone()));
                }
                _ => return None,
            }
        }
        if outputs.is_empty() {
            return None;
        }
        // The id is read only as the target of the `set`s.
        let reads = block
            .descendants()
            .iter()
            .filter(|n| n.kind() == SyntaxKind::PathExpr)
            .filter(|n| {
                Expr::cast((*n).clone()).is_some_and(|e| self.local_of(&e) == Some(id_slot))
            })
            .count();
        if reads != outputs.len() {
            return None;
        }
        Some(RowLoop {
            update,
            row,
            parts: parts.clone(),
            body,
            rows,
            row_tuple,
            outputs,
            keys: TypeKeys::<0>::pack(&keys)?,
        })
    }

    /// The local a one-segment path expression names.
    pub(super) fn local_of(&self, e: &Expr) -> Option<LocalSlot> {
        if e.syntax().kind() != SyntaxKind::PathExpr {
            return None;
        }
        let path = crate::ast::PathExpr::cast(e.syntax().clone())?;
        let segments: Vec<_> = path.segments().collect();
        let [head] = &segments[..] else {
            return None;
        };
        match self.cx.resolution_at(head.text_range()) {
            Some(Resolution::Local(slot)) => Some(slot),
            _ => None,
        }
    }
}

/// Whether `node` is a name or a field chain on one, which reads without
/// effect.
fn is_place(node: &SyntaxNode) -> bool {
    match node.kind() {
        SyntaxKind::PathExpr => true,
        SyntaxKind::FieldExpr => FieldExpr::cast(node.clone())
            .and_then(|f| f.receiver())
            .is_some_and(|r| is_place(r.syntax())),
        _ => false,
    }
}

/// `pattern` without its `Pattern`/parenthesis wrappers.
pub(super) fn unwrap(pattern: &SyntaxNode) -> SyntaxNode {
    let mut node = pattern.clone();
    while matches!(node.kind(), SyntaxKind::Pattern | SyntaxKind::ParenPattern) {
        match node.children().into_iter().next() {
            Some(inner) => node = inner,
            None => break,
        }
    }
    node
}
