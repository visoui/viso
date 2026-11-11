//! A `for` over the rows of a handle that writes only the row's own records
//! back: `for (id, (p, v)) in query { let .. ; world.set(id, P { .. }) }`,
//! the `set`s maybe under `if`s, an arm that sets a record another sets
//! keeping the row's (an `if c { continue }` keeps every one). Its
//! body lowers as a closure from the row to the records it sets, run as the
//! handle's column update with the closure's kernel, so the loop builds no
//! row and its writes land in the columns. A body the kernel cannot run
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
    /// A `set` of the row's id: the output it is, and the record it writes.
    Set(usize, Expr),
    /// An `if`: the outputs either arm sets, and each arm's; an output one
    /// arm does not set keeps the row's record there.
    If {
        cond: Expr,
        then: (Vec<Step>, Vec<usize>),
        other: (Vec<Step>, Vec<usize>),
        sets: Vec<usize>,
    },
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
        let mut outs = vec![None; plan.outputs.len()];
        let keep = Keep {
            row,
            tuple: plan.row_tuple,
            outputs: &plan.outputs,
        };
        self.row_steps(&plan.body, &mut outs, false, &keep)?;
        let outs: Vec<Reg> = outs.into_iter().map(|o| o.expect("set")).collect();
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

    /// Lowers `steps`, each output's value into `outs`: under an `if`, moved
    /// into the register the `if` gave it.
    fn row_steps(
        &mut self,
        steps: &[Step],
        outs: &mut [Option<Reg>],
        arm: bool,
        keep: &Keep<'_>,
    ) -> Lower<()> {
        for step in steps {
            match step {
                Step::Let(stmt) => self.at(stmt.text_range(), |l| l.stmt(stmt))?,
                Step::Set(o, value) => {
                    let v = self.at(value.syntax().text_range(), |l| l.expr(value))?;
                    match outs[*o] {
                        Some(dst) if arm => {
                            self.emit(Inst::Move { dst, src: v });
                        }
                        _ => outs[*o] = Some(v),
                    }
                }
                Step::If {
                    cond,
                    then,
                    other,
                    sets,
                } => {
                    for &o in sets {
                        if outs[o].is_none() {
                            outs[o] = Some(self.reg());
                        }
                    }
                    let test = self.at(cond.syntax().text_range(), |l| l.expr(cond))?;
                    let skip = self.jump_if(test, false);
                    self.row_arm(then, sets, outs, keep)?;
                    let end = self.jump();
                    self.patch_here(&[skip]);
                    self.row_arm(other, sets, outs, keep)?;
                    self.patch_here(&[end]);
                }
            }
        }
        Ok(())
    }

    /// An arm of an `if` setting `sets`: its steps, then the row's record for
    /// each of `sets` it does not set.
    fn row_arm(
        &mut self,
        (steps, set): &(Vec<Step>, Vec<usize>),
        sets: &[usize],
        outs: &mut [Option<Reg>],
        keep: &Keep<'_>,
    ) -> Lower<()> {
        self.row_steps(steps, outs, true, keep)?;
        for &o in sets.iter().filter(|o| !set.contains(o)) {
            let dst = outs[o].expect("the if's register");
            let src = match keep.tuple {
                true => {
                    let src = self.reg();
                    self.emit(Inst::Field {
                        dst: src,
                        src: keep.row,
                        index: keep.outputs[o] as u32,
                    });
                    src
                }
                false => keep.row,
            };
            self.emit(Inst::Move { dst, src });
        }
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
        let mut outputs = Vec::new();
        let mut keys = Vec::new();
        let mut sets = 0;
        let body = {
            let mut cx = Sets {
                rows: &rows,
                id_slot,
                bound,
                set: looped.set,
                outputs: &mut outputs,
                keys: &mut keys,
                count: &mut sets,
            };
            self.row_block(&block, false, &mut cx)?.0
        };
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
        if reads != sets {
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

    /// The steps of `block` and the outputs they set, each once.
    fn row_block(
        &self,
        block: &SyntaxNode,
        after: bool,
        cx: &mut Sets<'_>,
    ) -> Option<(Vec<Step>, Vec<usize>)> {
        self.row_stmts(&block.children(), after, cx)
    }

    /// The steps of the statements `stmts` and the outputs they set; `after`
    /// when more of the row's body runs once they end.
    fn row_stmts(
        &self,
        stmts: &[SyntaxNode],
        after: bool,
        cx: &mut Sets<'_>,
    ) -> Option<(Vec<Step>, Vec<usize>)> {
        let mut body = Vec::new();
        let mut set: Vec<usize> = Vec::new();
        for (i, s) in stmts.iter().enumerate() {
            let follows = after || i + 1 < stmts.len();
            let (step, sets) = match s.kind() {
                SyntaxKind::LetStmt if !jumps(s) => (Step::Let(s.clone()), Vec::new()),
                // `if c { .. continue }`: the rest is its `else`.
                SyntaxKind::IfStmt if continues(s) => {
                    let (step, sets) = self.row_if(s, Some(&stmts[i + 1..]), after, cx)?;
                    merge(&mut set, sets)?;
                    body.push(step);
                    return Some((body, set));
                }
                // A `continue` nested in an arm skips what follows the
                // `if` too, which its arm's steps cannot.
                SyntaxKind::IfStmt if follows && jumps(s) => return None,
                SyntaxKind::IfStmt => self.row_if(s, None, follows, cx)?,
                SyntaxKind::ExprStmt if !jumps(s) => {
                    let (o, value) = self.row_set(s, cx)?;
                    (Step::Set(o, value), vec![o])
                }
                _ => return None,
            };
            merge(&mut set, sets)?;
            body.push(step);
        }
        Some((body, set))
    }

    /// An `if`, its `else` an `else if`, a block, `rest` when its block ends
    /// in a `continue`, or nothing.
    fn row_if(
        &self,
        node: &SyntaxNode,
        rest: Option<&[SyntaxNode]>,
        after: bool,
        cx: &mut Sets<'_>,
    ) -> Option<(Step, Vec<usize>)> {
        let cond = first_child_expr(node)?;
        let mut arms = node.children().into_iter().filter(|c| {
            !c.ptr_eq(cond.syntax())
                && matches!(
                    c.kind(),
                    SyntaxKind::Block | SyntaxKind::IfStmt | SyntaxKind::IfExpr
                )
        });
        let then = arms.next()?;
        let other = arms.next();
        let then = match rest {
            Some(_) => {
                let stmts = then.children();
                self.row_stmts(&stmts[..stmts.len() - 1], false, cx)?
            }
            None => self.row_block(&then, after, cx)?,
        };
        let other = match (rest, other) {
            (Some(rest), None) => self.row_stmts(rest, after, cx)?,
            (Some(_), Some(_)) => return None,
            (None, None) => (Vec::new(), Vec::new()),
            (None, Some(other)) if other.kind() == SyntaxKind::Block => {
                self.row_block(&other, after, cx)?
            }
            (None, Some(other)) => {
                let (step, sets) = self.row_if(&other, None, after, cx)?;
                (vec![step], sets)
            }
        };
        let mut sets = then.1.clone();
        for &o in &other.1 {
            if !sets.contains(&o) {
                sets.push(o);
            }
        }
        let step = Step::If {
            cond,
            then,
            other,
            sets: sets.clone(),
        };
        Some((step, sets))
    }

    /// A `set` statement of the row's id: the output it is and its value.
    fn row_set(&self, s: &SyntaxNode, cx: &mut Sets<'_>) -> Option<(usize, Expr)> {
        let natives = self.env.natives()?;
        let call = CallExpr::cast(first_child_expr(s)?.syntax().clone())?;
        let native = self.cx.native_call(call.syntax().text_range())?;
        let entry = natives.function_by_id(native.id)?;
        if !native.receiver || *entry.path != *cx.set {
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
        if self.local_of(target) != Some(cx.id_slot) {
            return None;
        }
        let Some(Ty::Named(record, a)) = self.cx.type_of(value) else {
            return None;
        };
        let at = cx.rows.iter().position(|r| r == record)?;
        if !a.is_empty() {
            return None;
        }
        *cx.count += 1;
        // An output's place is where it is first set.
        let o = match cx.outputs.iter().position(|&o| o == at) {
            Some(o) => o,
            None => {
                cx.outputs.push(at);
                cx.keys.push(self.env.derive_key(cx.bound, *record)?);
                cx.outputs.len() - 1
            }
        };
        Some((o, value.clone()))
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

/// Where an arm finds the row's records it keeps.
struct Keep<'k> {
    row: Reg,
    tuple: bool,
    /// Each output's index among the row's records.
    outputs: &'k [usize],
}

/// Adds `sets` to `set`, none of them there already.
fn merge(set: &mut Vec<usize>, sets: Vec<usize>) -> Option<()> {
    for o in sets {
        if set.contains(&o) {
            return None;
        }
        set.push(o);
    }
    Some(())
}

/// Whether `node` holds a `continue`, `break` or `return`.
fn jumps(node: &SyntaxNode) -> bool {
    node.descendants().iter().any(|n| {
        matches!(
            n.kind(),
            SyntaxKind::ContinueStmt | SyntaxKind::BreakStmt | SyntaxKind::ReturnStmt
        )
    })
}

/// Whether the `if` `node` has no `else` and its block ends in `continue`.
fn continues(node: &SyntaxNode) -> bool {
    let blocks: Vec<_> = node
        .children()
        .into_iter()
        .filter(|c| {
            matches!(
                c.kind(),
                SyntaxKind::Block | SyntaxKind::IfStmt | SyntaxKind::IfExpr
            )
        })
        .collect();
    match &blocks[..] {
        [block] if block.kind() == SyntaxKind::Block => block
            .children()
            .last()
            .is_some_and(|s| s.kind() == SyntaxKind::ContinueStmt),
        _ => false,
    }
}

/// What a row loop's `set`s are checked against and gather.
struct Sets<'c> {
    rows: &'c [SymbolId],
    id_slot: LocalSlot,
    bound: &'c str,
    /// The handle's `set` method.
    set: &'c str,
    /// The records set, in the order first set, as indices into `rows`.
    outputs: &'c mut Vec<usize>,
    keys: &'c mut Vec<usize>,
    /// How many `set`s there are.
    count: &'c mut usize,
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
