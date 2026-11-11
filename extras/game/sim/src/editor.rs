//! The in-game editor's model: what it reads of the World and writes back
//! while the game is paused. An entity's components by field, live; a ray
//! through the view that picks the body under the pointer; the move, turn
//! and scale gizmos' handles and drags, snapped; and the counters a
//! profiler panel shows; the placing tools, the palette of the Kit's
//! prefabs, and where a press meets the ground. The view draws and drives
//! it; the scene's source takes its edits ([`scene_edit`](crate::scene_edit)).

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub use viso_math::Ray;
use viso_math::{Quat, Vec3};

use crate::kit::{CameraView, Prefab};
use crate::storage::registry::EnumNames;
use crate::storage::{FieldKind, Layout};
use crate::world::BodyKind;
use crate::{EntityId, Extracted, GameCounters, GameWorld, StaticCellKey, Transform};
#[cfg(not(feature = "std"))]
use viso_behavior::FloatMath as _;

/// A field's value as the inspector shows and edits it.
#[derive(Debug, Clone, PartialEq)]
pub enum FieldValue {
    Bool(bool),
    Int(i64),
    Float(f64),
    Entity(EntityId),
    /// Two to four lanes: a `Vec2`, `Vec3`, `Vec4` or `Quat`.
    Lanes(Vec<f32>),
    /// A unit enum's variant: its index and, when the records name them,
    /// its name.
    Enum(u16, Option<Box<str>>),
    Asset(u64),
}

/// A field of a component as the inspector shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldView {
    pub name: Box<str>,
    pub kind: FieldKind,
    pub value: FieldValue,
}

/// One of an entity's components, field by field.
#[derive(Debug, Clone, PartialEq)]
pub struct ComponentView {
    pub name: Box<str>,
    pub fields: Vec<FieldView>,
}

/// Why an edit was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    /// The entity is not alive.
    Dead(EntityId),
    /// It has no component of that name.
    NoComponent(Box<str>),
    /// The component has no field of that name.
    NoField(Box<str>),
    /// The value is not of the field's kind.
    Mismatch { field: Box<str>, kind: FieldKind },
    /// The World is in a tick: an edit waits until it ends.
    InTick,
}

impl core::fmt::Display for EditError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            EditError::Dead(id) => write!(f, "entity {id} is not alive"),
            EditError::NoComponent(c) => write!(f, "the entity has no `{c}`"),
            EditError::NoField(name) => write!(f, "no field `{name}`"),
            EditError::Mismatch { field, kind } => {
                write!(f, "`{field}` holds a {kind:?}")
            }
            EditError::InTick => f.write_str("the World is in a tick"),
        }
    }
}

/// The bytes of field kind `kind` read as a value, `names` the variants of
/// an enum field.
fn read(kind: FieldKind, at: &[u8], names: Option<&[Box<str>]>) -> FieldValue {
    let u32_at = |i: usize| u32::from_ne_bytes(at[i * 4..i * 4 + 4].try_into().expect("4 bytes"));
    let u64_at = || u64::from_ne_bytes(at[..8].try_into().expect("8 bytes"));
    match kind {
        FieldKind::Bool => FieldValue::Bool(at[0] != 0),
        FieldKind::I32 => FieldValue::Int(i64::from(u32_at(0) as i32)),
        FieldKind::U32 => FieldValue::Int(i64::from(u32_at(0))),
        FieldKind::I64 => FieldValue::Int(u64_at() as i64),
        FieldKind::U64 => FieldValue::Int(u64_at() as i64),
        FieldKind::F32 => FieldValue::Float(f64::from(f32::from_bits(u32_at(0)))),
        FieldKind::F64 => FieldValue::Float(f64::from_bits(u64_at())),
        FieldKind::Entity => FieldValue::Entity(EntityId::new(u32_at(0), u32_at(1))),
        FieldKind::Vec2 | FieldKind::Vec3 | FieldKind::Vec4 | FieldKind::Quat => {
            let n = kind.size() as usize / 4;
            FieldValue::Lanes((0..n).map(|i| f32::from_bits(u32_at(i))).collect())
        }
        FieldKind::Enum => {
            let i = u16::from_ne_bytes([at[0], at[1]]);
            let name = names.and_then(|n| n.get(usize::from(i))).cloned();
            FieldValue::Enum(i, name)
        }
        FieldKind::Asset => FieldValue::Asset(u64_at()),
    }
}

/// `value` written over the bytes of a field of kind `kind`; `None` when it
/// is not of the kind. An enum takes its index or a variant `names` holds.
fn write(
    kind: FieldKind,
    value: &FieldValue,
    out: &mut [u8],
    names: Option<&[Box<str>]>,
) -> Option<()> {
    let int = match value {
        FieldValue::Int(i) => Some(*i),
        FieldValue::Bool(b) => Some(i64::from(*b)),
        _ => None,
    };
    let float = match value {
        FieldValue::Float(x) => Some(*x),
        FieldValue::Int(i) => Some(*i as f64),
        _ => None,
    };
    match kind {
        FieldKind::Bool => match value {
            FieldValue::Bool(b) => out[0] = u8::from(*b),
            _ => out[0] = u8::from(int? != 0),
        },
        FieldKind::I32 => out.copy_from_slice(&i32::try_from(int?).ok()?.to_ne_bytes()),
        FieldKind::U32 => out.copy_from_slice(&u32::try_from(int?).ok()?.to_ne_bytes()),
        FieldKind::I64 => out.copy_from_slice(&int?.to_ne_bytes()),
        FieldKind::U64 => out.copy_from_slice(&u64::try_from(int?).ok()?.to_ne_bytes()),
        FieldKind::F32 => out.copy_from_slice(&(float? as f32).to_ne_bytes()),
        FieldKind::F64 => out.copy_from_slice(&float?.to_ne_bytes()),
        FieldKind::Entity => {
            let FieldValue::Entity(id) = value else {
                return None;
            };
            out[..4].copy_from_slice(&id.index().to_ne_bytes());
            out[4..].copy_from_slice(&id.generation().to_ne_bytes());
        }
        FieldKind::Vec2 | FieldKind::Vec3 | FieldKind::Vec4 | FieldKind::Quat => {
            let FieldValue::Lanes(lanes) = value else {
                return None;
            };
            if lanes.len() * 4 != out.len() || lanes.iter().any(|l| !l.is_finite()) {
                return None;
            }
            for (at, l) in out.as_chunks_mut::<4>().0.iter_mut().zip(lanes) {
                *at = l.to_ne_bytes();
            }
        }
        FieldKind::Enum => {
            let i = match value {
                FieldValue::Enum(i, None) => *i,
                FieldValue::Enum(_, Some(name)) => names?.iter().position(|n| n == name)? as u16,
                FieldValue::Int(i) => u16::try_from(*i).ok()?,
                _ => return None,
            };
            if names.is_some_and(|n| usize::from(i) >= n.len()) {
                return None;
            }
            out.copy_from_slice(&i.to_ne_bytes());
        }
        FieldKind::Asset => {
            let FieldValue::Asset(a) = value else {
                return None;
            };
            out.copy_from_slice(&a.to_ne_bytes());
        }
    }
    Some(())
}

/// The variant names of field `field` of `layout`, from the store's enum
/// names of its component.
fn variants<'a>(names: Option<&'a EnumNames>, field: &str) -> Option<&'a [Box<str>]> {
    names?
        .iter()
        .find(|(f, _)| &**f == field)
        .map(|(_, v)| &**v)
}

impl GameWorld {
    /// `id`'s components in the order they were registered, each field's
    /// value as the World holds it now; `None` if `id` is not alive.
    pub fn inspect(&self, id: EntityId) -> Option<Vec<ComponentView>> {
        if !self.is_alive(id) {
            return None;
        }
        let store = self.store();
        let mut out = Vec::new();
        let mut bytes = Vec::new();
        for (c, layout) in store.layouts().iter().enumerate() {
            let c = crate::storage::ComponentId(c as u32);
            if !store.has_component(id, c) {
                continue;
            }
            bytes.clear();
            bytes.resize(layout.size as usize, 0);
            if !store.read_record(id, c, &mut bytes) {
                continue;
            }
            let names = store.enum_names(c);
            out.push(ComponentView {
                name: layout.name.clone(),
                fields: fields_of(layout, &bytes, names),
            });
        }
        Some(out)
    }

    /// Sets field `field` of `id`'s component `component` (its full or its
    /// short name) to `value`, between ticks, as a write the next tick
    /// sees changed.
    pub fn edit(
        &self,
        id: EntityId,
        component: &str,
        field: &str,
        value: &FieldValue,
    ) -> Result<(), EditError> {
        if self.in_hook() {
            return Err(EditError::InTick);
        }
        if !self.is_alive(id) {
            return Err(EditError::Dead(id));
        }
        let mut store = self.store_mut();
        let c = component_of(&store, id, component)
            .ok_or_else(|| EditError::NoComponent(component.into()))?;
        let layout = store.layout(c).clone();
        let f = layout
            .fields
            .iter()
            .find(|f| &*f.name == field)
            .ok_or_else(|| EditError::NoField(field.into()))?;
        let mut bytes = alloc::vec![0u8; layout.size as usize];
        if !store.read_record(id, c, &mut bytes) {
            return Err(EditError::Dead(id));
        }
        let names = variants(store.enum_names(c), field);
        let mismatch = || EditError::Mismatch {
            field: field.into(),
            kind: f.kind,
        };
        // A `.vs` enum stored as its index takes a variant.
        let index;
        let value = match (value, names) {
            (FieldValue::Enum(i, name), Some(n)) if f.kind != FieldKind::Enum => {
                let i = match name {
                    Some(name) => n.iter().position(|v| v == name).ok_or_else(mismatch)?,
                    None => usize::from(*i),
                };
                if i >= n.len() {
                    return Err(mismatch());
                }
                index = FieldValue::Int(i as i64);
                &index
            }
            (v, _) => v,
        };
        let at = &mut bytes[f.offset as usize..(f.offset + f.kind.size()) as usize];
        write(f.kind, value, at, names).ok_or_else(|| EditError::Mismatch {
            field: field.into(),
            kind: f.kind,
        })?;
        let written = store.insert_record(id, c, &bytes);
        drop(store);
        self.resync();
        match written {
            Ok(true) => Ok(()),
            Ok(false) => Err(EditError::Dead(id)),
            Err(_) => Err(EditError::Mismatch {
                field: field.into(),
                kind: f.kind,
            }),
        }
    }

    /// Moves, turns and scales `id` to `transform` between ticks: its
    /// `Transform`, at rest, the frame not easing across the jump.
    pub fn place(&self, id: EntityId, transform: Transform) -> Result<(), EditError> {
        let lanes = |v: &[f32]| FieldValue::Lanes(v.to_vec());
        let name = "Transform";
        self.edit(id, name, "at", &lanes(&transform.at.to_array()))?;
        let r = transform.rot;
        self.edit(id, name, "rot", &lanes(&[r.x, r.y, r.z, r.w]))?;
        self.edit(
            id,
            name,
            "scale",
            &FieldValue::Float(f64::from(transform.scale)),
        )?;
        self.break_at(id);
        Ok(())
    }
}

/// The component named `name` (in full, or its last path segment) that `id`
/// has.
fn component_of(
    store: &crate::storage::Store,
    id: EntityId,
    name: &str,
) -> Option<crate::storage::ComponentId> {
    let short = |full: &str| full.rsplit("::").next().unwrap_or(full).to_owned();
    store
        .layouts()
        .iter()
        .enumerate()
        .map(|(c, l)| (crate::storage::ComponentId(c as u32), l))
        .filter(|(c, _)| store.has_component(id, *c))
        .find(|(_, l)| &*l.name == name || short(&l.name) == name)
        .map(|(c, _)| c)
}

fn fields_of(layout: &Layout, bytes: &[u8], names: Option<&EnumNames>) -> Vec<FieldView> {
    layout
        .fields
        .iter()
        .map(|f| {
            let names = variants(names, &f.name);
            let value = match (read(f.kind, &bytes[f.offset as usize..], names), names) {
                // A `.vs` enum stored as its index.
                (FieldValue::Int(i), Some(n)) if u16::try_from(i).is_ok() => {
                    let i = i as u16;
                    FieldValue::Enum(i, n.get(usize::from(i)).cloned())
                }
                (v, _) => v,
            };
            FieldView {
                name: f.name.clone(),
                kind: f.kind,
                value,
            }
        })
        .collect()
}

/// The camera's unit forward, right and up.
fn basis(view: &CameraView) -> Option<(Vec3, Vec3, Vec3)> {
    let forward = view.target - view.eye;
    if forward.length() < 1e-6 {
        return None;
    }
    let forward = forward.normalize();
    let right = forward.cross(view.up);
    if right.length() < 1e-6 {
        return None;
    }
    let right = right.normalize();
    Some((forward, right, right.cross(forward)))
}

/// The ray through clip-space `ndc` (`x` right, `y` up, each in `-1..=1`)
/// of `view` drawn `aspect` wide to tall: from the eye for a perspective,
/// from the view plane along the view for an orthographic.
pub fn ray_through(view: &CameraView, aspect: f32, ndc: [f32; 2]) -> Option<Ray> {
    let (forward, right, up) = basis(view)?;
    if view.ortho > 0.0 {
        let half = view.ortho * 0.5;
        let from = view.eye + right * (ndc[0] * half * aspect) + up * (ndc[1] * half);
        return Some(Ray {
            origin: from,
            direction: forward,
        });
    }
    let half = view.fov.clamp(1.0, 179.0).to_radians() * 0.5;
    let t = half.sin() / half.cos();
    let dir = forward + right * (ndc[0] * t * aspect) + up * (ndc[1] * t);
    Some(Ray {
        origin: view.eye,
        direction: dir.normalize(),
    })
}

/// How far along `ray` it enters the box `centre ± half`, if it does.
pub fn ray_box(ray: &Ray, centre: Vec3, half: Vec3) -> Option<f32> {
    let (o, d) = (ray.origin.to_array(), ray.direction.to_array());
    let (c, h) = (centre.to_array(), half.to_array());
    let (mut near, mut far) = (f32::NEG_INFINITY, f32::INFINITY);
    for k in 0..3 {
        if d[k].abs() < 1e-9 {
            if (o[k] - c[k]).abs() > h[k] {
                return None;
            }
            continue;
        }
        let (a, b) = ((c[k] - h[k] - o[k]) / d[k], (c[k] + h[k] - o[k]) / d[k]);
        near = near.max(a.min(b));
        far = far.min(a.max(b));
    }
    (near <= far && far >= 0.0).then_some(near.max(0.0))
}

/// The body `ray` meets first among `bodies`, and how far along it.
pub fn pick<'a>(
    ray: &Ray,
    bodies: impl IntoIterator<Item = &'a Extracted>,
) -> Option<(EntityId, f32)> {
    bodies
        .into_iter()
        .filter_map(|b| ray_box(ray, b.position, b.half_extents).map(|t| (b.id, t)))
        .min_by(|a, b| a.1.total_cmp(&b.1))
}

/// A box of a resident static cell a ray met: the cell, the box's index
/// among the cell's [`boxes`](crate::StaticCell::boxes), the box, and how
/// far along the ray.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StaticHit {
    pub cell: StaticCellKey,
    pub index: u32,
    pub centre: Vec3,
    pub half: Vec3,
    pub at: f32,
}

/// The box of the resident static cells `ray` meets first, if any: a box
/// removed from its cell (promoted to an entity, say) is not there.
pub fn pick_static(ray: &Ray, world: &GameWorld) -> Option<StaticHit> {
    let mut best: Option<StaticHit> = None;
    for (cell, _, data) in world.static_cells() {
        let Some(data) = data else { continue };
        let removed = world.removed_of(cell);
        for (i, b) in data.boxes.iter().enumerate() {
            if removed.contains(i) {
                continue;
            }
            let (centre, half) = (Vec3::from_array(b.at), Vec3::from_array(b.half));
            let Some(at) = ray_box(ray, centre, half) else {
                continue;
            };
            if best.is_none_or(|h| at < h.at) {
                best = Some(StaticHit {
                    cell,
                    index: i as u32,
                    centre,
                    half,
                    at,
                });
            }
        }
    }
    best
}

/// What a gizmo does to what it holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GizmoMode {
    Move,
    Turn,
    Scale,
}

/// One of a gizmo's handles: a world axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    X,
    Y,
    Z,
}

impl Axis {
    pub const ALL: [Axis; 3] = [Axis::X, Axis::Y, Axis::Z];

    pub fn unit(self) -> Vec3 {
        match self {
            Axis::X => Vec3::new(1.0, 0.0, 0.0),
            Axis::Y => Vec3::new(0.0, 1.0, 0.0),
            Axis::Z => Vec3::new(0.0, 0.0, 1.0),
        }
    }

    /// The color its handle is drawn in, linear RGB.
    pub fn color(self) -> [f32; 3] {
        match self {
            Axis::X => [0.9, 0.15, 0.1],
            Axis::Y => [0.2, 0.8, 0.15],
            Axis::Z => [0.15, 0.35, 0.95],
        }
    }
}

/// The steps a drag snaps to; `0` does not snap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Snap {
    pub metres: f32,
    pub degrees: f32,
    pub scale: f32,
}

impl Snap {
    pub const NONE: Snap = Snap {
        metres: 0.0,
        degrees: 0.0,
        scale: 0.0,
    };

    /// A quarter metre, fifteen degrees, a tenth of the scale.
    pub const GRID: Snap = Snap {
        metres: 0.25,
        degrees: 15.0,
        scale: 0.1,
    };
}

fn snap(v: f32, step: f32) -> f32 {
    if step > 0.0 {
        (v / step).round() * step
    } else {
        v
    }
}

/// The parameter along the line `pivot + axis * s` of its point nearest
/// `ray`; `None` when the ray runs along the axis.
fn along_axis(pivot: Vec3, axis: Vec3, ray: &Ray) -> Option<f32> {
    let w = pivot - ray.origin;
    let (b, d, e) = (axis.dot(ray.direction), axis.dot(w), ray.direction.dot(w));
    let denom = 1.0 - b * b;
    if denom.abs() < 1e-6 {
        return None;
    }
    Some((b * e - d) / denom)
}

/// Where `ray` crosses the plane through `pivot` across `normal`.
fn on_plane(pivot: Vec3, normal: Vec3, ray: &Ray) -> Option<Vec3> {
    let denom = normal.dot(ray.direction);
    if denom.abs() < 1e-6 {
        return None;
    }
    let t = normal.dot(pivot - ray.origin) / denom;
    (t >= 0.0).then(|| ray.at(t))
}

/// The angle about `axis` of `p` from `pivot`, in radians.
fn angle_about(pivot: Vec3, axis: Axis, p: Vec3) -> f32 {
    let d = p - pivot;
    match axis {
        Axis::X => d.z.atan2(d.y),
        Axis::Y => d.x.atan2(d.z),
        Axis::Z => d.y.atan2(d.x),
    }
}

/// The handle of a gizmo of `size` metres about `pivot` that `ray` passes
/// nearest, within a tenth of the size.
pub fn handle_at(mode: GizmoMode, pivot: Vec3, size: f32, ray: &Ray) -> Option<Axis> {
    let reach = size * 0.1;
    let mut best: Option<(Axis, f32)> = None;
    for axis in Axis::ALL {
        let unit = axis.unit();
        let miss = match mode {
            GizmoMode::Move | GizmoMode::Scale => {
                let Some(s) = along_axis(pivot, unit, ray) else {
                    continue;
                };
                if !(0.0..=size).contains(&s) {
                    continue;
                }
                let p = pivot + unit * s;
                let t = (p - ray.origin).dot(ray.direction).max(0.0);
                (ray.at(t) - p).length()
            }
            GizmoMode::Turn => {
                let Some(p) = on_plane(pivot, unit, ray) else {
                    continue;
                };
                ((p - pivot).length() - size).abs()
            }
        };
        if miss <= reach && best.is_none_or(|(_, m)| miss < m) {
            best = Some((axis, miss));
        }
    }
    best.map(|(a, _)| a)
}

/// A drag of a gizmo's handle: where it began and what it holds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Drag {
    pub mode: GizmoMode,
    pub axis: Axis,
    start: Transform,
    /// The handle's parameter where the drag began: a distance along the
    /// axis, or an angle about it.
    from: f32,
}

impl Drag {
    /// Where what it drags was placed when it began.
    pub fn start(&self) -> Transform {
        self.start
    }

    /// A drag of `axis`'s handle beginning where `ray` meets it, of what is
    /// placed at `start`.
    pub fn begin(mode: GizmoMode, axis: Axis, start: Transform, ray: &Ray) -> Option<Drag> {
        let from = match mode {
            GizmoMode::Move | GizmoMode::Scale => along_axis(start.at, axis.unit(), ray)?,
            GizmoMode::Turn => angle_about(start.at, axis, on_plane(start.at, axis.unit(), ray)?),
        };
        Some(Drag {
            mode,
            axis,
            start,
            from,
        })
    }

    /// Where what it holds is with the handle at `ray`, snapped to `snap`;
    /// as it began when the ray meets no handle.
    pub fn to(&self, ray: &Ray, step: Snap) -> Transform {
        let unit = self.axis.unit();
        let mut t = self.start;
        match self.mode {
            GizmoMode::Move => {
                if let Some(s) = along_axis(self.start.at, unit, ray) {
                    let moved = snap(s - self.from, step.metres);
                    t.at = self.start.at + unit * moved;
                }
            }
            GizmoMode::Turn => {
                if let Some(p) = on_plane(self.start.at, unit, ray) {
                    let turned = angle_about(self.start.at, self.axis, p) - self.from;
                    let turned = snap(turned.to_degrees(), step.degrees).to_radians();
                    t.rot = Quat::from_axis_angle(unit, turned)
                        .mul(self.start.rot)
                        .normalize();
                }
            }
            GizmoMode::Scale => {
                if let Some(s) = along_axis(self.start.at, unit, ray)
                    && self.from.abs() > 1e-4
                {
                    let ratio = (s / self.from).max(0.01);
                    t.scale = snap(self.start.scale * ratio, step.scale).max(0.01);
                }
            }
        }
        t
    }
}

/// The lines of a gizmo of `size` metres about `pivot`, each with its
/// color: an axis line each to move or scale (a box at its end to scale),
/// a ring about each axis to turn.
pub fn gizmo_lines(mode: GizmoMode, pivot: Vec3, size: f32) -> Vec<(Vec3, Vec3, [f32; 3])> {
    let mut out = Vec::new();
    for axis in Axis::ALL {
        let (unit, color) = (axis.unit(), axis.color());
        match mode {
            GizmoMode::Move | GizmoMode::Scale => {
                let end = pivot + unit * size;
                out.push((pivot, end, color));
                if mode == GizmoMode::Scale {
                    let k = size * 0.06;
                    for other in Axis::ALL.into_iter().filter(|&o| o != axis) {
                        let o = other.unit() * k;
                        out.push((end - o, end + o, color));
                    }
                }
            }
            GizmoMode::Turn => {
                const SEGMENTS: usize = 32;
                let point = |i: usize| {
                    let a = i as f32 / SEGMENTS as f32 * core::f32::consts::TAU;
                    let (s, c) = (a.sin() * size, a.cos() * size);
                    pivot
                        + match axis {
                            Axis::X => Vec3::new(0.0, c, s),
                            Axis::Y => Vec3::new(s, 0.0, c),
                            Axis::Z => Vec3::new(c, s, 0.0),
                        }
                };
                for i in 0..SEGMENTS {
                    out.push((point(i), point(i + 1), color));
                }
            }
        }
    }
    out
}

/// The rows a profiler panel shows of a game's counters: a name as the dev
/// tools give it and its value.
pub fn profile_rows(c: &GameCounters) -> Vec<(&'static str, String)> {
    alloc::vec![
        ("game.tick_ms", format!("{:.3}", c.tick_ms)),
        ("game.tick_fuel", format!("{}", c.tick_fuel)),
        ("game.batches", format!("{}", c.batches)),
        ("game.late_frames", format!("{}", c.late_frames)),
        ("game.pages_written", format!("{}", c.pages.written)),
        ("game.rows_uploaded", format!("{}", c.rows_uploaded)),
        ("game.upload_bytes", format!("{}", c.upload_bytes)),
        ("game.gpu_bytes", format!("{}", c.gpu_bytes)),
        ("game.contacts_dropped", format!("{}", c.contacts_dropped)),
        ("game.region_moves", format!("{}", c.region_moves)),
        ("game.entities", format!("{}", c.entities)),
        ("game.tables", format!("{}", c.tables)),
        ("game.nav_walking", format!("{}", c.nav_walking)),
        ("game.nav_tiles", format!("{}", c.nav_tiles)),
        ("game.history_bytes", format!("{}", c.history_bytes)),
        ("game.cells_resident", format!("{}", c.cells.resident)),
        ("game.cells_active", format!("{}", c.cells.active)),
        ("game.cells_dormant", format!("{}", c.cells.dormant)),
        ("game.stream_stalls", format!("{}", c.cells.stream_stalls)),
    ]
}

/// What a cell overlay shows a cell or region as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayKind {
    /// A static cell's geometry.
    Static,
    /// A streamed cell resident, waiting to splice, or dormant.
    Resident,
    Pending,
    Dormant,
    /// A region holding rows, simulated every tick, one in `reduced_every`,
    /// or not.
    Active,
    Reduced,
    Asleep,
}

impl OverlayKind {
    /// Its outline's color, linear RGB.
    pub fn color(self) -> [f32; 3] {
        match self {
            OverlayKind::Static => [0.7, 0.7, 0.7],
            OverlayKind::Resident | OverlayKind::Active => [0.2, 0.9, 0.3],
            OverlayKind::Pending | OverlayKind::Reduced => [1.0, 0.7, 0.1],
            OverlayKind::Dormant | OverlayKind::Asleep => [0.3, 0.5, 1.0],
        }
    }
}

/// A box the editor outlines over the scene: a cell or a region, and what
/// it is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CellOverlay {
    pub min: Vec3,
    pub max: Vec3,
    pub kind: OverlayKind,
}

/// The overlays of the World's cells and regions: each static cell's box
/// about its geometry; each cell of a streaming level by its state, a
/// square at the ground; and each region holding rows by how it is
/// simulated, a square a little above it.
pub fn cell_overlays(world: &GameWorld) -> Vec<CellOverlay> {
    let mut out = Vec::new();
    for (_, _, data) in world.static_cells() {
        let Some(data) = data else { continue };
        let b = data.bounds();
        if b.min[0] <= b.max[0] {
            out.push(CellOverlay {
                min: Vec3::from_array(b.min),
                max: Vec3::from_array(b.max),
                kind: OverlayKind::Static,
            });
        }
    }
    let square = |size: f32, (x, z): (i32, i32), y: f32, kind| CellOverlay {
        min: Vec3::new(x as f32 * size, y, z as f32 * size),
        max: Vec3::new((x + 1) as f32 * size, y, (z + 1) as f32 * size),
        kind,
    };
    if let Some((size, cells)) = world.stream_cells() {
        for (list, kind) in [
            (&cells.resident, OverlayKind::Resident),
            (&cells.pending, OverlayKind::Pending),
            (&cells.dormant, OverlayKind::Dormant),
        ] {
            out.extend(list.iter().map(|&c| square(size, c, 0.0, kind)));
        }
    }
    let store = world.store();
    if let Some(grid) = store.grid() {
        let activities = store.resource::<crate::storage::Activities>();
        for region in store.regions_with_rows() {
            let Some(cell) = crate::storage::RegionGrid::cell(region) else {
                continue;
            };
            let kind = match activities.map(|a| a.of(region)) {
                Some(crate::storage::Activity::Reduced) => OverlayKind::Reduced,
                Some(crate::storage::Activity::Dormant) => OverlayKind::Asleep,
                _ => OverlayKind::Active,
            };
            out.push(square(grid.cell, cell, 0.05, kind));
        }
    }
    out
}

/// An inspector panel's text of `components`: each component's name, then
/// a line a field, its name and value.
pub fn inspector_text(components: &[ComponentView]) -> String {
    let mut out = String::new();
    for c in components {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&c.name);
        for f in &c.fields {
            out.push_str(&format!("\n  {}: {}", f.name, field_text(&f.value)));
        }
    }
    out
}

/// A field's value as a panel shows it.
fn field_text(v: &FieldValue) -> String {
    match v {
        FieldValue::Bool(b) => format!("{b}"),
        FieldValue::Int(n) => format!("{n}"),
        FieldValue::Float(x) => format!("{x:.3}"),
        FieldValue::Entity(id) => format!("{id:?}"),
        FieldValue::Lanes(lanes) => {
            let parts: Vec<String> = lanes.iter().map(|x| format!("{x:.3}")).collect();
            format!("({})", parts.join(", "))
        }
        FieldValue::Enum(_, Some(name)) => format!("{name}"),
        FieldValue::Enum(k, None) => format!("#{k}"),
        FieldValue::Asset(a) => format!("asset {a:#x}"),
    }
}

/// A profiler panel's text of `rows`: a line a counter.
pub fn profile_text(rows: &[(&str, String)]) -> String {
    let mut out = String::new();
    for (name, value) in rows {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!("{name}  {value}"));
    }
    out
}

/// What a press on a paused viewport does: pick and drag bodies, or place
/// the palette's prefab, strew it, or raise or lower the ground under it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tool {
    #[default]
    Select,
    Place,
    Scatter,
    Raise,
    Lower,
}

impl Tool {
    pub const ALL: [Tool; 5] = [
        Tool::Select,
        Tool::Place,
        Tool::Scatter,
        Tool::Raise,
        Tool::Lower,
    ];

    /// The tool after it, the last wrapping to the first.
    pub fn next(self) -> Tool {
        let k = Tool::ALL.iter().position(|&t| t == self).unwrap_or(0);
        Tool::ALL[(k + 1) % Tool::ALL.len()]
    }

    pub fn name(self) -> &'static str {
        match self {
            Tool::Select => "select",
            Tool::Place => "place",
            Tool::Scatter => "scatter",
            Tool::Raise => "raise",
            Tool::Lower => "lower",
        }
    }

    /// Whether it takes a prefab from the palette.
    pub fn uses_palette(self) -> bool {
        matches!(self, Tool::Place | Tool::Scatter)
    }
}

/// The palette: the Kit's prefabs and the one a placing tool takes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Palette {
    at: usize,
}

impl Palette {
    /// The chosen prefab.
    pub fn prefab(self) -> Prefab {
        Prefab::from_index(self.at as i64).unwrap_or(Prefab::Hero)
    }

    /// The chosen prefab's name as a scene spells it.
    pub fn name(self) -> &'static str {
        Prefab::VARIANTS[self.at]
    }

    /// The palette `by` prefabs on, wrapping, those `tool` cannot take
    /// passed over: scatter strews only static prefabs.
    pub fn step(self, by: i32, tool: Tool) -> Palette {
        let n = Prefab::VARIANTS.len() as i32;
        let mut at = self.at as i32;
        for _ in 0..by.unsigned_abs() {
            loop {
                at = (at + by.signum()).rem_euclid(n);
                if Palette::takes(at, tool) {
                    break;
                }
            }
        }
        Palette { at: at as usize }.fit(tool)
    }

    /// It, or the next prefab `tool` can take.
    pub fn fit(self, tool: Tool) -> Palette {
        if Palette::takes(self.at as i32, tool) {
            self
        } else {
            self.step(1, tool)
        }
    }

    fn takes(at: i32, tool: Tool) -> bool {
        tool != Tool::Scatter
            || Prefab::from_index(i64::from(at))
                .is_some_and(|p| p.bundle().kind() == Some(BodyKind::Block))
    }
}

/// A dab of the scatter brush: `count` copies of a prefab strewn by `seed`
/// over a square `size` metres across about `centre`, drawn within `reach`
/// metres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScatterDab {
    pub centre: Vec3,
    pub size: f32,
    pub count: u32,
    pub seed: u32,
    pub reach: f32,
}

/// The editor's tools panel's text: each tool, the chosen marked, and the
/// palette's prefabs when the tool takes one, the chosen marked.
pub fn tools_text(tool: Tool, palette: Palette) -> String {
    let mark = |on: bool| if on { "> " } else { "  " };
    let mut out = String::from("tools (Tab)");
    for t in Tool::ALL {
        out.push_str(&format!("\n{}{}", mark(t == tool), t.name()));
    }
    if tool.uses_palette() {
        out.push_str("\nprefab ([ ])");
        for (k, name) in Prefab::VARIANTS.iter().enumerate() {
            if Palette::takes(k as i32, tool) {
                out.push_str(&format!("\n{}{name}", mark(k == palette.at)));
            }
        }
    }
    out
}

/// Where `ray` meets the ground: the terrain of the resident static cells,
/// else the plane `y = 0` ahead of it, within `far` metres.
pub fn ground_hit(ray: &Ray, world: &GameWorld, far: f32) -> Option<Vec3> {
    let cells: Vec<_> = world
        .static_cells()
        .into_iter()
        .filter_map(|(_, _, data)| data)
        .collect();
    let height = |p: Vec3| {
        cells
            .iter()
            .flat_map(|c| c.terrain.iter())
            .find_map(|t| t.height_at(p.x, p.z))
    };
    let at = |t: f32| ray.origin + ray.direction * t;
    let below = |t: f32| height(at(t)).is_some_and(|h| at(t).y <= h);
    if !cells.iter().all(|c| c.terrain.is_empty()) && !below(0.0) {
        // March out, each step a share of the way gone, then halve the
        // step that crossed the surface.
        let (mut t0, mut t) = (0.0f32, 0.25f32);
        while t <= far {
            if below(t) {
                for _ in 0..24 {
                    let mid = (t0 + t) * 0.5;
                    if below(mid) {
                        t = mid;
                    } else {
                        t0 = mid;
                    }
                }
                return Some(at(t));
            }
            t0 = t;
            t += (t * 0.01).max(0.25);
        }
    }
    let t = -ray.origin.y / ray.direction.y;
    (t.is_finite() && t >= 0.0 && t <= far).then(|| at(t))
}
