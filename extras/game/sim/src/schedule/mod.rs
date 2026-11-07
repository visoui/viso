//! Systems on the paged store: function systems whose argument types are
//! their access sets, each phase's order and batches, and the run.
//!
//! In a phase, systems that conflict run in `system_order`; the others run
//! side by side in batches. Writes go in place, each datum has one writer
//! order, so the result is that of a serial run on any thread count.
//! Structural commands commit at the phase's commit point, in
//! `system_order`.

mod access;
mod param;
mod plan;
mod query;
mod run;
mod system;

#[cfg(test)]
mod tests;

pub use access::{Access, Conflict};
pub use param::{EventWriter, Events, ParamItem, Res, ResMut, Run, SystemParam};
pub use plan::{Cycle, Plan, Wait, order, plan};
pub use query::{
    AllRegions, Changed, Mut, Page, Query, QueryData, QueryFilter, QueryIter, QueryState, ReadOnly,
    With, Without,
};
pub(crate) use run::SpanName;
pub use run::{
    Collision, Fault, FixedUpdate, PhaseLabel, Physics, PostPhysics, PrePhysics, Schedule,
    ScheduleError, Startup,
};
pub use system::{
    FnSystem, IntoConfig, IntoSystem, Label, LabelId, System, SystemConfig, SystemError, SystemFn,
    SystemOutput, SystemSet, VsSystem,
};
