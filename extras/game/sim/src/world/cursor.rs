//! The walk a `for (id, row) in query` loop takes when no column kernel
//! runs its body: each turn reads only the fields the body names, straight
//! from the columns, into one aggregate the cursor reuses, and sees every
//! row as it was when the loop began, whatever the body writes meanwhile.
//! A part of the row the body uses whole is read whole.

use alloc::vec::Vec;
use core::cell::RefCell;
use core::marker::PhantomData;

use viso_behavior::native::{
    Applied, NativeError, NativeFunction, NativeObject, NativeValue, Obj, TypeArg,
};
use viso_behavior::{Agg, Value};

use super::query::GameQuery;
use super::records::read_field;
use super::{EntityId, world_view};
use crate::storage::{FieldKind, Stamp, Store, TableId};

/// The lane of a code naming a part whole.
const WHOLE: usize = 0xff;

/// A cursor over the rows of a query.
pub struct GameCursor {
    query: Obj<GameQuery>,
    /// What each value after the row's entity is: the part, the field's
    /// offset and kind in it, and the lane, `0` for the whole field and
    /// [`WHOLE`] for the whole part.
    reads: Vec<(usize, usize, FieldKind, usize)>,
    /// The aggregate `next` fills: whether it is on a row, the row's
    /// entity, then the values `reads` names.
    row: RefCell<Option<Agg>>,
    /// Always `Some` until dropped, which hands it back to the world.
    walk: RefCell<Option<Walk>>,
}

impl NativeObject for GameCursor {
    const PATH: &'static str = "viso::game::QueryCursor";
}

/// Where a cursor is, with the buffers a world keeps for the next one.
pub(super) struct Walk {
    /// The tables as the loop began: every page the cursor reads, held.
    rows: Store,
    /// The tables the query yields and where their rows are new from.
    tables: Vec<(TableId, Option<Stamp>)>,
    /// The table (an index into `tables`), page and row the cursor is on.
    t: usize,
    p: usize,
    r: usize,
    /// Whether it is on a row.
    on: bool,
    /// Whether `bases` are page `p`'s.
    paged: bool,
    /// Whether it walked every row.
    done: bool,
    /// For each record of the row, where page `p` of its column starts
    /// (null when the table holds no column for it) and its size.
    bases: Vec<(*const u8, usize)>,
}

impl Walk {
    fn new() -> Walk {
        Walk {
            rows: Store::new(),
            tables: Vec::new(),
            t: 0,
            p: 0,
            r: 0,
            on: false,
            paged: false,
            done: false,
            bases: Vec::new(),
        }
    }
}

impl GameCursor {
    /// A cursor before the first row `query` yields now, reading the
    /// values `codes` name ([`NativeType::cursored_by`]
    /// (viso_behavior::native::NativeType::cursored_by)).
    fn open(query: &Obj<GameQuery>, codes: &[i64]) -> Result<GameCursor, NativeError> {
        let mut reads = Vec::with_capacity(codes.len());
        for &code in codes {
            let k = (code & 0xff) as usize;
            let f = ((code >> 8) & 0xffff) as usize;
            let lane = ((code >> 24) & 0xff) as usize;
            let Some((_, layout)) = query.reads.get(k) else {
                return Err(NativeError::new("the row has no such part"));
            };
            if lane == WHOLE {
                reads.push((k, 0, FieldKind::Bool, WHOLE));
                continue;
            }
            let Some(field) = layout.layout.fields.get(f) else {
                return Err(NativeError::new("the record has no such field"));
            };
            let lanes = match field.kind {
                FieldKind::Vec2 | FieldKind::Vec3 | FieldKind::Vec4 | FieldKind::Quat => {
                    field.kind.size() as usize / 4
                }
                _ => 0,
            };
            if lane > lanes {
                return Err(NativeError::new("the field has no such lane"));
            }
            reads.push((k, field.offset as usize, field.kind, lane));
        }
        if query.changed {
            query.track();
        }
        let world = &query.world;
        let mut walk = world
            .cursor_walks
            .borrow_mut()
            .pop()
            .unwrap_or_else(Walk::new);
        {
            let store = world.store.borrow();
            store.rows_into(&mut walk.rows);
            walk.tables.clear();
            query.each_table(&store, |t, since| walk.tables.push((t, since)));
        }
        walk.t = 0;
        walk.p = 0;
        walk.r = 0;
        walk.on = false;
        walk.paged = false;
        walk.done = false;
        walk.bases.clear();
        walk.bases.resize(query.reads.len(), (core::ptr::null(), 0));
        Ok(GameCursor {
            query: query.clone(),
            reads,
            row: RefCell::new(None),
            walk: RefCell::new(Some(walk)),
        })
    }

    /// Moves to the next row the query keeps, returning its entity.
    fn step(&self) -> Option<EntityId> {
        let mut walk = self.walk.borrow_mut();
        let w = walk.as_mut().expect("a live cursor");
        if w.done {
            return None;
        }
        if w.on {
            w.r += 1;
            w.on = false;
        }
        let q = &*self.query;
        loop {
            let Some(&(t, since)) = w.tables.get(w.t) else {
                w.done = true;
                w.rows.release_rows();
                return None;
            };
            let table = w.rows.table(t);
            if w.p >= table.pages() {
                w.t += 1;
                w.p = 0;
                w.r = 0;
                w.paged = false;
                continue;
            }
            if !w.paged {
                if !q.keeps_page(&w.rows, t, w.p) {
                    w.p += 1;
                    continue;
                }
                let raw = &w.rows.tables[t.0 as usize];
                for ((c, layout), base) in q.reads.iter().zip(&mut w.bases) {
                    *base = match raw.meta.column(*c) {
                        Some(column) => (
                            raw.column_page(column, w.p).ptr(),
                            layout.layout.size as usize,
                        ),
                        None => (core::ptr::null(), 0),
                    };
                }
                w.paged = true;
            }
            if w.r >= table.page_len(w.p) {
                w.p += 1;
                w.r = 0;
                w.paged = false;
                continue;
            }
            if q.keeps(&w.rows, t, w.p, w.r, since) {
                w.on = true;
                return Some(table.entities(w.p)[w.r]);
            }
            w.r += 1;
        }
    }

    /// Moves to the next row and returns the aggregate of it: filled in
    /// place when nothing else holds the one returned before.
    fn next(&self) -> Result<Value, NativeError> {
        let id = self.step();
        let mut row = self.row.borrow_mut();
        let row = match &mut *row {
            Some(agg) if !agg.is_shared() => agg,
            slot => slot.insert(Agg::of(0, (0..self.reads.len() + 2).map(|_| Value::Int(0)))),
        };
        let fields = &mut Agg::make_mut(row).fields;
        fields[0] = Value::bool(id.is_some());
        let Some(id) = id else {
            return Ok(Value::Agg(row.clone()));
        };
        fields[1] = id.into_value();
        let walk = self.walk.borrow();
        let w = walk.as_ref().expect("a live cursor");
        for (&(k, offset, kind, lane), out) in self.reads.iter().zip(&mut fields[2..]) {
            let (base, size) = w.bases[k];
            if base.is_null() {
                *out = Value::Nil;
                continue;
            }
            // SAFETY: row `r` of the page `base` starts is a written record
            // of `size` bytes; the walk's tables hold the page while it
            // lives, and the slice lives no longer than the borrow of it.
            let record = unsafe { core::slice::from_raw_parts(base.add(w.r * size), size) };
            *out = match lane {
                WHOLE => self.query.reads[k].1.read(record),
                0 => read_field(kind, &record[offset..]),
                l => {
                    let at = offset + (l - 1) * 4;
                    let lane = record[at..at + 4].try_into().expect("4 bytes");
                    Value::Float(f64::from(f32::from_ne_bytes(lane)))
                }
            };
        }
        Ok(Value::Agg(row.clone()))
    }
}

impl Drop for GameCursor {
    fn drop(&mut self) {
        if let Some(mut walk) = self.walk.get_mut().take() {
            walk.rows.release_rows();
            self.query.world.cursor_walks.borrow_mut().push(walk);
        }
    }
}

/// `query.cursor(codes)`, which only a lowered `for` loop calls.
pub(super) const CURSOR: NativeFunction = world_view(
    viso_behavior::native!(fn "cursor" |_cx, this: Obj<GameQuery>, codes: Vec<i64>| -> Applied<GameCursor, TypeArg<0>> {
        Ok(Applied(Obj::new(GameCursor::open(&this, &codes)?), PhantomData))
    })
    .internal(),
);

/// A cursor's methods, which only a lowered `for` loop calls.
pub(crate) static CURSOR_METHODS: [NativeFunction; 1] = [world_view(
    viso_behavior::native!(fn "next" |_cx, this: Obj<GameCursor>| -> TypeArg<0> {
        this.next().map(TypeArg)
    })
    .internal(),
)];
