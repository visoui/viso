//! A reloaded build swapped into a running game at the tier the compiler
//! classifies its changes at ([`classify`]).

use std::rc::Rc;

use viso_behavior::Vm;
use viso_behavior::native::Natives;
use viso_dsl::behavior::Program;
use viso_dsl::hotreload::systems::{ReloadTier, SystemsReload, classify};

use crate::{GameError, PhysicsTier, Rebuild, Restored, Scheduler, SystemFault};

/// What [`swap`] did to the running game.
#[derive(Debug, Clone, PartialEq)]
pub struct Swapped {
    /// The tier and changes it swapped by.
    pub reload: SystemsReload,
    /// What a logic or presentation reload carried; `None` for a rebuild or
    /// an unchanged build.
    pub restored: Option<Restored>,
    /// The characters a World Rebuild carried by stable key.
    pub carried: u32,
}

/// Why [`swap`] left the running game as it was.
#[derive(Debug)]
pub enum SwapError {
    /// The candidate's code does not verify or link.
    Build(String),
    /// The candidate's systems could not be created, or its start or smoke
    /// tick faulted.
    Fault(SystemFault),
    /// The game's physics engine does not reach the candidate's determinism
    /// tier (`E9104`).
    Physics(PhysicsTier),
}

impl From<GameError> for SwapError {
    fn from(error: GameError) -> SwapError {
        match error {
            GameError::Fault(fault) => SwapError::Fault(fault),
            GameError::Physics(tier) => SwapError::Physics(tier),
            GameError::Engine(missing) => SwapError::Build(missing.to_string()),
        }
    }
}

impl std::fmt::Display for SwapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SwapError::Build(message) => f.write_str(message),
            SwapError::Fault(fault) => write!(f, "{}", fault.fault),
            SwapError::Physics(tier) => write!(f, "{tier}"),
        }
    }
}

impl std::error::Error for SwapError {}

/// Swaps `candidate` into `game`, which runs `last_good`, at the tier its
/// changes need: nothing for an unchanged build, a reload between frames
/// for a Presentation or Logic change (states carried by identity and
/// schema), and for a start change a World Rebuild in a shadow game that
/// keeps what `keep` says. The candidate links against `natives` with
/// `capabilities` and runs on the game's budget.
///
/// # Errors
///
/// When the candidate does not verify or link, or its systems, start or
/// smoke tick fault: `game` is left as it was.
pub fn swap(
    game: &mut Scheduler,
    last_good: &Program,
    candidate: &Program,
    natives: &Natives,
    capabilities: &[&str],
    keep: Rebuild,
) -> Result<Swapped, SwapError> {
    let reload = classify(last_good, candidate);
    if reload.tier == ReloadTier::Unchanged {
        return Ok(Swapped {
            reload,
            restored: None,
            carried: 0,
        });
    }
    let module = candidate
        .bytecode()
        .map_err(|error| SwapError::Build(format!("the candidate does not verify: {error}")))?;
    let mut vm = Vm::new(Rc::new(module), game.budget());
    vm.link(natives, capabilities)
        .map_err(|error| SwapError::Build(format!("the candidate does not link: {error}")))?;
    let (restored, carried) = if reload.tier == ReloadTier::WorldRebuild {
        (None, game.rebuild(vm, keep)?)
    } else {
        (Some(game.reload(vm)?), 0)
    };
    Ok(Swapped {
        reload,
        restored,
        carried,
    })
}
