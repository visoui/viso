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
//! runs unchanged.

mod convert;
mod server;

use viso_game::{Plugin, PluginBuild};

pub use server::Rigid;

/// The plugin that steps a game's world with [`Rigid`].
#[derive(Debug, Default, Clone, Copy)]
pub struct RigidPhysics;

impl Plugin for RigidPhysics {
    fn name(&self) -> &str {
        "rigid"
    }

    fn saves(&self) -> viso_game::Saves {
        viso_game::Saves::Never
    }

    fn build(&self, game: &mut PluginBuild<'_>) {
        game.physics(Box::new(Rigid::new()));
    }

    fn fork(&self) -> Box<dyn Plugin> {
        Box::new(RigidPhysics)
    }
}
