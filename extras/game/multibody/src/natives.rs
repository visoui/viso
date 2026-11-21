//! `viso::game::multibody`: what `.vs` builds and drives articulations
//! with.

use viso_behavior::native::{
    Determinism, NativeError, NativeFunction, NativeLibrary, Obj, Quat, Vec3,
};
use viso_game::{Body, BodyKind, Collider, EntityId, GameWorld, Transform, Velocity};

use crate::components::{CUBOID, FIXED, Joint, Link, SHAPELESS, SPHERICAL};

/// `id`'s pose as this hook leaves it.
fn pose(world: &GameWorld, id: EntityId) -> Result<(Vec3, Quat), NativeError> {
    world
        .pending::<Transform>(id)
        .map(|t| (t.at, t.rot))
        .ok_or_else(|| NativeError::new("an articulation's link is a placed entity"))
}

/// `link` shaped as `id`'s collider says, its body made kinematic so the
/// rigid server moves it no more, and a velocity for it to report.
fn embody(world: &GameWorld, id: EntityId, link: Link) -> Result<Link, NativeError> {
    let scale = world
        .pending::<Transform>(id)
        .map_or(1.0, |t| t.scale.abs());
    let link = match world.pending::<Collider>(id) {
        Some(c) if c.shape <= 2 => link
            .shaped(c.shape, c.half * scale, c.density.max(1e-3))
            .with_friction(c.friction.max(0.0)),
        Some(c) => link.shaped(CUBOID, c.half * scale, c.density.max(1e-3)),
        None => Link {
            shape: SHAPELESS,
            ..link
        },
    };
    if let Some(b) = world.pending::<Body>(id) {
        world.insert(
            id,
            Body {
                kind: BodyKind::Kinematic as u16,
                ..b
            },
        )?;
    }
    world.insert(
        id,
        Velocity {
            linear: Vec3::ZERO,
            angular: Vec3::ZERO,
        },
    )?;
    Ok(link)
}

/// `id`'s joint, changed by `f`.
fn with_joint(
    world: &GameWorld,
    id: EntityId,
    f: impl FnOnce(&mut Joint),
) -> Result<(), NativeError> {
    let Some(mut joint) = world.pending::<Joint>(id) else {
        return Err(NativeError::new("not a link of an articulation"));
    };
    f(&mut joint);
    world.insert(id, joint)
}

fn finite(what: &str, v: f32) -> Result<f32, NativeError> {
    if v.is_finite() {
        Ok(v)
    } else {
        Err(NativeError::new(format!("{what} is finite, not {v}")))
    }
}

fn unit(what: &str, v: Vec3) -> Result<Vec3, NativeError> {
    let fine = v.x.is_finite() && v.y.is_finite() && v.z.is_finite();
    if fine && (v.x != 0.0 || v.y != 0.0 || v.z != 0.0) {
        Ok(v)
    } else {
        Err(NativeError::new(format!("{what} is a finite direction")))
    }
}

const fn simulation(f: NativeFunction) -> NativeFunction {
    f.reproducible(Determinism::CrossPlatform).reaches_all()
}

static MULTIBODY_FUNCTIONS: [NativeFunction; 8] = [
    simulation(
        viso_behavior::native!(action "articulate" |_cx, world: Obj<GameWorld>, base: EntityId, floating: bool| -> () {
            let (at, rot) = pose(&world, base)?;
            let link = embody(&world, base, Link::base(at, rot, floating))?;
            let joint = if floating { Joint::floating(at, rot) } else { Joint::default() };
            world.insert(base, link)?;
            world.insert(base, joint)
        }),
    ),
    simulation(
        viso_behavior::native!(action "attach" |_cx, world: Obj<GameWorld>, link: EntityId, parent: EntityId, kind: i64, anchor: Vec3, axis: Vec3| -> () {
            let Some(kind) = u16::try_from(kind).ok().filter(|&k| k <= SPHERICAL) else {
                return Err(NativeError::new(format!("a joint is fixed (0), revolute (1), prismatic (2) or spherical (3), not {kind}")));
            };
            if world.pending::<Link>(parent).is_none() {
                return Err(NativeError::new("a link's parent is a link of an articulation"));
            }
            if link == parent {
                return Err(NativeError::new("a link is not its own parent"));
            }
            let anchor = Vec3::new(finite("anchor", anchor.x)?, finite("anchor", anchor.y)?, finite("anchor", anchor.z)?);
            let axis = if kind == FIXED || kind == SPHERICAL { Vec3::new(0.0, 1.0, 0.0) } else { unit("axis", axis)? };
            let made = Link::joined(kind, parent, pose(&world, parent)?, pose(&world, link)?, anchor, axis);
            let made = embody(&world, link, made)?;
            world.insert(link, made)?;
            world.insert(link, Joint::default())
        }),
    ),
    simulation(
        viso_behavior::native!(action "limits" |_cx, world: Obj<GameWorld>, link: EntityId, lower: f32, upper: f32| -> () {
            let (lower, upper) = (finite("lower", lower)?, finite("upper", upper)?);
            with_joint(&world, link, |j| *j = j.with_limits(lower, upper))
        }),
    ),
    simulation(
        viso_behavior::native!(action "drive" |_cx, world: Obj<GameWorld>, link: EntityId, stiffness: f32, damping: f32, effort: f32| -> () {
            let (k, d, e) = (finite("stiffness", stiffness)?.max(0.0), finite("damping", damping)?.max(0.0), finite("effort", effort)?.max(0.0));
            with_joint(&world, link, |j| {
                j.stiffness = k;
                j.drive_damping = d;
                j.effort = e;
            })
        }),
    ),
    simulation(
        viso_behavior::native!(action "target" |_cx, world: Obj<GameWorld>, link: EntityId, position: f32, speed: f32| -> () {
            let (p, s) = (finite("position", position)?, finite("speed", speed)?);
            with_joint(&world, link, |j| {
                j.target = p;
                j.speed = s;
            })
        }),
    ),
    simulation(
        viso_behavior::native!(action "torque" |_cx, world: Obj<GameWorld>, link: EntityId, effort: f32| -> () {
            let e = finite("effort", effort)?;
            with_joint(&world, link, |j| j.torque = e)
        }),
    ),
    simulation(
        viso_behavior::native!(fn "joint_position" |_cx, world: Obj<GameWorld>, link: EntityId| -> f32 {
            Ok(world.pending::<Joint>(link).map_or(0.0, |j| j.q0 as f32))
        }),
    ),
    simulation(
        viso_behavior::native!(fn "joint_velocity" |_cx, world: Obj<GameWorld>, link: EntityId| -> f32 {
            Ok(world.pending::<Joint>(link).map_or(0.0, |j| j.u0 as f32))
        }),
    ),
];

pub(crate) static MULTIBODY_LIBRARIES: [&NativeLibrary; 1] = [&MULTIBODY];

/// The multibody library, `viso::game::multibody`.
pub static MULTIBODY: NativeLibrary = NativeLibrary {
    path: "viso::game::multibody",
    version: 1,
    functions: &MULTIBODY_FUNCTIONS,
    types: &[],
    traits: &[],
    derives: &[],
    widgets: &[],
    session: None,
};
