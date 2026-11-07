//! Systems: Rust functions whose argument types say what they access, and
//! the typed labels that order them.

use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::any::{Any, TypeId};
use core::fmt;
use core::marker::PhantomData;

use super::access::Access;
use super::param::{ParamItem, Run, SystemParam};
use crate::storage::{Commands, Store};

/// A fault a Rust system reports by returning `Err`. Everything the system
/// did stays: its writes, events and commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemError(pub String);

impl fmt::Display for SystemError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl core::error::Error for SystemError {}

impl From<&str> for SystemError {
    fn from(s: &str) -> SystemError {
        SystemError(s.to_string())
    }
}

impl From<String> for SystemError {
    fn from(s: String) -> SystemError {
        SystemError(s)
    }
}

/// What a system returns: `()` or `Result<(), SystemError>`.
pub trait SystemOutput {
    fn into_result(self) -> Result<(), SystemError>;
}

impl SystemOutput for () {
    fn into_result(self) -> Result<(), SystemError> {
        Ok(())
    }
}

impl SystemOutput for Result<(), SystemError> {
    fn into_result(self) -> Result<(), SystemError> {
        self
    }
}

/// What orders a system: a Rust function item or a `SystemSet` type, or a
/// `.vs` system by its full name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LabelId {
    Type(TypeId, &'static str),
    Vs(String),
}

impl LabelId {
    pub fn of<T: 'static>() -> LabelId {
        LabelId::Type(TypeId::of::<T>(), core::any::type_name::<T>())
    }

    pub fn name(&self) -> &str {
        match self {
            LabelId::Type(_, name) => name,
            LabelId::Vs(name) => name,
        }
    }
}

/// A `.vs` system, by its full name, as an order label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VsSystem(pub &'static str);

/// A set of systems, ordered as one: a unit struct implementing it.
pub trait SystemSet: 'static {}

/// A value naming a label: a function item, a `SystemSet`, a `VsSystem`.
pub trait Label {
    fn label_id(&self) -> LabelId;
}

impl<T: 'static> Label for T {
    fn label_id(&self) -> LabelId {
        match (self as &dyn Any).downcast_ref::<VsSystem>() {
            Some(vs) => LabelId::Vs(vs.0.to_string()),
            None => LabelId::of::<T>(),
        }
    }
}

/// A system the schedule runs.
pub trait System: Send + Sync + 'static {
    fn name(&self) -> &'static str;

    /// Its label: what `after` and `before` name it by.
    fn label(&self) -> LabelId;

    /// Registers what it uses and returns its access set.
    fn init(&mut self, store: &mut Store) -> Access;

    /// # Safety
    ///
    /// The access `init` returned is granted for the call.
    unsafe fn run(&mut self, store: &Store, run: &Run) -> Result<(), SystemError>;

    /// Its command buffer, if it has one.
    fn commands(&mut self) -> Option<&mut Commands>;

    /// A fresh one of the same function, not set up: what a shadow game
    /// runs.
    fn fork(&self) -> Box<dyn System>;
}

/// A function whose arguments are system parameters.
pub trait SystemFn<Marker>: Send + Sync + 'static {
    type Param: SystemParam;
    fn call(&mut self, params: ParamItem<'_, '_, Self::Param>) -> Result<(), SystemError>;
}

macro_rules! system_fns {
    ($($p:ident),*) => {
        impl<Func, Out, $($p: SystemParam),*> SystemFn<fn($($p,)*) -> Out> for Func
        where
            Func: Send + Sync + 'static,
            for<'a> &'a mut Func: FnMut($($p),*) -> Out + FnMut($(ParamItem<'_, '_, $p>),*) -> Out,
            Out: SystemOutput,
        {
            type Param = ($($p,)*);

            #[allow(non_snake_case, clippy::too_many_arguments)]
            fn call(&mut self, params: ParamItem<'_, '_, ($($p,)*)>) -> Result<(), SystemError> {
                fn call<Out, $($p),*>(mut f: impl FnMut($($p),*) -> Out, $($p: $p),*) -> Out {
                    f($($p),*)
                }
                let ($($p,)*) = params;
                call(self, $($p),*).into_result()
            }
        }
    };
}

system_fns!();
system_fns!(A);
system_fns!(A, B);
system_fns!(A, B, C);
system_fns!(A, B, C, D);
system_fns!(A, B, C, D, E);
system_fns!(A, B, C, D, E, F);
system_fns!(A, B, C, D, E, F, G);
system_fns!(A, B, C, D, E, F, G, H);

/// A function system: the function and its parameters' state.
pub struct FnSystem<M, F: SystemFn<M>> {
    f: F,
    state: Option<<F::Param as SystemParam>::State>,
    marker: PhantomData<fn() -> M>,
}

impl<M: 'static, F: SystemFn<M> + Clone> System for FnSystem<M, F> {
    fn name(&self) -> &'static str {
        core::any::type_name::<F>()
    }

    fn label(&self) -> LabelId {
        LabelId::of::<F>()
    }

    fn init(&mut self, store: &mut Store) -> Access {
        let mut access = Access::default();
        self.state = Some(F::Param::init(store, &mut access));
        access
    }

    unsafe fn run(&mut self, store: &Store, run: &Run) -> Result<(), SystemError> {
        let state = self.state.as_mut().expect("an initialized system");
        // SAFETY: the caller's.
        let params = unsafe { F::Param::fetch(state, store, run) };
        self.f.call(params)
    }

    fn commands(&mut self) -> Option<&mut Commands> {
        F::Param::commands(self.state.as_mut()?)
    }

    fn fork(&self) -> Box<dyn System> {
        Box::new(FnSystem::<M, F> {
            f: self.f.clone(),
            state: None,
            marker: PhantomData,
        })
    }
}

/// What becomes a system.
pub trait IntoSystem<M> {
    type System: System;
    fn into_system(self) -> Self::System;
}

impl<M: 'static, F: SystemFn<M> + Clone> IntoSystem<M> for F {
    type System = FnSystem<M, F>;
    fn into_system(self) -> FnSystem<M, F> {
        FnSystem {
            f: self,
            state: None,
            marker: PhantomData,
        }
    }
}

/// A system with its order constraints and sets.
pub struct SystemConfig {
    pub(crate) system: Box<dyn System>,
    pub(crate) after: Vec<LabelId>,
    pub(crate) before: Vec<LabelId>,
    pub(crate) sets: Vec<LabelId>,
    /// The ticks apart it runs, 1 for every tick.
    pub(crate) every: u32,
}

/// What `add_systems` takes: a system, or one with constraints.
pub trait IntoConfig<M>: Sized {
    fn into_config(self) -> SystemConfig;

    /// Runs after what `label` names.
    fn after(self, label: impl Label) -> SystemConfig {
        let mut c = self.into_config();
        c.after.push(label.label_id());
        c
    }

    /// Runs before what `label` names.
    fn before(self, label: impl Label) -> SystemConfig {
        let mut c = self.into_config();
        c.before.push(label.label_id());
        c
    }

    /// Runs one tick in `n` (at least 1): on the ticks where the tick plus
    /// an offset from its name is a multiple of `n`, so systems of one rate
    /// spread over the ticks. A skipped tick runs nothing of it: its next
    /// run's `changed()` reaches back to its last run.
    fn every(self, n: u32) -> SystemConfig {
        let mut c = self.into_config();
        c.every = n.max(1);
        c
    }

    /// Joins set `set`: constraints naming it name this system too.
    fn in_set(self, set: impl SystemSet) -> SystemConfig {
        let mut c = self.into_config();
        c.sets.push(set.label_id());
        c
    }
}

impl<M, S: IntoSystem<M>> IntoConfig<M> for S {
    fn into_config(self) -> SystemConfig {
        SystemConfig {
            system: Box::new(self.into_system()),
            after: Vec::new(),
            before: Vec::new(),
            sets: Vec::new(),
            every: 1,
        }
    }
}

impl IntoConfig<()> for SystemConfig {
    fn into_config(self) -> SystemConfig {
        self
    }
}
