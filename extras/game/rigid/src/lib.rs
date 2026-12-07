//! Rigid-body physics for a game: Box3D (`viso-box3d`) as a server behind
//! the game's physics contract.
//!
//! [`Rigid`] owns its bodies, islands, contact graph and sleep state. The
//! body components are requests: it reads `Body`, `Collider`, `Transform`,
//! `Velocity` and `Character` on the pages stamped since its last step, and
//! writes back `Transform` and `Velocity` for the bodies the step moved, so
//! a sleeping body costs it a page stamp per tick. Static cells become
//! static bodies, made and dropped with their cells. A character is a
//! kinematic capsule the plane-solving mover walks through the rigid world.
//!
//! A host installs it with [`RigidPhysics`], or starts a game on it with
//! `Scheduler::with_physics(vm, seed, Box::new(Rigid::new()))`; the `.vs`
//! runs unchanged. [`PlanarPhysics`] installs it for a flat world
//! ([`Rigid::planar`]): the 2D server of a side view, its bodies moving in
//! the `x`–`y` plane and turning about `z`.
//!
//! A one-way collider (`Collider.one_way`, `Bundle.one_way()`, a tilemap's
//! one-way tiles) stops only what comes down onto its top, its top and
//! "down" along its body's own up (local `+y`, turned with the body): a
//! contact with one is dropped before the solver unless it pushes the other
//! body off the top along that up, and the mover walks through one unless
//! its feet come down onto it.

mod convert;
mod save;
mod server;

use viso_game::{Plugin, PluginBuild};

pub use server::{Rigid, default_workers};

/// The plugin that steps a game's world with [`Rigid`].
#[derive(Debug, Default, Clone, Copy)]
pub struct RigidPhysics;

impl Plugin for RigidPhysics {
    fn name(&self) -> &str {
        "rigid"
    }

    fn build(&self, game: &mut PluginBuild<'_>) {
        game.physics(Box::new(Rigid::new()));
    }

    fn fork(&self) -> Box<dyn Plugin> {
        Box::new(RigidPhysics)
    }
}

/// The plugin that steps a game's flat world with [`Rigid::planar`].
#[derive(Debug, Default, Clone, Copy)]
pub struct PlanarPhysics;

impl Plugin for PlanarPhysics {
    fn name(&self) -> &str {
        "planar"
    }

    fn build(&self, game: &mut PluginBuild<'_>) {
        game.physics(Box::new(Rigid::planar()));
    }

    fn fork(&self) -> Box<dyn Plugin> {
        Box::new(PlanarPhysics)
    }
}
