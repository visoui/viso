//! The frame's state flush: the pending writes fanned through every reactor
//! downstream of state, repeated until no reactor writes more.
//!
//! One round drains the pending set once and runs, in order, the memo-gated
//! derivations, the direct bindings, the structure hooks and the
//! semantic-state projections, and queues the effects it woke. Effects run
//! once per frame after `Submit` ([`run_effects`]); what they write is the
//! next frame's transaction. A structure hook may write a cell while it
//! mounts (a region's instance state), so the flush runs another round over
//! those writes in the same frame; the frame settles when a round leaves
//! nothing pending. A round whose writes keep causing writes is a reactive
//! cycle: past [`SETTLE_ROUNDS`] the flush stops and drops what is still
//! pending, so a cycle costs a bounded amount of one frame rather than every
//! frame after it.
//!
//! A layout then settles the adaptive environment against the boxes it placed:
//! a value that moved wakes its readers, the states they write settle, and the
//! tree lays out again, until no anchor moves. A structure that keeps moving
//! the constraints that select it is an adaptive cycle: past
//! [`ADAPTIVE_ROUNDS`] the frame keeps the last structure.

use crate::binding::BindingTable;
use crate::component::NodeStore;
use crate::node::NodeId;
use crate::reactive::{ComputedStore, CycleEffect, EffectStore, SemanticProjector};
use crate::state::{StateId, StateStore};
use crate::structure::run_structure_hooks;
use crate::virtual_list::VirtualLists;

/// How many rounds one frame's flush runs before it stops as a reactive cycle.
pub const SETTLE_ROUNDS: u32 = 16;

/// How many layouts one frame's adaptive settle runs before it stops as an
/// adaptive cycle.
pub const ADAPTIVE_ROUNDS: u32 = 8;

/// A frame whose flush did not settle within [`SETTLE_ROUNDS`] rounds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReactiveCycle {
    /// How many written cells were still pending, and were dropped, when the
    /// flush stopped. Their values stay written; only the reactions to them
    /// do not run.
    pub dropped: usize,
    /// The dropped cells, the chain's last writes; for a cycle across
    /// frames, the cells effects wrote that woke the cut effects.
    pub cells: Vec<StateId>,
    /// Whether effects kept waking each other frame after frame, rather than
    /// one frame's flush not settling: the effects were cut, nothing dropped.
    pub across_frames: bool,
    /// The effects those cells would have run again: the effects on the
    /// chain.
    pub effects: Vec<CycleEffect>,
}

impl ReactiveCycle {
    /// The diagnostic code of a reactive cycle.
    pub const CODE: &'static str = "E4202";
}

impl ReactiveCycle {
    /// The nodes the chain's effects are mounted on, each once.
    pub fn effect_nodes(&self) -> Vec<NodeId> {
        let mut nodes = Vec::with_capacity(self.effects.len());
        for effect in &self.effects {
            if !nodes.contains(&effect.node) {
                nodes.push(effect.node);
            }
        }
        nodes
    }
}

impl std::fmt::Display for ReactiveCycle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.across_frames {
            return write!(
                f,
                "{}: effects kept waking each other for {SETTLE_ROUNDS} frames through \
                 cell(s) {:?}; stopped the effects of nodes {:?}",
                Self::CODE,
                self.cells,
                self.effect_nodes()
            );
        }
        write!(
            f,
            "{}: state writes did not settle within {SETTLE_ROUNDS} rounds; \
             dropped the changes of {} cell(s) {:?}",
            Self::CODE,
            self.dropped,
            self.cells
        )?;
        if !self.effects.is_empty() {
            write!(
                f,
                ", which re-run the effects of nodes {:?}",
                self.effect_nodes()
            )?;
        }
        Ok(())
    }
}

/// Flushes the pending state writes, and queues the effects builds registered,
/// until they settle and returns how many rounds ran: `0` for a frame with
/// nothing pending, which touches nothing.
/// `changed` is reused scratch for each round's drained set, left empty.
/// The frame clients write what their frame changed first.
///
/// Each round runs, over the cells written since the last:
///
/// 1. the derivations, first, so a memo-gated re-evaluation dirties its node
///    or writes its cell only when its value changed, before Measure/Layout
///    (those builds made since the last round are adopted first, and a cell
///    one writes wakes what reads it in the next round);
/// 2. the direct bindings, turning each changed cell into targeted node
///    dirtying through the compiled static and dynamic-script edges;
/// 3. the structure hooks, after the bindings so a node a hook frees has taken
///    its marks;
/// 4. the semantic-state projections, writing each node's `semantic_state`;
/// 5. the effects: those mounted since the last round, then those whose
///    dependencies changed, are queued for [`run_effects`]; none runs here.
///
/// # Errors
///
/// A [`ReactiveCycle`] when round [`SETTLE_ROUNDS`] still leaves writes
/// pending; they are dropped.
#[allow(clippy::too_many_arguments)]
pub fn settle_states(
    store: &mut NodeStore,
    states: &mut StateStore,
    bindings: &mut BindingTable,
    computeds: &mut ComputedStore,
    projectors: &mut SemanticProjector,
    effects: &mut EffectStore,
    lists: &mut VirtualLists,
    changed: &mut Vec<StateId>,
) -> Result<u32, ReactiveCycle> {
    let mut rounds = 0;
    store.sync_interactions(states);
    store.settle_frame_clients(states);
    while states.has_pending()
        || store.has_pending_effects()
        || store.has_pending_projections()
        || states.has_derived()
    {
        // The derivations built since the last round take on what they read,
        // their cells what a write since moved them to.
        computeds.adopt(states);
        changed.clear();
        states.take_pending(changed);
        if rounds == SETTLE_ROUNDS {
            let cells = std::mem::take(changed);
            let mut chain = Vec::new();
            effects.woken_by(&cells, &mut chain);
            return Err(ReactiveCycle {
                dropped: cells.len(),
                cells,
                effects: chain,
                across_frames: false,
            });
        }
        rounds += 1;
        computeds.wake_computed(changed, states, store);
        store.hold_turns();
        store.flush_state_transactions(changed, bindings);
        run_structure_hooks(store, states, bindings, effects, lists, changed);
        store.start_held_turns();
        projectors.wake(changed, states, store);
        projectors.adopt(states, store);
        // The effects the commit mounted queue first, then those it woke;
        // they run after the frame presents (`run_effects`).
        effects.adopt(store);
        effects.wake(changed);
        // A state a hook or a projection set this round (a tab it selected)
        // restyles its node in the next.
        store.sync_interactions(states);
    }
    // The instances whose last node the round freed release their blocks,
    // and the projections of the nodes it freed go.
    bindings.collect(store, states);
    projectors.sweep(store);
    computeds.sweep(states);
    states.controls.settle();
    changed.clear();
    Ok(rounds)
}

/// What a frame's [`run_effects`] did.
#[derive(Debug, Default)]
pub struct EffectsRan {
    /// How many effects ran.
    pub ran: u32,
    /// Whether writes, newly registered effects or effects whose gate asked
    /// again wait for the next frame, which the caller schedules.
    pub pending: bool,
    /// The effects cut because they kept waking each other frame after frame:
    /// a reactive cycle across frames. Their last writes stand.
    pub cycle: Option<ReactiveCycle>,
}

/// The frame's `RunEffects` phase, after `Submit`: runs the effects the
/// frame's flush queued, once each, then hands the tasks their bodies spawned
/// or cancelled to the node store. What they write stays pending for the next
/// frame's flush.
pub fn run_effects(
    store: &mut NodeStore,
    states: &mut StateStore,
    effects: &mut EffectStore,
) -> EffectsRan {
    let mut done = EffectsRan::default();
    // The effects of nodes a build freed out of the store's reach go first,
    // so none of them runs for a node that is gone.
    effects.cancel_orphans(store);
    // Run even with nothing queued: an empty run ends the last frame's effect
    // chain.
    let queued = effects.has_queued();
    done.ran = effects.run_queued(states);
    if queued {
        let tasks = effects.take_task_ops();
        if !tasks.is_empty() {
            store.apply_owned_task_ops(tasks);
        }
        let (mut cut, mut cells) = (Vec::new(), Vec::new());
        effects.take_cycles(&mut cut, &mut cells);
        if !cut.is_empty() {
            done.cycle = Some(ReactiveCycle {
                dropped: 0,
                cells,
                effects: cut,
                across_frames: true,
            });
        }
    }
    done.pending = states.has_pending() || store.has_pending_effects() || effects.has_queued();
    done
}

/// A frame whose layout did not settle the adaptive environment within
/// [`ADAPTIVE_ROUNDS`] layouts: the structure the environment selects keeps
/// moving the constraints that select it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdaptiveCycle {
    /// How many environment cells the last settle raised, and were dropped.
    /// The anchors hold their new values; only the reactions to them do not
    /// run, so the frame keeps its last structure.
    pub dropped: usize,
}

impl AdaptiveCycle {
    /// The diagnostic code of an adaptive cycle.
    pub const CODE: &'static str = "E4204";
}

impl std::fmt::Display for AdaptiveCycle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}: the adaptive environment did not settle within {ADAPTIVE_ROUNDS} \
             layouts; kept the last structure and dropped the changes of {} cell(s)",
            Self::CODE,
            self.dropped
        )
    }
}

/// Why a frame's layout stopped before it settled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unsettled {
    /// A state flush inside the settle did not settle.
    Reactive(ReactiveCycle),
    /// The environment did not settle.
    Adaptive(AdaptiveCycle),
}

impl std::fmt::Display for Unsettled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unsettled::Reactive(cycle) => cycle.fmt(f),
            Unsettled::Adaptive(cycle) => cycle.fmt(f),
        }
    }
}

/// Settles the adaptive environment against the layout that just ran: pads
/// every avoiding region by what the system now covers of it, then resolves
/// every anchor, and while either moves something, settles the states it
/// wakes and lays out again through `relayout`, which returns whether it
/// placed anything. Anchors resolve only once the regions hold still, so they
/// read the boxes the frame presents. `laid_out` is whether the layout before
/// the call placed anything; a frame that placed nothing and changed no
/// environment input resolves nothing. Returns how many layouts it ran.
#[allow(clippy::too_many_arguments)]
pub fn settle_adaptive(
    store: &mut NodeStore,
    states: &mut StateStore,
    bindings: &mut BindingTable,
    computeds: &mut ComputedStore,
    projectors: &mut SemanticProjector,
    effects: &mut EffectStore,
    lists: &mut VirtualLists,
    changed: &mut Vec<StateId>,
    mut laid_out: bool,
    mut relayout: impl FnMut(&mut NodeStore) -> bool,
) -> Result<u32, Unsettled> {
    let mut rounds = 0;
    while laid_out || states.env().unsettled() {
        let padded = states.pad_avoiding(store);
        let moved = !padded && states.settle_env(store);
        if !padded && !moved {
            break;
        }
        if rounds == ADAPTIVE_ROUNDS {
            changed.clear();
            states.take_pending(changed);
            let dropped = changed.len();
            changed.clear();
            return Err(Unsettled::Adaptive(AdaptiveCycle { dropped }));
        }
        rounds += 1;
        if moved {
            settle_states(
                store, states, bindings, computeds, projectors, effects, lists, changed,
            )
            .map_err(Unsettled::Reactive)?;
        }
        laid_out = relayout(store);
    }
    Ok(rounds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adaptive::{AnchorId, Avoid, EnvField, SizeClass};
    use crate::component::{BuildCx, FlexStyle, LeafStyle};
    use crate::dirty::DirtyClass;
    use crate::layout::{Axis, Inset, Length, Sizing};
    use crate::node::NodeId;
    use crate::reactive::EffectOrigin;
    use crate::state::StateValue;
    use viso_render::Rect;

    #[derive(Default)]
    struct Stores {
        store: NodeStore,
        states: StateStore,
        bindings: BindingTable,
        computeds: ComputedStore,
        projectors: SemanticProjector,
        effects: EffectStore,
        changed: Vec<StateId>,
    }

    impl Stores {
        fn settle(&mut self) -> Result<u32, ReactiveCycle> {
            settle_states(
                &mut self.store,
                &mut self.states,
                &mut self.bindings,
                &mut self.computeds,
                &mut self.projectors,
                &mut self.effects,
                &mut crate::virtual_list::VirtualLists::new(),
                &mut self.changed,
            )
        }

        /// One frame's flush, then its `RunEffects` phase.
        fn frame(&mut self) -> (u32, EffectsRan) {
            let rounds = self.settle().expect("settles");
            (
                rounds,
                run_effects(&mut self.store, &mut self.states, &mut self.effects),
            )
        }
    }

    fn int(states: &StateStore, id: StateId) -> i32 {
        match states.get(id) {
            Some(StateValue::Int(n)) => n,
            other => panic!("an int cell, not {other:?}"),
        }
    }

    #[test]
    fn a_registered_effect_runs_after_the_frame_and_its_writes_are_the_next_frames() {
        let mut stores = Stores::default();
        let count = stores.states.alloc(StateValue::Int(3));
        let doubled = stores.states.alloc(StateValue::Int(0));
        let root = BuildCx::new(&mut stores.store)
            .leaf(LeafStyle::default())
            .id();
        let mut last = None;
        stores.store.add_effect(
            root,
            move |cx| {
                let now = cx.get(count);
                last.replace(now) != Some(now)
            },
            move |cx| {
                let Some(StateValue::Int(n)) = cx.get(count) else {
                    return None;
                };
                cx.set(doubled, StateValue::Int(n * 2));
                None
            },
        );
        assert!(stores.store.has_pending_effects());
        // The flush only queues the mounted effect; it runs after the frame,
        // and its write waits for the next frame's flush.
        assert_eq!(stores.settle(), Ok(1));
        assert_eq!(int(&stores.states, doubled), 0, "not run inside the flush");
        let done = run_effects(&mut stores.store, &mut stores.states, &mut stores.effects);
        assert_eq!((done.ran, done.pending), (1, true));
        assert_eq!(int(&stores.states, doubled), 6);
        assert_eq!(
            stores.frame().1.ran,
            0,
            "the write flushes; nothing re-runs"
        );
        assert!(!stores.store.has_pending_effects());

        stores.states.set(count, StateValue::Int(4));
        let (_, done) = stores.frame();
        assert_eq!(done.ran, 1);
        assert_eq!(int(&stores.states, doubled), 8);
        let (_, done) = stores.frame();
        assert!(!done.pending, "the frame after settles");
    }

    #[test]
    fn an_effect_feeding_itself_is_cut_after_a_chain_of_frames() {
        let mut stores = Stores::default();
        let count = stores.states.alloc(StateValue::Int(0));
        let root = BuildCx::new(&mut stores.store)
            .leaf(LeafStyle::default())
            .id();
        stores.store.add_effect_from(
            root,
            EffectOrigin(7),
            move |cx| cx.get(count).is_some(),
            move |cx| {
                if let Some(StateValue::Int(n)) = cx.get(count) {
                    cx.set(count, StateValue::Int(n + 1));
                }
                None
            },
        );
        // The mount run is not a chain; each frame after runs it only because
        // it wrote what it reads, until the chain reaches the bound.
        let mut frames = 0;
        let cycle = loop {
            frames += 1;
            assert!(frames <= SETTLE_ROUNDS + 2, "the chain is bounded");
            let (_, done) = stores.frame();
            if let Some(cycle) = done.cycle {
                break cycle;
            }
            assert!(done.pending);
        };
        assert_eq!(ReactiveCycle::CODE, "E4202");
        let effect = CycleEffect {
            node: root,
            origin: EffectOrigin(7),
        };
        assert_eq!(
            cycle.effects,
            [effect],
            "the cycle names the effect's origin"
        );
        assert!(cycle.across_frames);
        assert_eq!(cycle.cells, [count], "the cell the effect feeds itself");
        assert!(
            cycle.to_string().contains("kept waking each other"),
            "{cycle}"
        );
        assert_eq!(int(&stores.states, count), SETTLE_ROUNDS as i32);
        // Cut, it stays quiet: the last write flushes and nothing runs.
        let (_, done) = stores.frame();
        assert_eq!((done.ran, done.pending), (0, false));

        // A write from outside the effects starts it again, as a fresh chain.
        stores.states.set(count, StateValue::Int(0));
        let (_, done) = stores.frame();
        assert_eq!(done.ran, 1);
        assert!(done.cycle.is_none());
    }

    #[test]
    fn a_pipeline_a_handler_drives_every_frame_is_no_cycle() {
        let mut stores = Stores::default();
        let drag = stores.states.alloc(StateValue::Int(0));
        let snapped = stores.states.alloc(StateValue::Int(0));
        let shown = stores.states.alloc(StateValue::Int(0));
        let root = BuildCx::new(&mut stores.store)
            .leaf(LeafStyle::default())
            .id();
        stores.store.add_effect_from(
            root,
            EffectOrigin(1),
            move |cx| cx.get(drag).is_some(),
            move |cx| {
                if let Some(StateValue::Int(n)) = cx.get(drag) {
                    cx.set(snapped, StateValue::Int(n / 2 * 2));
                }
                None
            },
        );
        stores.store.add_effect_from(
            root,
            EffectOrigin(2),
            move |cx| cx.get(snapped).is_some(),
            move |cx| {
                if let Some(StateValue::Int(n)) = cx.get(snapped) {
                    cx.set(shown, StateValue::Int(n + 1));
                }
                None
            },
        );
        // A drag writes every frame, well past the chain bound: each frame
        // the first effect snaps it and the second shows the snap.
        for x in 1..=(SETTLE_ROUNDS as i32 * 3) {
            stores.states.set(drag, StateValue::Int(x * 2));
            let (_, done) = stores.frame();
            assert!(done.cycle.is_none(), "frame {x} cut a pipeline");
        }
        stores.frame();
        assert_eq!(int(&stores.states, shown), SETTLE_ROUNDS as i32 * 6 + 1);
    }

    #[test]
    fn an_effect_of_a_node_freed_before_the_flush_never_runs() {
        let mut stores = Stores::default();
        let root = BuildCx::new(&mut stores.store)
            .leaf(LeafStyle::default())
            .id();
        let ran = std::rc::Rc::new(std::cell::Cell::new(false));
        let seen = std::rc::Rc::clone(&ran);
        stores.store.add_effect(
            root,
            |_| true,
            move |_| {
                seen.set(true);
                None
            },
        );
        stores
            .store
            .free_tree(root, &mut stores.effects, &mut Vec::new());
        assert_eq!(stores.settle(), Ok(1));
        assert!(!ran.get());
    }

    /// A 1000dp row holding a filling column with an adaptive scope inside,
    /// and a content-sized column whose 10dp-high leaf a hook resizes by the
    /// scope's class: `width` maps each class to the leaf's width.
    struct Squeeze {
        root: NodeId,
        surface: Rect,
        scratch: Vec<u32>,
        redo: Vec<NodeId>,
        anchor: AnchorId,
    }

    impl Squeeze {
        fn new(stores: &mut Stores, start: f32, width: fn(SizeClass) -> f32) -> Squeeze {
            let column = |size| FlexStyle {
                axis: Axis::Column,
                size,
                ..Default::default()
            };
            let (mut scope, mut inner, mut leaf) = (None, None, None);
            let root = {
                let mut cx = BuildCx::new(&mut stores.store);
                cx.flex(
                    FlexStyle {
                        size: Sizing::fixed(1000.0, 100.0),
                        ..Default::default()
                    },
                    |cx| {
                        cx.flex(column(Sizing::fill()), |cx| {
                            scope = Some(
                                cx.flex(column(Sizing::fill()), |cx| {
                                    inner = Some(
                                        cx.leaf(LeafStyle {
                                            size: Sizing::fixed(10.0, 10.0),
                                            ..Default::default()
                                        })
                                        .id(),
                                    );
                                })
                                .id(),
                            );
                        });
                        cx.flex(
                            column(Sizing {
                                width: Length::Fit,
                                height: Length::Fill { weight: 1.0 },
                            }),
                            |cx| {
                                leaf = Some(
                                    cx.leaf(LeafStyle {
                                        size: Sizing::fixed(start, 10.0),
                                        ..Default::default()
                                    })
                                    .id(),
                                );
                            },
                        );
                    },
                );
                cx.root().unwrap()
            };
            let leaf = leaf.unwrap();
            stores.states.mark_adaptive_scope(scope.unwrap(), None);
            let anchor = stores.states.anchor_env(inner.unwrap(), None);
            let class = stores
                .states
                .anchor_cell(anchor, EnvField::SizeClass)
                .unwrap();
            stores
                .store
                .add_structure_hook(root, [class], move |cx, _| {
                    let class = cx.states.env().size_class(anchor).unwrap();
                    cx.store
                        .set_fixed_size(leaf, Sizing::fixed(width(class), 10.0));
                    cx.store.mark_dirty(leaf, DirtyClass::MEASURE);
                });
            let surface = Rect {
                x: 0.0,
                y: 0.0,
                w: 1000.0,
                h: 100.0,
            };
            let mut scratch = Vec::new();
            stores.store.layout(root, surface, &mut scratch);
            Squeeze {
                root,
                surface,
                scratch,
                redo: Vec::new(),
                anchor,
            }
        }

        fn frame(&mut self, stores: &mut Stores) -> Result<u32, Unsettled> {
            let Squeeze {
                root,
                surface,
                scratch,
                redo,
                ..
            } = self;
            let (measured, laid_out) = stores.store.relayout_dirty(*root, *surface, scratch, redo);
            settle_adaptive(
                &mut stores.store,
                &mut stores.states,
                &mut stores.bindings,
                &mut stores.computeds,
                &mut stores.projectors,
                &mut stores.effects,
                &mut crate::virtual_list::VirtualLists::new(),
                &mut stores.changed,
                measured + laid_out > 0,
                |store| {
                    let (measured, laid_out) = store.relayout_dirty(*root, *surface, scratch, redo);
                    measured + laid_out > 0
                },
            )
        }
    }

    #[test]
    fn a_structure_the_environment_selects_converges_in_one_frame() {
        let mut stores = Stores::default();
        let mut tree = Squeeze::new(&mut stores, 100.0, |class| match class {
            SizeClass::Expanded => 500.0,
            _ => 300.0,
        });
        assert_eq!(
            tree.frame(&mut stores),
            Ok(3),
            "expanded at 900dp, compact at 500dp, medium at 700dp"
        );
        assert_eq!(
            stores.states.env().size_class(tree.anchor),
            Some(SizeClass::Medium)
        );
        assert_eq!(
            tree.frame(&mut stores),
            Ok(0),
            "a settled frame resolves nothing"
        );
    }

    #[test]
    fn a_structure_that_moves_its_own_class_stops_as_an_adaptive_cycle() {
        let mut stores = Stores::default();
        let mut tree = Squeeze::new(&mut stores, 100.0, |class| match class {
            SizeClass::Compact => 100.0,
            _ => 600.0,
        });
        let Err(Unsettled::Adaptive(cycle)) = tree.frame(&mut stores) else {
            panic!("the class flips every layout");
        };
        assert_eq!(cycle, AdaptiveCycle { dropped: 1 });
        assert_eq!(AdaptiveCycle::CODE, "E4204");
        assert!(!stores.states.has_pending(), "its changes are dropped");
        assert_eq!(tree.frame(&mut stores), Ok(0), "the last structure holds");
    }

    #[test]
    fn an_anchor_inside_an_avoiding_region_reads_the_padded_box() {
        let mut stores = Stores::default();
        let fill = FlexStyle {
            axis: Axis::Column,
            size: Sizing::fill(),
            ..Default::default()
        };
        let mut inner = None;
        let mut region = None;
        let root = {
            let mut cx = BuildCx::new(&mut stores.store);
            cx.flex(
                FlexStyle {
                    size: Sizing::fixed(1000.0, 100.0),
                    ..Default::default()
                },
                |cx| {
                    let boxed = FlexStyle {
                        size: Sizing::fixed(1000.0, 100.0),
                        ..fill
                    };
                    let handle = cx.avoiding(Avoid::SafeArea, boxed, |cx| {
                        inner = Some(cx.flex(fill, |_| {}).id());
                    });
                    region = Some(handle.id());
                },
            );
            cx.root().unwrap()
        };
        stores
            .states
            .mark_avoiding(region.unwrap(), Avoid::SafeArea, Inset::default());
        let anchor = stores.states.anchor_env(inner.unwrap(), None);
        let surface = Rect {
            x: 0.0,
            y: 0.0,
            w: 1000.0,
            h: 100.0,
        };
        let mut scratch = Vec::new();
        stores.store.layout(root, surface, &mut scratch);
        let mut tree = Squeeze {
            root,
            surface,
            scratch,
            redo: Vec::new(),
            anchor,
        };
        tree.frame(&mut stores).unwrap();
        let height = |stores: &Stores| stores.states.env().constraints(anchor).unwrap().max_height;
        assert_eq!(height(&stores), Some(100.0));
        stores.states.update_env(|env| env.safe_area.top = 30.0);
        assert_eq!(
            tree.frame(&mut stores),
            Ok(2),
            "one layout pads the region, one resolves the anchor in it"
        );
        assert_eq!(height(&stores), Some(70.0));
        assert_eq!(tree.frame(&mut stores), Ok(0));
    }

    /// A build of `f` over the stores' state store.
    fn build<R>(stores: &mut Stores, f: impl FnOnce(&mut BuildCx<'_>) -> R) -> R {
        let mut cx = BuildCx::new(&mut stores.store).with_states(&mut stores.states);
        f(&mut cx)
    }

    #[test]
    fn a_computed_follows_what_it_reads_in_the_frame_that_changes_it() {
        use std::cell::Cell;
        use std::rc::Rc;
        let mut stores = Stores::default();
        let evals = Rc::new(Cell::new(0));
        let counted = Rc::clone(&evals);
        let (count, left, right, top) = build(&mut stores, |cx| {
            let count = cx.state_of(1);
            let left = cx.computed(move |cx| count.get(cx).unwrap_or(0) + 1);
            let right = cx.computed(move |cx| count.get(cx).unwrap_or(0) * 10);
            let top = cx.computed(move |cx| {
                counted.set(counted.get() + 1);
                left.get(cx).unwrap_or(0) + right.get(cx).unwrap_or(0)
            });
            (count, left, right, top)
        });
        assert_eq!(top.get(&mut stores.states), Some(12), "made as it is built");
        stores.settle().expect("settles");
        let adopted = evals.get();
        count.set(&mut stores.states, 2);
        stores.settle().expect("settles");
        assert_eq!(
            (
                left.get(&mut stores.states),
                right.get(&mut stores.states),
                top.get(&mut stores.states)
            ),
            (Some(3), Some(20), Some(23))
        );
        assert_eq!(evals.get() - adopted, 1, "the diamond's top evaluates once");
    }

    #[test]
    fn a_computed_whose_result_stands_wakes_nothing_downstream() {
        use std::cell::Cell;
        use std::rc::Rc;
        let mut stores = Stores::default();
        let evals = Rc::new(Cell::new(0));
        let counted = Rc::clone(&evals);
        let (count, odd, shown) = build(&mut stores, |cx| {
            let count = cx.state_of(2);
            let odd = cx.computed(move |cx| count.get(cx).unwrap_or(0) % 2 == 1);
            let shown = cx.computed(move |cx| {
                counted.set(counted.get() + 1);
                if odd.get(cx) == Some(true) {
                    String::from("odd")
                } else {
                    String::from("even")
                }
            });
            (count, odd, shown)
        });
        stores.settle().expect("settles");
        let before = evals.get();
        count.set(&mut stores.states, 4);
        stores.settle().expect("settles");
        assert_eq!(
            evals.get(),
            before,
            "odd stood, so what reads it did not run"
        );
        count.set(&mut stores.states, 5);
        stores.settle().expect("settles");
        assert_eq!(odd.get(&mut stores.states), Some(true));
        assert_eq!(shown.get(&mut stores.states).as_deref(), Some("odd"));
    }

    #[test]
    fn a_computed_reading_the_environment_follows_it() {
        let mut stores = Stores::default();
        let calm = build(&mut stores, |cx| {
            cx.computed(|cx| {
                !cx.env_of(EnvField::ReducedMotion)
                    .environment()
                    .reduced_motion
            })
        });
        stores.settle().expect("settles");
        assert_eq!(calm.get(&mut stores.states), Some(true));
        stores.states.update_env(|env| env.reduced_motion = true);
        stores.settle().expect("settles");
        assert_eq!(calm.get(&mut stores.states), Some(false));
    }

    #[test]
    fn a_computed_goes_with_its_cell() {
        let mut stores = Stores::default();
        let (count, doubled) = build(&mut stores, |cx| {
            let count = cx.state_of(1);
            (count, cx.computed(move |cx| count.get(cx).unwrap_or(0) * 2))
        });
        stores.settle().expect("settles");
        stores.states.free(doubled.id());
        count.set(&mut stores.states, 2);
        stores.settle().expect("settles");
        assert_eq!(stores.computeds.cells_live(), 0);
    }

    #[test]
    fn nothing_pending_runs_no_round() {
        let mut stores = Stores::default();
        assert_eq!(stores.settle(), Ok(0));
    }

    #[test]
    fn a_write_made_while_settling_flushes_in_the_same_frame() {
        let mut stores = Stores::default();
        let source = stores.states.alloc(StateValue::Int(0));
        let derived = stores.states.alloc(StateValue::Int(0));
        let seen = stores.states.alloc(StateValue::Int(0));
        let owner = stores.store.alloc_owner();
        stores
            .store
            .add_structure_hook(owner, [source], move |cx, _| {
                let next = int(cx.states, source) * 10;
                cx.states.set(derived, StateValue::Int(next));
            });
        stores
            .store
            .add_structure_hook(owner, [derived], move |cx, _| {
                let next = int(cx.states, derived) + 1;
                cx.states.set(seen, StateValue::Int(next));
            });
        stores.states.set(source, StateValue::Int(4));
        assert_eq!(stores.settle(), Ok(3), "source, derived, then seen");
        assert_eq!(int(&stores.states, seen), 41);
        assert!(!stores.states.has_pending());
        assert!(stores.changed.is_empty());
    }

    #[test]
    fn a_hook_feeding_itself_stops_as_a_reactive_cycle() {
        let mut stores = Stores::default();
        let cell = stores.states.alloc(StateValue::Int(0));
        let owner = stores.store.alloc_owner();
        stores
            .store
            .add_structure_hook(owner, [cell], move |cx, _| {
                let next = int(cx.states, cell) + 1;
                cx.states.set(cell, StateValue::Int(next));
            });
        stores.states.set(cell, StateValue::Int(1));
        let cycle = stores.settle().expect_err("the hook never settles");
        assert_eq!(
            cycle,
            ReactiveCycle {
                dropped: 1,
                cells: vec![cell],
                effects: Vec::new(),
                across_frames: false,
            }
        );
        assert_eq!(ReactiveCycle::CODE, "E4202");
        assert_eq!(int(&stores.states, cell), 1 + SETTLE_ROUNDS as i32);
        assert!(
            !stores.states.has_pending(),
            "the cycle's writes are dropped"
        );
        assert_eq!(stores.settle(), Ok(0), "the next frame is quiet");
    }

    /// Adds one to the int cell `id` from an effect context.
    fn bump(cx: &mut crate::EffectCx<'_>, id: StateId) {
        if let Some(StateValue::Int(n)) = cx.get(id) {
            cx.set(id, StateValue::Int(n + 1));
        }
    }

    #[test]
    fn a_rerun_cancels_the_last_runs_tasks_and_runs_its_exits() {
        let mut stores = Stores::default();
        let source = stores.states.alloc(StateValue::Int(0));
        let undone = stores.states.alloc(StateValue::Int(0));
        let mut cx = BuildCx::new(&mut stores.store);
        let root = cx.leaf(LeafStyle::default());
        // A tracked effect: the cells its body reads are what rerun it.
        cx.effect(root, move |cx| {
            cx.get(source);
            cx.spawn(core::future::pending::<()>());
            cx.on_cleanup(move |cx| bump(cx, undone));
            None
        });
        let (_, done) = stores.frame();
        assert_eq!(done.ran, 1);
        assert_eq!(stores.store.task_count(), 1);

        stores.states.set(source, StateValue::Int(1));
        let (_, done) = stores.frame();
        assert_eq!(done.ran, 1, "a read cell reruns it");
        assert_eq!(
            stores.store.task_count(),
            1,
            "the last run's task is cancelled, the new run's spawned"
        );
        stores.frame();
        assert_eq!(int(&stores.states, undone), 1, "the exit's write lands");

        let mut scratch = Vec::new();
        stores
            .store
            .free_tree(root.id(), &mut stores.effects, &mut scratch);
        assert_eq!(stores.store.task_count(), 0);
        stores.frame();
        stores.frame();
        assert_eq!(
            int(&stores.states, undone),
            2,
            "the exit runs, and writes, after its node goes"
        );
        let (_, done) = stores.frame();
        assert_eq!((done.ran, done.pending), (0, false));
    }

    #[test]
    fn an_effect_whose_gate_cannot_look_runs_the_next_frame() {
        let mut stores = Stores::default();
        let runs = stores.states.alloc(StateValue::Int(0));
        let root = BuildCx::new(&mut stores.store)
            .leaf(LeafStyle::default())
            .id();
        let mut busy = 2;
        let mut mounted = false;
        stores.store.add_effect(
            root,
            move |cx| {
                if busy > 0 {
                    busy -= 1;
                    cx.__retry();
                    return false;
                }
                !core::mem::replace(&mut mounted, true)
            },
            move |cx| {
                bump(cx, runs);
                None
            },
        );
        let (_, done) = stores.frame();
        assert_eq!(done.ran, 0);
        assert!(done.pending, "the frame after asks again");
        let (_, done) = stores.frame();
        assert_eq!(done.ran, 0);
        assert!(done.pending);
        let (_, done) = stores.frame();
        assert_eq!(done.ran, 1, "it runs once the gate can look");
        stores.frame();
        assert_eq!(int(&stores.states, runs), 1);
        let (_, done) = stores.frame();
        assert_eq!((done.ran, done.pending), (0, false));
    }
}
