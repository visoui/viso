//! System parameters: what a function system asks for by its argument
//! types, and so its access set.
// The impls spell out the trait's lifetimes.
#![allow(clippy::needless_lifetimes)]

use alloc::sync::Arc;
use core::marker::PhantomData;

use super::access::Access;
use super::query::{Query, QueryData, QueryFilter, QueryState};
use crate::pool::Pool as Workers;
use crate::storage::event::EventQueue;
use crate::storage::page::Pool;
use crate::storage::store::ResourceSlot;
use crate::storage::{Commands, Component, EventId, Resource, ResourceId, Stamp, Store};

/// One run of a system: the stamp its writes take, and the stamp of its
/// previous run, after which `Changed` looks ([`Run::NEVER`] on the first).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Run {
    pub tick: u64,
    pub stamp: Stamp,
    pub since: Stamp,
    /// The pool, when the system runs alone in its batch: what
    /// `par_pages` spreads over. Null otherwise.
    pub(crate) pool: *const Workers,
    /// The phase and place its stamps take, at any tick.
    pub phase: u8,
    pub order: u16,
    /// It runs one tick in `every`, spread by `offset`, which spreads the
    /// regions its queries yield on reduced ticks too.
    pub every: u32,
    pub offset: u32,
    /// The tick of its first run, `None` before it.
    pub first: Option<u64>,
}

// SAFETY: the pool is `Sync` and outlives every run that names it.
unsafe impl Send for Run {}
// SAFETY: as above.
unsafe impl Sync for Run {}

impl Run {
    /// The `since` of a system's first run: everything is new to it.
    pub const NEVER: Stamp = Stamp(u64::MAX);

    /// A run at `tick` and stamp `stamp` of a system that runs every tick,
    /// its first; for a test or a tool.
    pub fn at(tick: u64, stamp: Stamp) -> Run {
        Run {
            tick,
            stamp,
            since: Run::NEVER,
            pool: core::ptr::null(),
            phase: 0,
            order: 0,
            every: 1,
            offset: 0,
            first: None,
        }
    }

    /// The stamp its run at `tick` takes, before any later write moves it.
    pub fn stamp_at(&self, tick: u64) -> Stamp {
        Stamp::at(tick, self.phase, self.order)
    }

    /// The last tick before `tick` it ran on, since its first.
    pub fn due_before(&self, tick: u64) -> Option<u64> {
        let first = self.first?;
        let every = u64::from(self.every.max(1));
        let t = tick.checked_sub(1)?;
        let t = t.checked_sub((t + u64::from(self.offset)) % every)?;
        (t >= first).then_some(t)
    }
}

/// A system's argument.
///
/// # Safety
///
/// `fetch` touches only what `init` put in the access set.
pub unsafe trait SystemParam {
    type State: Send + Sync + 'static;
    type Item<'w, 's>;

    fn init(store: &mut Store, access: &mut Access) -> Self::State;

    /// # Safety
    ///
    /// The access `init` declared is granted for `'w`.
    unsafe fn fetch<'w, 's>(
        state: &'s mut Self::State,
        store: &'w Store,
        run: &Run,
    ) -> Self::Item<'w, 's>;

    /// Its command buffer, which commits at the phase's commit point.
    fn commands(_state: &mut Self::State) -> Option<&mut Commands> {
        None
    }
}

/// The item a parameter type gives a run.
pub type ParamItem<'w, 's, P> = <P as SystemParam>::Item<'w, 's>;

// SAFETY: it reads nothing of the store: the run itself, its tick.
unsafe impl SystemParam for Run {
    type State = ();
    type Item<'w, 's> = Run;

    fn init(_: &mut Store, _: &mut Access) {}

    unsafe fn fetch<'w, 's>(_: &'s mut (), _: &'w Store, run: &Run) -> Run {
        *run
    }
}

// SAFETY: the query's access is its data's and filter's.
unsafe impl<D: QueryData + 'static, F: QueryFilter + 'static> SystemParam for Query<'_, '_, D, F> {
    type State = QueryState<D, F>;
    type Item<'w, 's> = Query<'w, 's, D, F>;

    fn init(store: &mut Store, access: &mut Access) -> QueryState<D, F> {
        QueryState::new(store, access)
    }

    unsafe fn fetch<'w, 's>(
        state: &'s mut QueryState<D, F>,
        store: &'w Store,
        run: &Run,
    ) -> Query<'w, 's, D, F> {
        state.update(store);
        state.select(store, run);
        // SAFETY: the caller's.
        unsafe { Query::new(store, state, run.stamp, run.since, run.pool) }
    }
}

fn slot<R: Resource>(
    store: &Store,
    id: ResourceId,
) -> &crate::storage::cell::WriteCell<Option<ResourceSlot>> {
    store
        .resources
        .get(id.0 as usize)
        .filter(|c| c.get().is_some())
        .unwrap_or_else(|| panic!("resource `{}` is not inserted", R::NAME))
}

/// A resource, read.
pub struct Res<'w, R> {
    value: &'w R,
    stamp: Stamp,
}

impl<R> Res<'_, R> {
    /// When it was last written.
    pub fn stamp(&self) -> Stamp {
        self.stamp
    }
}

impl<R> core::ops::Deref for Res<'_, R> {
    type Target = R;
    fn deref(&self) -> &R {
        self.value
    }
}

// SAFETY: reads `R`, which `init` declares.
unsafe impl<R: Resource> SystemParam for Res<'_, R> {
    type State = ResourceId;
    type Item<'w, 's> = Res<'w, R>;

    fn init(store: &mut Store, access: &mut Access) -> ResourceId {
        let r = store.register_resource::<R>();
        access.read_resource(r);
        r
    }

    unsafe fn fetch<'w, 's>(r: &'s mut ResourceId, store: &'w Store, _: &Run) -> Res<'w, R> {
        let slot = slot::<R>(store, *r).get().as_ref().expect("inserted");
        Res {
            value: slot.value.downcast_ref().expect("a resource of its type"),
            stamp: slot.stamp,
        }
    }
}

/// A resource for a write: stamped, and copied first if another revision
/// shares it, on the first write through it.
pub struct ResMut<'w, R> {
    slot: &'w mut ResourceSlot,
    stamp: Stamp,
    /// Whether it gave its value out for a write: the first such gives the
    /// slot a new generation.
    written: bool,
    ty: PhantomData<R>,
}

impl<R: Resource> core::ops::Deref for ResMut<'_, R> {
    type Target = R;
    fn deref(&self) -> &R {
        self.slot
            .value
            .downcast_ref()
            .expect("a resource of its type")
    }
}

impl<R: Resource> core::ops::DerefMut for ResMut<'_, R> {
    fn deref_mut(&mut self) -> &mut R {
        let slot = &mut *self.slot;
        slot.stamp = self.stamp;
        *slot.hash.get_mut() = 0;
        if !self.written {
            self.written = true;
            slot.generation = crate::storage::store::next_generation();
        }
        if Arc::get_mut(&mut slot.value).is_none() {
            let copy: R = slot
                .value
                .downcast_ref::<R>()
                .expect("a resource of its type")
                .clone();
            slot.value = Arc::new(copy);
        }
        Arc::get_mut(&mut slot.value)
            .and_then(|v| v.downcast_mut())
            .expect("a unique resource of its type")
    }
}

// SAFETY: writes `R`, which `init` declares.
unsafe impl<R: Resource> SystemParam for ResMut<'_, R> {
    type State = ResourceId;
    type Item<'w, 's> = ResMut<'w, R>;

    fn init(store: &mut Store, access: &mut Access) -> ResourceId {
        let r = store.register_resource::<R>();
        access.write_resource(r);
        r
    }

    unsafe fn fetch<'w, 's>(r: &'s mut ResourceId, store: &'w Store, run: &Run) -> ResMut<'w, R> {
        // SAFETY: the access grants `R` to this system alone.
        let slot = unsafe { slot::<R>(store, *r).write() };
        ResMut {
            slot: slot.as_mut().expect("inserted"),
            stamp: run.stamp,
            written: false,
            ty: PhantomData,
        }
    }
}

// SAFETY: the buffer is the system's own; structure waits for the commit.
unsafe impl SystemParam for &mut Commands {
    type State = Commands;
    type Item<'w, 's> = &'s mut Commands;

    fn init(store: &mut Store, access: &mut Access) -> Commands {
        access.structure();
        store.commands(0)
    }

    unsafe fn fetch<'w, 's>(cmds: &'s mut Commands, store: &'w Store, _: &Run) -> &'s mut Commands {
        if !Arc::ptr_eq(&cmds.registry, &store.registry) {
            cmds.registry = store.registry.clone();
        }
        cmds
    }

    fn commands(cmds: &mut Commands) -> Option<&mut Commands> {
        Some(cmds)
    }
}

/// Sends events of type `E`, stamped with the run's stamp.
pub struct EventWriter<'w, E> {
    queue: &'w mut EventQueue,
    pool: &'w Pool,
    stamp: Stamp,
    ty: PhantomData<E>,
}

impl<E: Component> EventWriter<'_, E> {
    pub fn send(&mut self, event: E) {
        let dst = self.queue.push(self.pool, self.stamp);
        // SAFETY: room for a record of `E`, aligned.
        unsafe { dst.cast::<E>().write(event) };
    }
}

fn event<E: Component>(store: &mut Store) -> EventId {
    store
        .register_event::<E>()
        .unwrap_or_else(|e| panic!("{e}"))
}

// SAFETY: sends `E`, which `init` declares.
unsafe impl<E: Component> SystemParam for EventWriter<'_, E> {
    type State = EventId;
    type Item<'w, 's> = EventWriter<'w, E>;

    fn init(store: &mut Store, access: &mut Access) -> EventId {
        let e = event::<E>(store);
        access.send_events(e);
        e
    }

    unsafe fn fetch<'w, 's>(e: &'s mut EventId, store: &'w Store, run: &Run) -> EventWriter<'w, E> {
        EventWriter {
            // SAFETY: the access grants `E`'s queue to this system alone.
            queue: unsafe { store.events[e.0 as usize].write() },
            pool: &store.pool,
            stamp: run.stamp,
            ty: PhantomData,
        }
    }
}

/// The events of type `E` sent since the system last read them, oldest
/// first.
pub struct Events<'w, E> {
    queue: &'w EventQueue,
    after: Stamp,
    ty: PhantomData<E>,
}

impl<'w, E: Component> Events<'w, E> {
    pub fn iter(&self) -> impl Iterator<Item = &'w E> + 'w {
        // SAFETY: each record is a written `E`, aligned.
        self.queue
            .since(self.after)
            .map(|(_, p)| unsafe { &*p.cast::<E>() })
    }

    /// The events with their stamps.
    pub fn stamped(&self) -> impl Iterator<Item = (Stamp, &'w E)> + 'w {
        // SAFETY: as above.
        self.queue
            .since(self.after)
            .map(|(s, p)| (s, unsafe { &*p.cast::<E>() }))
    }
}

// SAFETY: reads `E`'s queue, which `init` declares.
unsafe impl<E: Component> SystemParam for Events<'_, E> {
    /// The event type.
    type State = EventId;
    type Item<'w, 's> = Events<'w, E>;

    fn init(store: &mut Store, access: &mut Access) -> EventId {
        let e = event::<E>(store);
        access.read_events(e);
        e
    }

    unsafe fn fetch<'w, 's>(state: &'s mut EventId, store: &'w Store, run: &Run) -> Events<'w, E> {
        // From its run before, as its queries look: a function of the tick,
        // so a tick run again reads what it read.
        let after = match run.since {
            Run::NEVER => Stamp(0),
            since => since,
        };
        Events {
            queue: store.events[state.0 as usize].get(),
            after,
            ty: PhantomData,
        }
    }
}

macro_rules! params {
    ($($name:ident $i:tt),*) => {
        // SAFETY: each part touches what its `init` declares.
        #[allow(unused_variables, unused_unsafe, clippy::unused_unit)]
        unsafe impl<$($name: SystemParam),*> SystemParam for ($($name,)*) {
            type State = ($($name::State,)*);
            type Item<'w, 's> = ($($name::Item<'w, 's>,)*);

            fn init(store: &mut Store, access: &mut Access) -> Self::State {
                // Each parameter on its own, so a clash between two is seen.
                ($({
                    let mut part = Access::default();
                    let state = $name::init(store, &mut part);
                    access.extend_part(&part);
                    state
                },)*)
            }

            #[allow(unused_variables)]
            unsafe fn fetch<'w, 's>(state: &'s mut Self::State, store: &'w Store, run: &Run) -> Self::Item<'w, 's> {
                // SAFETY: the caller's, part by part.
                unsafe { ($($name::fetch(&mut state.$i, store, run),)*) }
            }

            #[allow(unused_variables)]
            fn commands(state: &mut Self::State) -> Option<&mut Commands> {
                $(if let Some(c) = $name::commands(&mut state.$i) {
                    return Some(c);
                })*
                None
            }
        }
    };
}

params!();
params!(A 0);
params!(A 0, B 1);
params!(A 0, B 1, C 2);
params!(A 0, B 1, C 2, D 3);
params!(A 0, B 1, C 2, D 3, E 4);
params!(A 0, B 1, C 2, D 3, E 4, F 5);
params!(A 0, B 1, C 2, D 3, E 4, F 5, G 6);
params!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7);
