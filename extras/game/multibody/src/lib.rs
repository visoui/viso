//! Articulated multibody dynamics for a game, a plugin: trees of links in
//! reduced (generalized) coordinates, stepped in the Physics phase beside
//! whatever server steps the rigid bodies. A game adds [`MultibodyPhysics`]
//! and compiles against `viso_game::natives_with` of it; `.vs` builds and
//! drives articulations through `viso::game::multibody`:
//!
//! ```text
//! import viso::game::multibody::{articulate, attach, limits, drive, target, torque,
//!     joint_position, joint_velocity};
//!
//! articulate(cx.world, base, false);                    // a base fixed where it stands
//! attach(cx.world, arm, base, 1, pivot, Vec3F32::new(0.0f32, 0.0f32, 1.0f32)); // a hinge
//! limits(cx.world, arm, -1.0f32, 1.0f32);
//! drive(cx.world, arm, 400.0f32, 40.0f32, 0.0f32);      // stiffness, damping, no effort bound
//! target(frame.world, arm, 0.5f32, 0.0f32);             // to half a radian, at rest
//! let angle = joint_position(frame.world, arm);
//! ```
//!
//! An articulation is entities: each link holds a `Transform`, a
//! `Velocity`, a [`Link`] (its parent, joint frames, mass and shape) and a
//! [`Joint`] (the joint's coordinates and velocities, limits, damping,
//! friction, motor and drive), and a [`Tendon`] couples joints from an
//! entity of its own. The natives make a link's rigid body, if it has one,
//! kinematic, so the rigid server carries it without simulating it. The base is fixed
//! in the world or floating; joints are revolute, prismatic, spherical or
//! fixed. Each tick every articulation is gathered from the world into an
//! [`Articulation`], stepped (the articulated-body algorithm for its free
//! motion, a soft-constraint solver in joint space for its limits, drives,
//! tendons and Coulomb contacts with the ground plane and static boxes,
//! balls and capsules) and written back: its joints' state, and every
//! link's `Transform` and `Velocity`, so it renders and a kinematic body on
//! it pushes the rigid world. Everything that defines the motion is in the
//! world, in double precision, its arithmetic reproducible on every
//! target, so articulations save with the world, roll back and replay.

extern crate alloc;

mod articulation;
mod components;
mod contact;
mod natives;
mod spatial;
mod system;

use alloc::boxed::Box;

use viso_behavior::native::NativeLibrary;
use viso_game::schedule::Physics;
use viso_game::{Plugin, PluginBuild};

pub use articulation::{Articulation, MAX_CONTACTS};
pub use components::{
    BALL, CAPSULE, CUBOID, FIXED, FLOATING, Joint, Link, MultibodySettings, PRISMATIC, REVOLUTE,
    SHAPELESS, SPHERICAL, Tendon,
};
pub use contact::StaticShape;
pub use natives::MULTIBODY;
pub use spatial::{M3, Q, V3};

/// The plugin that steps a game's articulations.
#[derive(Debug, Clone, Copy, Default)]
pub struct MultibodyPhysics;

impl Plugin for MultibodyPhysics {
    fn name(&self) -> &str {
        "multibody"
    }

    fn natives(&self) -> &'static [&'static NativeLibrary] {
        &natives::MULTIBODY_LIBRARIES
    }

    fn build(&self, game: &mut PluginBuild<'_>) {
        game.component::<Link>()
            .component::<Joint>()
            .component::<Tendon>()
            .resource(MultibodySettings::default())
            .resource(system::Scratch::default())
            .add_systems(Physics, system::gather_statics)
            .add_systems(Physics, system::step_articulations);
    }

    fn fork(&self) -> Box<dyn Plugin> {
        Box::new(MultibodyPhysics)
    }
}
