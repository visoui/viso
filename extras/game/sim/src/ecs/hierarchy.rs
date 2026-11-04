//! Parent/child transforms: an entity holding a [`Transform`] and a
//! [`GlobalTransform`] has its global pose recomputed once per tick from its
//! local pose and its [`Parent`]'s global pose, parents before children. An
//! entity whose parent is dead, lacks the transforms or is its own ancestor
//! is a root.

use alloc::vec::Vec;

use viso_math::{Quat, Vec3};

use super::component::{Component, ComponentId, FieldKind, Token};
use super::store::{ComponentConflict, ComponentStore};
use crate::EntityId;

/// A pose: a translation, a rotation and a uniform scale, applied scale
/// first.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: f32,
}

impl Default for Pose {
    fn default() -> Pose {
        Pose::IDENTITY
    }
}

const POSE: &[(&str, FieldKind)] = &[
    ("x", FieldKind::F32),
    ("y", FieldKind::F32),
    ("z", FieldKind::F32),
    ("qx", FieldKind::F32),
    ("qy", FieldKind::F32),
    ("qz", FieldKind::F32),
    ("qw", FieldKind::F32),
    ("scale", FieldKind::F32),
];

impl Pose {
    pub const IDENTITY: Pose = Pose {
        translation: Vec3::ZERO,
        rotation: Quat::IDENTITY,
        scale: 1.0,
    };

    pub fn at(translation: Vec3) -> Pose {
        Pose {
            translation,
            ..Pose::IDENTITY
        }
    }

    /// This pose, local to `parent`, in `parent`'s space.
    pub fn under(self, parent: Pose) -> Pose {
        Pose {
            translation: parent.translation
                + parent.rotation.rotate(self.translation * parent.scale),
            rotation: parent.rotation.mul(self.rotation),
            scale: parent.scale * self.scale,
        }
    }

    fn write(self, out: &mut Vec<Token>) {
        let (t, r) = (self.translation, self.rotation);
        out.extend([t.x, t.y, t.z, r.x, r.y, r.z, r.w, self.scale].map(Token::F32));
    }

    fn read(tokens: &[Token]) -> Option<Pose> {
        let mut v = [0.0f32; 8];
        if tokens.len() != v.len() {
            return None;
        }
        for (slot, token) in v.iter_mut().zip(tokens) {
            let Token::F32(x) = *token else {
                return None;
            };
            *slot = x;
        }
        Some(Pose {
            translation: Vec3::new(v[0], v[1], v[2]),
            rotation: Quat::new(v[3], v[4], v[5], v[6]),
            scale: v[7],
        })
    }

    fn bits(self) -> [u32; 8] {
        let (t, r) = (self.translation, self.rotation);
        [t.x, t.y, t.z, r.x, r.y, r.z, r.w, self.scale].map(f32::to_bits)
    }
}

/// An entity's pose relative to its parent, or to the world without one.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Transform(pub Pose);

/// An entity's pose in the world, as of the end of the last tick.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GlobalTransform(pub Pose);

/// The entity an entity's transform is relative to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Parent(pub EntityId);

impl Component for Transform {
    const NAME: &'static str = "viso::game::Transform";
    const FIELDS: &'static [(&'static str, FieldKind)] = POSE;

    fn write(&self, out: &mut Vec<Token>) {
        self.0.write(out);
    }

    fn read(tokens: &[Token]) -> Option<Transform> {
        Pose::read(tokens).map(Transform)
    }
}

impl Component for GlobalTransform {
    const NAME: &'static str = "viso::game::GlobalTransform";
    const FIELDS: &'static [(&'static str, FieldKind)] = POSE;

    fn write(&self, out: &mut Vec<Token>) {
        self.0.write(out);
    }

    fn read(tokens: &[Token]) -> Option<GlobalTransform> {
        Pose::read(tokens).map(GlobalTransform)
    }
}

impl Component for Parent {
    const NAME: &'static str = "viso::game::Parent";
    const FIELDS: &'static [(&'static str, FieldKind)] = &[("entity", FieldKind::Entity)];

    fn write(&self, out: &mut Vec<Token>) {
        out.push(Token::Entity(self.0));
    }

    fn read(tokens: &[Token]) -> Option<Parent> {
        match *tokens {
            [Token::Entity(id)] => Some(Parent(id)),
            _ => None,
        }
    }
}

/// The hierarchy's component types in one store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hierarchy {
    pub transform: ComponentId,
    pub global: ComponentId,
    pub parent: ComponentId,
}

impl Hierarchy {
    /// Registers the hierarchy's component types.
    ///
    /// # Errors
    ///
    /// One of their names is registered with other fields.
    pub fn register(store: &mut ComponentStore) -> Result<Hierarchy, ComponentConflict> {
        Ok(Hierarchy {
            transform: store.register_type::<Transform>()?,
            global: store.register_type::<GlobalTransform>()?,
            parent: store.register_type::<Parent>()?,
        })
    }

    /// The hierarchy's component types, if `store` registered them.
    pub fn find(store: &ComponentStore) -> Option<Hierarchy> {
        Some(Hierarchy {
            transform: store.component(Transform::NAME)?,
            global: store.component(GlobalTransform::NAME)?,
            parent: store.component(Parent::NAME)?,
        })
    }
}

/// What a propagation works in, kept between ticks so a warm one allocates
/// nothing.
#[derive(Debug, Default)]
pub struct Propagation {
    /// Per entity slot: the global pose computed, and whether it is
    /// unvisited (0), on the chain being walked (1) or done (2).
    global: Vec<Pose>,
    state: Vec<u8>,
    chain: Vec<u32>,
    /// The slots of the entities holding both transforms, in iteration order.
    posed: Vec<u32>,
    tokens: Vec<Token>,
}

impl ComponentStore {
    /// The local pose of slot `slot`, if it holds both transforms.
    fn pose_of(&self, h: &Hierarchy, slot: u32, out: &mut Vec<Token>) -> Option<Pose> {
        let at = self.entities.location[slot as usize];
        let table = &self.tables[at.table as usize];
        table.find(h.global)?;
        let c = table.find(h.transform)?;
        out.clear();
        out.extend(
            table.columns[table.span(c)]
                .iter()
                .map(|col| col.get(at.row as usize)),
        );
        Pose::read(out)
    }

    /// The live parent slot of slot `slot`, if it holds both transforms.
    fn parent_of(&self, h: &Hierarchy, slot: u32) -> Option<u32> {
        let at = self.entities.location[slot as usize];
        let table = &self.tables[at.table as usize];
        let c = table.find(h.parent)?;
        let Token::Entity(parent) = table.columns[table.span(c).start].get(at.row as usize) else {
            return None;
        };
        let pat = self.entities.live(parent)?;
        let ptable = &self.tables[pat.table as usize];
        (ptable.find(h.transform).is_some() && ptable.find(h.global).is_some())
            .then_some(parent.index())
    }

    /// Computes every global pose into `p`; whether one differs from the
    /// committed one.
    fn compute_globals(&self, h: &Hierarchy, p: &mut Propagation) -> bool {
        let slots = self.entities.generation.len();
        p.global.clear();
        p.global.resize(slots, Pose::IDENTITY);
        p.state.clear();
        p.state.resize(slots, 0);
        p.posed.clear();
        for table in &self.tables {
            if table.find(h.transform).is_some() && table.find(h.global).is_some() {
                p.posed.extend(table.entities.iter().map(|id| id.index()));
            }
        }
        let mut changed = false;
        for i in 0..p.posed.len() {
            let slot = p.posed[i];
            if p.state[slot as usize] == 2 {
                continue;
            }
            // Walk up to a done ancestor or a root, then down again.
            p.chain.clear();
            let mut at = slot;
            let mut base = None;
            loop {
                p.state[at as usize] = 1;
                p.chain.push(at);
                match self.parent_of(h, at) {
                    Some(up) if p.state[up as usize] == 0 => at = up,
                    Some(up) if p.state[up as usize] == 2 => {
                        base = Some(p.global[up as usize]);
                        break;
                    }
                    // A root, or a cycle: the topmost of the chain is a root.
                    _ => break,
                }
            }
            while let Some(s) = p.chain.pop() {
                let local = self
                    .pose_of(h, s, &mut p.tokens)
                    .expect("a posed entity holds a transform");
                let global = match base {
                    Some(parent) => local.under(parent),
                    None => local,
                };
                p.global[s as usize] = global;
                p.state[s as usize] = 2;
                base = Some(global);
            }
        }
        for &slot in &p.posed {
            let id = self.entities_id(slot);
            let mut current = core::mem::take(&mut p.tokens);
            let same = self.read(id, h.global, &mut current)
                && Pose::read(&current).is_some_and(|g| g.bits() == p.global[slot as usize].bits());
            p.tokens = current;
            changed |= !same;
        }
        changed
    }

    fn entities_id(&self, slot: u32) -> EntityId {
        EntityId::new(slot, self.entities.generation[slot as usize])
    }

    /// Recomputes every global pose from the local poses and parents,
    /// stamping the ones that change with `tick`; `p` keeps its buffers.
    /// Whether one changed.
    pub fn propagate(&mut self, h: &Hierarchy, p: &mut Propagation, tick: u32) -> bool {
        if !self.compute_globals(h, p) {
            return false;
        }
        self.apply_globals(h, p, tick);
        true
    }

    /// Writes the global poses [`globals_differ`](Self::globals_differ)
    /// computed on this store's state into `p`.
    pub(crate) fn apply_globals(&mut self, h: &Hierarchy, p: &mut Propagation, tick: u32) {
        for i in 0..p.posed.len() {
            let slot = p.posed[i];
            let at = self.entities.location[slot as usize];
            let table = &mut self.tables[at.table as usize];
            let c = table
                .find(h.global)
                .expect("a posed entity holds a global transform");
            let span = table.span(c);
            p.tokens.clear();
            p.global[slot as usize].write(&mut p.tokens);
            let mut changed = false;
            for (column, &token) in table.columns[span].iter_mut().zip(&p.tokens) {
                changed |= column.set(at.row as usize, token);
            }
            if changed {
                table.changed[c][at.row as usize] = tick;
            }
        }
    }

    /// Whether [`propagate`](Self::propagate) would change a global pose,
    /// computing them into `p`: a store shared with a snapshot is copied
    /// only when one would.
    pub fn globals_differ(&self, h: &Hierarchy, p: &mut Propagation) -> bool {
        self.compute_globals(h, p)
    }
}
