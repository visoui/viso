//! A `for (id, parts) in handle` loop no column kernel runs, over a handle
//! that walks its rows with a cursor ([`NativeType::cursored_by`]): each
//! turn moves the cursor, and a field the body reads of a part, or a lane
//! of a vector field, is read from the cursor rather than from a row built
//! for it. A part the body uses whole is read whole once a turn. A `set`
//! of a record of the row, when the handle's row loop names it, writes
//! through the cursor: a record built in the call is handed over field by
//! field, never made.
//!
//! [`NativeType::cursored_by`]: viso_behavior::native::NativeType::cursored_by

use viso_behavior::native::{NativeEntry, SchemaTy};

use super::super::ir::{Const, Inst, Reg};
use super::{Lower, Lowerer, assigns};
use crate::ast::{AstNode, CallExpr, Expr, FieldExpr};
use crate::hir::Ty;
use crate::hir::infer::NativeCall;
use crate::hir::infer::body::{child_of, emit_args};
use crate::hir::infer::first_child_expr;
use crate::hir::infer::pattern::name_token;
use crate::resolve::{LocalSlot, Resolution, SymbolId};
use crate::syntax::{SyntaxKind, SyntaxNode};

/// The lane of a code naming a part whole.
const WHOLE: i128 = 0xff;

/// A part of the row a cursor loop's body reads field by field.
#[derive(Debug, Clone, Copy)]
pub(super) struct CursorPart {
    /// The register holding the row's aggregate.
    row: Reg,
    /// The part's index in the row.
    part: u8,
    /// The part's record.
    record: SymbolId,
}

/// A cursor loop whose rows a `set` may write through its cursor.
#[derive(Debug, Clone)]
pub(super) struct CursorSet {
    /// The register holding the cursor.
    cursor: Reg,
    /// The row's records.
    rows: Vec<SymbolId>,
    /// The handle's `set` the cursor stands in for.
    set: &'static str,
    /// The cursor type, whose internal methods `set` and `put{n}` write.
    methods: &'static str,
    /// The place the loop's handle was called on (`frame.world`), as its
    /// local and field names, and the register it was read into before the
    /// loop: a `set` on the same place takes it rather than reading it again
    /// each row.
    world: Option<(LocalSlot, Vec<String>, Reg)>,
}

/// The most fields a record handed to a cursor's `put` field by field has.
const PUT_FIELDS: usize = 8;

/// What a cursor loop binds.
struct CursorPlan<'n> {
    open: &'n NativeEntry,
    next: &'n NativeEntry,
    /// The row's records.
    rows: Vec<SymbolId>,
    /// The handle's `set` and the cursor type, when a `set` writes through
    /// the cursor.
    sets: Option<(&'static str, &'static str)>,
    /// The id's local, unless the pattern drops it.
    id: Option<LocalSlot>,
    /// Each named part: its local, its index and its record.
    parts: Vec<(LocalSlot, u8, SymbolId)>,
}

impl<'a> Lowerer<'_, 'a> {
    /// Lowers the `for` statement `stmt` over the handle `iterable` of type
    /// `ty` as a walk of the handle's cursor when the handle has one and the
    /// pattern names the id and the row's records, returning whether it
    /// did. When it does not, nothing is emitted.
    pub(super) fn cursor_loop(
        &mut self,
        stmt: &SyntaxNode,
        iterable: &Expr,
        pattern: &SyntaxNode,
        ty: &Ty,
    ) -> Lower<bool> {
        let Some(plan) = self.cursor_plan(stmt, pattern, ty) else {
            return Ok(false);
        };
        let Some(block) = child_of(stmt, SyntaxKind::Block) else {
            return Ok(false);
        };
        let row = self.reg();
        // The values the row holds after whether it is on one and its
        // entity: each part used whole, then each field read.
        let mut codes = Vec::new();
        let mut whole = Vec::new();
        for &(slot, part, record) in &plan.parts {
            if self.used_whole(&block, slot) {
                whole.push((slot, codes.len()));
                codes.push(i128::from(part) | WHOLE << 24);
            } else {
                self.frame()
                    .cursor_parts
                    .insert(slot, CursorPart { row, part, record });
            }
        }
        let reads: Vec<SyntaxNode> = block
            .descendants()
            .into_iter()
            .filter(|n| n.kind() == SyntaxKind::FieldExpr && !in_closure(n, &block))
            .collect();
        for node in &reads {
            let Some((_, code)) = self.cursor_code(node) else {
                continue;
            };
            // A lane read takes the field read it is over.
            let taken = node
                .parent()
                .filter(|p| p.kind() == SyntaxKind::FieldExpr)
                .is_some_and(|p| self.cursor_code(&p).is_some());
            if !taken && !codes.contains(&code) {
                codes.push(code);
            }
        }
        for (i, code) in codes.iter().enumerate() {
            self.frame().cursor_reads.insert((row, *code), i as u32 + 2);
        }
        let handle = self.expr(iterable)?;
        let items = codes
            .iter()
            .map(|c| self.constant(Const::Int(*c)))
            .collect();
        let list = self.reg();
        self.emit(Inst::List { dst: list, items });
        let cursor = self.reg();
        let open = self.b.native(plan.open);
        self.emit(Inst::Native {
            dst: cursor,
            import: open,
            args: vec![handle, list],
        });
        // The place a `set` names the world by, read once before the loop
        // when nothing in it assigns the place's local.
        let mut world = None;
        if plan.sets.is_some()
            && let Some((slot, path, place)) = self.handle_place(iterable)
            && !self.assigned_in(&block, slot)
        {
            world = Some((slot, path, self.expr(&place)?));
        }
        let next = self.b.native(plan.next);
        let top = self.here();
        // Nothing else holds the row the cursor fills in place.
        self.emit(Inst::Const {
            dst: row,
            value: Const::Unit,
        });
        self.emit(Inst::Native {
            dst: row,
            import: next,
            args: vec![cursor],
        });
        let more = self.reg();
        self.emit(Inst::Field {
            dst: more,
            src: row,
            index: 0,
        });
        let exit = self.jump_if(more, false);
        if let Some(slot) = plan.id {
            let dst = self.reg();
            self.emit(Inst::Field {
                dst,
                src: row,
                index: 1,
            });
            self.bind(slot, dst, true);
        }
        for &(slot, at) in &whole {
            let dst = self.reg();
            self.emit(Inst::Field {
                dst,
                src: row,
                index: at as u32 + 2,
            });
            self.bind(slot, dst, true);
        }
        if let Some((set, methods)) = plan.sets {
            self.frame().cursor_sets.push(CursorSet {
                cursor,
                rows: plan.rows.clone(),
                set,
                methods,
                world,
            });
        }
        let body = self.loop_body(stmt);
        if plan.sets.is_some() {
            self.frame().cursor_sets.pop();
        }
        for (slot, ..) in &plan.parts {
            self.frame().cursor_parts.remove(slot);
        }
        for code in &codes {
            self.frame().cursor_reads.remove(&(row, *code));
        }
        let cx = body?;
        self.emit(Inst::Jump { target: top });
        self.close_loop(cx, top, &[exit]);
        Ok(true)
    }

    /// The call `call` of `native` lowered as a write through a cursor,
    /// when it is the `set` a cursor loop stands in for, of a record of the
    /// loop's row: `cursor.put{n}(key, world, id, part, fields..)` for a
    /// record literal of at most eight fields, `cursor.set(key, world, id,
    /// part, record)` otherwise. The cursor writes the row it is on when
    /// the id is its entity, and as the `set` would otherwise.
    pub(super) fn cursor_set(&mut self, call: &CallExpr, native: NativeCall) -> Lower<Option<Reg>> {
        if self.frame().cursor_sets.is_empty() || !native.receiver {
            return Ok(None);
        }
        let Some(natives) = self.env.natives() else {
            return Ok(None);
        };
        let Some(entry) = natives.function_by_id(native.id) else {
            return Ok(None);
        };
        let args = emit_args(call.syntax());
        let [(None, target), (None, value)] = &args[..] else {
            return Ok(None);
        };
        let Some(Ty::Named(record, targs)) = self.cx.type_of(value) else {
            return Ok(None);
        };
        if !targs.is_empty() {
            return Ok(None);
        }
        let record = *record;
        let found = self.frame().cursor_sets.iter().rev().find_map(|s| {
            if *s.set != *entry.path {
                return None;
            }
            let part = s.rows.iter().position(|&r| r == record)?;
            Some((s.cursor, part, s.methods, s.world.clone()))
        });
        let Some((cursor, part, methods, hoisted)) = found else {
            return Ok(None);
        };
        let Some(set) = natives.internal_function(&format!("{methods}::set")) else {
            return Ok(None);
        };
        let Some(receiver) = call
            .callee()
            .and_then(|c| FieldExpr::cast(c.syntax().clone()))
            .and_then(|f| f.receiver())
        else {
            return Ok(None);
        };
        let key = self
            .cx
            .type_keys_at(call.syntax().text_range())
            .and_then(|keys| keys.first().copied())
            .filter(|&k| k >= 0);
        let Some(key) = key else {
            return Ok(None);
        };
        // Evaluated as the call would: the receiver, the id, the record.
        let later = [target.syntax(), value.syntax()];
        let read = hoisted.filter(|(slot, path, _)| {
            self.place_of(&receiver)
                .is_some_and(|(s, p)| s == *slot && p == *path)
        });
        let world = match read {
            Some((.., reg)) => reg,
            None => {
                let mut world = self.expr(&receiver)?;
                if self.is_local(world) && later.iter().any(|n| assigns(n)) {
                    world = self.copy(world);
                }
                world
            }
        };
        let mut id = self.expr(target)?;
        if self.is_local(id) && assigns(value.syntax()) {
            id = self.copy(id);
        }
        let literal = value.syntax().kind() == SyntaxKind::RecordExpr;
        let (import, fields) = if literal {
            let (tag, fields) = self.record_fields(value.syntax())?;
            let put = (fields.len() <= PUT_FIELDS)
                .then(|| natives.internal_function(&format!("{methods}::put{}", fields.len())))
                .flatten();
            match put {
                Some(put) => (put, fields),
                None => {
                    let dst = self.reg();
                    self.emit(Inst::Make { dst, tag, fields });
                    (set, vec![dst])
                }
            }
        } else {
            (set, vec![self.expr(value)?])
        };
        let key = self.constant(Const::Int(i128::from(key)));
        let part = self.constant(Const::Int(part as i128));
        let mut operands = vec![cursor, key, world, id, part];
        operands.extend(fields);
        let import = self.b.native(import);
        let dst = self.reg();
        self.emit(Inst::Native {
            dst,
            import,
            args: operands,
        });
        Ok(Some(dst))
    }

    /// A local or a chain of fields on one: the local and the fields' names.
    fn place_of(&self, e: &Expr) -> Option<(LocalSlot, Vec<String>)> {
        match e.syntax().kind() {
            SyntaxKind::PathExpr => Some((self.local_of(e)?, Vec::new())),
            SyntaxKind::FieldExpr => {
                let f = FieldExpr::cast(e.syntax().clone())?;
                let (slot, mut path) = self.place_of(&f.receiver()?)?;
                path.push(f.field()?.text().to_string());
                Some((slot, path))
            }
            _ => None,
        }
    }

    /// The place the method chain `iterable` starts from: `frame.world` of
    /// `frame.world.query::<P>().with::<C>()`.
    fn handle_place(&self, iterable: &Expr) -> Option<(LocalSlot, Vec<String>, Expr)> {
        let mut e = iterable.clone();
        let mut calls = 0;
        while let Some(call) = CallExpr::cast(e.syntax().clone()) {
            e = FieldExpr::cast(call.callee()?.syntax().clone())?.receiver()?;
            calls += 1;
        }
        if calls == 0 {
            return None;
        }
        let (slot, path) = self.place_of(&e)?;
        Some((slot, path, e))
    }

    /// Whether something in `block` may assign the local `slot`: an
    /// assignment whose target is not known to be of another local.
    fn assigned_in(&self, block: &SyntaxNode, slot: LocalSlot) -> bool {
        block
            .descendants()
            .iter()
            .filter(|n| n.kind() == SyntaxKind::AssignStmt)
            .any(|n| {
                // The target's root: the name under its fields and indices.
                let mut target = first_child_expr(n);
                while let Some(e) = &target {
                    if e.syntax().kind() == SyntaxKind::PathExpr {
                        break;
                    }
                    target = e.syntax().children().into_iter().find_map(Expr::cast);
                }
                target
                    .and_then(|e| self.local_of(&e))
                    .is_none_or(|s| s == slot)
            })
    }

    /// The field read `node` taken from a cursor loop's row, when it reads
    /// a field of a part the loop reads field by field, or a lane of a
    /// vector field of one.
    pub(super) fn cursor_field(&mut self, node: &SyntaxNode) -> Option<Reg> {
        if self.frame().cursor_parts.is_empty() {
            return None;
        }
        let (row, code) = self.cursor_code(node)?;
        let index = *self.frame().cursor_reads.get(&(row, code))?;
        let dst = self.reg();
        self.emit(Inst::Field {
            dst,
            src: row,
            index,
        });
        Some(dst)
    }

    /// The row and code ([`NativeType::cursored_by`]
    /// (viso_behavior::native::NativeType::cursored_by)) of the field read
    /// `node`, when it is one a cursor loop's row may hold.
    fn cursor_code(&mut self, node: &SyntaxNode) -> Option<(Reg, i128)> {
        let field = FieldExpr::cast(node.clone())?;
        if is_callee(node) || self.cx.native_call(node.text_range()).is_some() {
            return None;
        }
        let recv = field.receiver()?;
        let name = field.field()?.text();
        let name = name.trim_start_matches("r#");
        if let Some(part) = self.cursor_part(&recv) {
            let index = self
                .field_index(&Ty::Named(part.record, Vec::new()), name)
                .ok()?;
            return Some((part.row, i128::from(part.part) | i128::from(index) << 8));
        }
        let inner = FieldExpr::cast(recv.syntax().clone())?;
        let part = self.cursor_part(&inner.receiver()?)?;
        if self.cx.native_call(inner.syntax().text_range()).is_some() {
            return None;
        }
        let vector = self.ty(&recv).ok()?;
        if !self.is_lanes(&vector) {
            return None;
        }
        let inner_name = inner.field()?.text();
        let record = Ty::Named(part.record, Vec::new());
        let index = self
            .field_index(&record, inner_name.trim_start_matches("r#"))
            .ok()?;
        let lane = self.field_index(&vector, name).ok()?;
        Some((
            part.row,
            i128::from(part.part) | i128::from(index) << 8 | i128::from(lane + 1) << 24,
        ))
    }

    /// The cursor part `e` names, if it is one.
    fn cursor_part(&mut self, e: &Expr) -> Option<CursorPart> {
        let slot = self.local_of(e)?;
        self.frame().cursor_parts.get(&slot).copied()
    }

    /// Whether `ty` is a native value type of `F32` lanes: a vector a
    /// component field stores lane by lane.
    fn is_lanes(&self, ty: &Ty) -> bool {
        let Ty::Native(id, _) = ty else {
            return false;
        };
        self.env
            .natives()
            .and_then(|n| n.ty_by_id(*id))
            .is_some_and(|t| {
                t.ty.value
                    && !t.ty.fields.is_empty()
                    && t.ty.fields.iter().all(|f| matches!(f.ty, SchemaTy::F32))
            })
    }

    /// The cursor loop `stmt` is when its handle walks a cursor and its
    /// pattern is `(id, parts)`: `id` a name or `_`, `parts` a name (or `_`)
    /// for a row of one record, a tuple of them for a tuple of records.
    fn cursor_plan(
        &self,
        stmt: &SyntaxNode,
        pattern: &SyntaxNode,
        ty: &Ty,
    ) -> Option<CursorPlan<'a>> {
        let Ty::Native(id, targs) = ty else {
            return None;
        };
        let natives = self.env.natives()?;
        let handle = natives.ty_by_id(*id)?;
        let method = handle.ty.cursor?;
        let open = natives.internal_function(&format!("{}::{method}", handle.path))?;
        let SchemaTy::Applied(cursor, _) = open.function.ret else {
            return None;
        };
        let next = natives.internal_function(&format!("{cursor}::next"))?;
        let (rows, tuple) = self.records(targs.first()?)?;
        let sets = handle
            .ty
            .row_loop
            .filter(|_| {
                natives
                    .internal_function(&format!("{cursor}::set"))
                    .is_some()
            })
            .map(|looped| (looped.set, cursor));
        let pair = super::rows::unwrap(pattern);
        if pair.kind() != SyntaxKind::TuplePattern {
            return None;
        }
        let [id_pattern, parts] = &pair.children()[..] else {
            return None;
        };
        let id = match self.binding(id_pattern)? {
            Binding::Slot(slot) => Some(slot),
            Binding::Dropped => None,
        };
        let parts = super::rows::unwrap(parts);
        let names: Vec<SyntaxNode> = match (tuple, parts.kind()) {
            (true, SyntaxKind::TuplePattern) => parts.children(),
            (false, SyntaxKind::IdentPattern | SyntaxKind::WildcardPattern) => vec![parts],
            _ => return None,
        };
        if names.len() != rows.len() || child_of(stmt, SyntaxKind::Block).is_none() {
            return None;
        }
        let mut bound = Vec::new();
        for (k, (name, &record)) in names.iter().zip(&rows).enumerate() {
            if let Binding::Slot(slot) = self.binding(name)? {
                bound.push((slot, u8::try_from(k).ok()?, record));
            }
        }
        Some(CursorPlan {
            open,
            next,
            rows,
            sets,
            id,
            parts: bound,
        })
    }

    /// What the name or wildcard pattern `pattern` binds.
    fn binding(&self, pattern: &SyntaxNode) -> Option<Binding> {
        let pattern = super::rows::unwrap(pattern);
        match pattern.kind() {
            SyntaxKind::WildcardPattern => Some(Binding::Dropped),
            SyntaxKind::IdentPattern => {
                match self.cx.resolution_at(name_token(&pattern)?.text_range())? {
                    Resolution::Local(slot) => Some(Binding::Slot(slot)),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Whether `block` uses the part `slot` other than reading a field of
    /// it outside a closure: a part used whole is read whole.
    fn used_whole(&self, block: &SyntaxNode, slot: LocalSlot) -> bool {
        block
            .descendants()
            .iter()
            .filter(|n| n.kind() == SyntaxKind::PathExpr)
            .filter(|n| Expr::cast((*n).clone()).is_some_and(|e| self.local_of(&e) == Some(slot)))
            .any(|n| !read_by_field(n, block))
    }
}

/// Whether `node` is the callee of a call: a method's, which reads its
/// receiver whole.
fn is_callee(node: &SyntaxNode) -> bool {
    node.parent()
        .and_then(CallExpr::cast)
        .and_then(|call| call.callee())
        .is_some_and(|c| c.syntax() == node)
}

/// Whether `node`, in `block`, sits inside a closure there.
fn in_closure(node: &SyntaxNode, block: &SyntaxNode) -> bool {
    let mut at = node.clone();
    while let Some(up) = at.parent() {
        if up == *block {
            return false;
        }
        if up.kind() == SyntaxKind::ClosureExpr {
            return true;
        }
        at = up;
    }
    false
}

/// What a pattern of a cursor loop binds.
enum Binding {
    Slot(LocalSlot),
    Dropped,
}

/// Whether the path expression `path` in `block` is the receiver of a
/// field read, outside any closure, assignment target or method call.
fn read_by_field(path: &SyntaxNode, block: &SyntaxNode) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    let Some(field) = FieldExpr::cast(parent.clone()) else {
        return false;
    };
    if field.receiver().is_none_or(|r| r.syntax() != path) || is_callee(&parent) {
        return false;
    }
    // The place an assignment writes.
    let mut place = parent;
    while let Some(up) = place.parent()
        && matches!(up.kind(), SyntaxKind::FieldExpr | SyntaxKind::IndexExpr)
    {
        place = up;
    }
    if let Some(up) = place.parent()
        && up.kind() == SyntaxKind::AssignStmt
        && up
            .children()
            .into_iter()
            .next()
            .is_some_and(|first| first == place)
    {
        return false;
    }
    !in_closure(&place, block)
}
